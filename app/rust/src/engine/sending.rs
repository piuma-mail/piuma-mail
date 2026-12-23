//! Sending: the message handed to the outbox, how it went, and the outbox.

use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use piuma_core::drafts::{self, DraftCopy, ServerDrafts};
use piuma_core::outbox::Outgoing;
use piuma_core::remote::Remote;
use piuma_core::smtp::{Draft, SendError};
use piuma_core::{outbox, remote, smtp, Account, AccountId, Login};

use super::account_setup::signed_in;
use super::composing::{body_marks, core_draft, image_data};
use super::connections::{engine, store};
use super::drafting::{copy_ref, erase_copies, save_waiting_drafts, waiting_id};
use super::now_secs;
use super::one_at_a_time::Turn;
use super::watchers::emit;
use crate::api::engine::{
    Delivery, DeliveryKind, EngineError, ErrorKind, MessageRef, OutboxItem, OutboxState,
    OutgoingFile, OutgoingMessage, SentMessage, SyncEvent, SyncEventKind,
};

pub(crate) async fn send_message(message: OutgoingMessage) -> Result<SentMessage, EngineError> {
    let queued = queue_message(message, None, false)?;
    // In the outbox now, whatever comes of this try: an error here would
    // have the app send it again.
    let Ok(delivery) = deliver_outgoing(queued.id).await else {
        return Ok(SentMessage {
            message_id: queued.message_id,
            filed: false,
            queued: true,
        });
    };
    match delivery.kind {
        DeliveryKind::Sent => Ok(SentMessage {
            message_id: queued.message_id,
            filed: delivery.filed,
            queued: false,
        }),
        DeliveryKind::WrongPassword => {
            Err(EngineError::new(ErrorKind::WrongPassword, delivery.detail))
        }
        DeliveryKind::Waiting | DeliveryKind::MaybeSent | DeliveryKind::Gone => Ok(SentMessage {
            message_id: queued.message_id,
            filed: false,
            queued: true,
        }),
        DeliveryKind::Refused => Err(EngineError::new(ErrorKind::Rejected, delivery.detail)),
        DeliveryKind::Insecure => Err(EngineError::new(
            ErrorKind::InsecureConnection,
            delivery.detail,
        )),
    }
}

pub(crate) fn send_with_undo(
    message: OutgoingMessage,
    undo_seconds: u32,
) -> Result<i64, EngineError> {
    let send_at = now_secs() + i64::from(undo_seconds);
    let queued = queue_message(message, Some(send_at), true)?;
    // The app waits for it with [deliver_outgoing]; this goes too, should
    // the app not be there to (the claim keeps it from going twice).
    send_outbox_at(queued.account, send_at)?;
    Ok(queued.id)
}

pub(crate) fn schedule_message(message: OutgoingMessage, send_at: i64) -> Result<i64, EngineError> {
    let queued = queue_message(message, Some(send_at), false)?;
    send_outbox_at(queued.account, send_at)?;
    Ok(queued.id)
}

/// Sends an account's outbox at `send_at`, on time while the app runs;
/// the watchers also wait for it.
pub(crate) fn send_outbox_at(id: AccountId, send_at: i64) -> Result<(), EngineError> {
    engine()?.runtime.spawn(async move {
        let wait = (send_at - now_secs()).max(0) as u64;
        tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
        if let Ok((account, password)) = signed_in(id) {
            send_outbox(account, password);
        }
    });
    Ok(())
}

/// A message just kept in the outbox.
pub(super) struct Queued {
    pub(super) id: i64,
    pub(super) account: AccountId,
    pub(super) message_id: String,
}

/// Every way of sending starts here: the message is built and written to
/// the outbox, and only then goes, from there. An error means nothing was
/// queued and the draft is where it was.
fn queue_message(
    message: OutgoingMessage,
    send_at: Option<i64>,
    undo: bool,
) -> Result<Queued, EngineError> {
    let id = AccountId(message.account_id);
    let account = store()?
        .account(id)?
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "unknown account"))?;
    let saved = message.draft.clone();
    let remind_at = message.remind_at;
    let draft = core_draft(&account, message)?;
    queue_draft(id, draft, saved, send_at, undo, remind_at)
}

/// Puts a message in the outbox. `saved` is its copy in Drafts, in
/// whichever account that is, or the draft waiting on this device it was
/// written in, which the outbox takes the place of; `remind_at` is the
/// reminder picked in compose, kept by the Message-ID the mail goes with.
/// All of it or, on an error, nothing.
pub(super) fn queue_draft(
    account: AccountId,
    draft: Draft,
    saved: Option<MessageRef>,
    send_at: Option<i64>,
    undo: bool,
    remind_at: Option<i64>,
) -> Result<Queued, EngineError> {
    let ready = smtp::ready(&draft)?;
    let message_id = ready.message_id.clone();
    let waiting = saved.as_ref().and_then(waiting_id);
    let store = store()?;
    let saved = match saved.filter(|_| waiting.is_none()) {
        Some(s) => Some(store.draft_copy(AccountId(s.account_id), &s.mailbox, s.uid)?),
        None => None,
    };
    let out = Outgoing {
        account,
        draft,
        ready,
        saved,
        send_at,
        undo,
        redirect: false,
    };
    let id = store.queue_message(&out, waiting, remind_at, now_secs())?;
    Ok(Queued {
        id,
        account,
        message_id,
    })
}

impl Delivery {
    pub(super) fn of(kind: DeliveryKind) -> Self {
        Delivery {
            kind,
            filed: false,
            detail: String::new(),
        }
    }
}

/// Outcomes of messages sent by this process, kept a moment for whoever
/// waits for them ([deliver_outgoing]) while another task sent them.
static OUTCOMES: Mutex<Vec<(i64, Delivery)>> = Mutex::new(Vec::new());
static OUTCOME_NEWS: tokio::sync::Notify = tokio::sync::Notify::const_new();

fn keep_outcome(id: i64, delivery: Delivery) {
    let mut outcomes = OUTCOMES.lock().unwrap_or_else(|e| e.into_inner());
    outcomes.retain(|(i, _)| *i != id);
    outcomes.push((id, delivery));
    let extra = outcomes.len().saturating_sub(64);
    outcomes.drain(..extra);
    drop(outcomes);
    OUTCOME_NEWS.notify_waiters();
}

fn kept_outcome(id: i64) -> Option<Delivery> {
    OUTCOMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(i, _)| *i == id)
        .map(|(_, d)| d.clone())
}

fn delivery_of(outcome: &outbox::Outcome) -> Delivery {
    match outcome {
        outbox::Outcome::Sent(s) => Delivery {
            kind: DeliveryKind::Sent,
            filed: s.filed.done(),
            detail: String::new(),
        },
        outbox::Outcome::Waiting(e) => Delivery {
            detail: e.to_string(),
            ..Delivery::of(if matches!(e, SendError::Auth) {
                DeliveryKind::WrongPassword
            } else {
                DeliveryKind::Waiting
            })
        },
        outbox::Outcome::Refused(r) => Delivery {
            detail: r.clone(),
            ..Delivery::of(DeliveryKind::Refused)
        },
        outbox::Outcome::Insecure(r) => Delivery {
            detail: r.clone(),
            ..Delivery::of(DeliveryKind::Insecure)
        },
        outbox::Outcome::Unknown(d) => Delivery {
            detail: d.clone(),
            ..Delivery::of(DeliveryKind::MaybeSent)
        },
        outbox::Outcome::Busy => Delivery::of(DeliveryKind::Waiting),
        outbox::Outcome::Gone => Delivery::of(DeliveryKind::Gone),
    }
}

pub(crate) async fn deliver_outgoing(id: i64) -> Result<Delivery, EngineError> {
    let engine = engine()?;
    engine
        .runtime
        .spawn(async move { deliver(id).await })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
}

async fn deliver(id: i64) -> Result<Delivery, EngineError> {
    let engine = engine()?;
    let Some(out) = store()?.outgoing(id)? else {
        return Ok(kept_outcome(id).unwrap_or_else(|| Delivery::of(DeliveryKind::Gone)));
    };
    if let Some(at) = out.send_at {
        let wait = (at - now_secs()).max(0) as u64;
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
    let (account, password) = signed_in(out.account)?;
    let shared = engine.store.clone();
    let mut courier = remote::AccountCourier::new(&account, &password);
    let outcome = outbox::send_one(&shared, id, &mut courier, outbox_sender()).await?;
    if let outbox::Outcome::Sent(sent) = &outcome {
        let delivery = delivery_of(&outcome);
        keep_outcome(id, delivery.clone());
        after_sent(account.clone(), password.clone(), vec![sent.clone()]);
        return Ok(delivery);
    }
    let busy = matches!(outcome, outbox::Outcome::Busy);
    if !busy && !matches!(outcome, outbox::Outcome::Gone) {
        // Its row changed (waiting, refused, may have gone): the list shows it.
        emit(SyncEvent::new(SyncEventKind::Synced, account.id.0));
        return Ok(delivery_of(&outcome));
    }
    // Another sender has it, or had it: wait for its word, a while.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
    loop {
        if let Some(d) = kept_outcome(id) {
            return Ok(d);
        }
        // Read first: a guard in the match's scrutinee would be held through
        // the arms, which ask for the database again.
        let state = store()?.outgoing_state(id)?;
        match state.as_deref() {
            None | Some("unfiled") => {
                // Sent by another process, or taken back.
                return Ok(Delivery::of(if busy {
                    DeliveryKind::Sent
                } else {
                    DeliveryKind::Gone
                }));
            }
            // Settled by the other sender: its words are kept in the row.
            Some("unknown") => {
                return Ok(Delivery {
                    detail: store()?.outgoing_error(id)?.unwrap_or_default(),
                    ..Delivery::of(DeliveryKind::MaybeSent)
                })
            }
            Some("refused") => {
                let detail = store()?.outgoing_error(id)?.unwrap_or_default();
                return Ok(Delivery {
                    kind: if smtp::insecure_reason(&detail) {
                        DeliveryKind::Insecure
                    } else {
                        DeliveryKind::Refused
                    },
                    filed: false,
                    detail,
                });
            }
            Some("queued") => return Ok(Delivery::of(DeliveryKind::Waiting)),
            _ => {}
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(Delivery::of(DeliveryKind::Waiting));
        }
        let _ = tokio::time::timeout(Duration::from_millis(500), OUTCOME_NEWS.notified()).await;
    }
}

/// This process's name as a sender of the outbox: rows it claims carry
/// it, so another process (or this one after a crash) tells its claims
/// from others'.
pub(crate) fn outbox_sender() -> &'static str {
    static ME: OnceLock<String> = OnceLock::new();
    ME.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        format!("{}-{nanos:x}", std::process::id())
    })
}

pub(crate) fn outbox(account_id: Option<i64>) -> Result<Vec<OutboxItem>, EngineError> {
    Ok(store()?
        .outbox(account_id.map(AccountId))?
        .into_iter()
        .map(|w| OutboxItem {
            id: w.id,
            account_id: w.account.0,
            to: w.to,
            subject: w.subject,
            body: w.body,
            queued_at: w.queued_at,
            error: w.error,
            send_at: w.send_at,
            state: match w.state {
                outbox::State::Waiting => OutboxState::Waiting,
                outbox::State::Sending => OutboxState::Sending,
                outbox::State::Refused => OutboxState::Refused,
                outbox::State::Unknown => OutboxState::MaybeSent,
            },
            undo: w.undo,
            redirect: w.redirect,
        })
        .collect())
}

/// Takes a message out of the outbox, if nobody is sending it: an error
/// says "being sent" or "already sent".
fn take_outgoing(id: i64) -> Result<Outgoing, EngineError> {
    let store = store()?;
    if let Some(out) = store.take_outgoing(id)? {
        return Ok(out);
    }
    Err(EngineError::new(
        ErrorKind::Other,
        match store.outgoing_state(id)?.as_deref() {
            Some("sending") => "being sent",
            _ => "already sent",
        },
    ))
}

pub(crate) fn reopen_outgoing(id: i64) -> Result<OutgoingMessage, EngineError> {
    if store()?.outgoing(id)?.is_some_and(|o| o.redirect) {
        return Err(EngineError::new(ErrorKind::Other, "a redirect"));
    }
    let out = take_outgoing(id)?;
    let copy = match out.saved {
        Some(copy) if store()?.draft_copy_holds(&copy).unwrap_or(false) => Some(copy_ref(&copy)),
        _ => None,
    };
    let d = out.draft;
    Ok(OutgoingMessage {
        account_id: out.account.0,
        from_email: Some(d.from_email.clone()),
        files: d
            .files
            .into_iter()
            .map(|f| OutgoingFile {
                name: f.name,
                data: f.data,
            })
            .collect(),
        to: d.to,
        cc: d.cc,
        bcc: d.bcc,
        subject: d.subject,
        body: d.body,
        in_reply_to: d.in_reply_to,
        references: d.references,
        signature_id: d.signature.map(|s| s.id),
        signature_picked: false,
        remind_at: None,
        marks: body_marks(d.marks),
        images: image_data(d.images),
        plain_text: d.plain_text,
        read_receipt: d.read_receipt,
        high_priority: d.high_priority,
        draft: copy,
    })
}

pub(crate) fn send_outbox_now() -> Result<(), EngineError> {
    // The accounts first: reading a login looks at the store again.
    let accounts = store()?.accounts()?;
    for account in accounts {
        if let Ok(password) = crate::login::load(account.id) {
            save_waiting_drafts(account.clone(), password.clone());
            send_outbox(account, password);
        }
    }
    Ok(())
}

pub(crate) fn delete_outgoing(id: i64) -> Result<(), EngineError> {
    take_outgoing(id).map(|_| ())
}

pub(crate) fn retry_outgoing(id: i64) -> Result<(), EngineError> {
    let store = store()?;
    let Some(out) = store.outgoing(id)? else {
        return Err(EngineError::new(ErrorKind::Other, "already sent"));
    };
    if !store.retry_outgoing(id)? {
        return Err(EngineError::new(ErrorKind::Other, "being sent"));
    }
    drop(store);
    send_outbox_at(out.account, now_secs())
}

/// Accounts whose outbox is being sent by this process: one batch at a
/// time each. Claims in the database keep every message from going twice,
/// across tasks and processes; this only spares a second connection.
static SENDING: Mutex<Vec<i64>> = Mutex::new(Vec::new());

/// Sends an account's outbox, if it has anything to do, in the
/// background (see [deliver_outbox]).
pub(super) fn send_outbox(account: Account, password: Login) {
    let Ok(engine) = engine() else { return };
    engine.runtime.spawn(async move {
        deliver_outbox(&account, &password).await;
    });
}

/// Sends an account's outbox, and says so with
/// [SyncEventKind::OutboxSent] when something went. The one way the
/// outbox is sent, from the app and from the background service.
pub(crate) async fn deliver_outbox(account: &Account, password: &Login) {
    let Ok(engine) = engine() else { return };
    let Some(turn) = Turn::take(&SENDING, account.id.0) else {
        return;
    };
    let shared = engine.store.clone();
    let mut courier = remote::AccountCourier::new(account, password);
    let sent = outbox::send(&shared, account, &mut courier, outbox_sender()).await;
    drop(turn);
    let sent = sent.unwrap_or_default();
    for s in &sent {
        keep_outcome(
            s.id,
            Delivery {
                kind: DeliveryKind::Sent,
                filed: s.filed.done(),
                detail: String::new(),
            },
        );
    }
    if !sent.is_empty() {
        after_sent(account.clone(), password.clone(), sent);
    }
}

/// After the server took messages: their copies in Drafts go, Sent is
/// looked at again, and the app hears of it. A copy is erased in the
/// account it was saved in, which the sender picked later may not be. In
/// the background; a failure changes nothing about the send (left behind,
/// a draft is only an extra draft, and the next look at Sent picks the
/// copy up).
fn after_sent(account: Account, password: Login, sent: Vec<outbox::Sent>) {
    let Ok(engine) = engine() else { return };
    let shared = engine.store.clone();
    let id = account.id;
    let (here, elsewhere): (Vec<DraftCopy>, Vec<DraftCopy>) = sent
        .iter()
        .filter_map(|s| s.saved.clone())
        .partition(|c| c.account == id);
    engine.runtime.spawn(async move {
        if let Ok(mut conn) = Remote::open(&account, &password).await {
            let mut folder = ServerDrafts {
                conn: &mut conn,
                store: &shared,
                account: id,
            };
            drafts::erase_copies(&shared, id, &here, &mut folder).await;
            conn.sync_folders(&shared, id).await.ok();
            conn.close().await;
        }
        emit(SyncEvent {
            added: sent.len() as u32,
            ..SyncEvent::new(SyncEventKind::OutboxSent, id.0)
        });
        erase_copies(elsewhere).await;
    });
}
