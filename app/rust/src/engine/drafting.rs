//! Drafts: saved on the server, kept here while it can't be reached.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use piuma_core::drafts::{self, DraftCopy, ServerDrafts, UploadClaim};
use piuma_core::remote::{Remote, RemoteError};
use piuma_core::store::WaitingDraft;
use piuma_core::{imap, smtp, Account, AccountId, Login, StoreError};

use super::account_setup::signed_in;
use super::composing::{body_marks, core_draft, draft_signature_key, image_data};
use super::connections::{engine, hold, store};
use super::now_secs;
use super::one_at_a_time::Turn;
use super::sending::outbox_sender;
use super::watchers::emit;
use crate::api::engine::{
    EngineError, ErrorKind, MessageRef, OutgoingFile, OutgoingMessage, SyncEvent, SyncEventKind,
};

pub(crate) async fn save_draft(message: OutgoingMessage) -> Result<MessageRef, EngineError> {
    let engine = engine()?;
    let id = AccountId(message.account_id);
    let account = store()?
        .account(id)?
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "unknown account"))?;
    let before = message.draft.clone();
    let waiting = before.as_ref().and_then(waiting_id);
    let picked = message.signature_picked.then(|| {
        message
            .signature_id
            .map_or_else(|| "none".to_owned(), |s| s.to_string())
    });
    let mail = smtp::build_unsent(&core_draft(&account, message)?)?;
    let message_id = mail
        .headers()
        .get_raw("Message-ID")
        .unwrap_or_default()
        .trim()
        .to_owned();
    let draft = WaitingDraft {
        id: 0,
        account: id,
        raw: mail.formatted(),
        message_id,
        earlier: None,
        signature: picked.clone(),
        version: 0,
    };
    let me = upload_name();
    // A draft that already waits here is written here first, and claimed:
    // whatever happens to the upload, what is on this device is the newest,
    // and an upload of the one before no longer counts.
    let (held, earlier) = {
        let store = store()?;
        match (waiting, &before) {
            (Some(w), _) => match store.take_waiting_draft(w, &draft, &me, now_secs())? {
                Some(d) => {
                    let earlier = d.earlier.clone();
                    (Some(d), earlier)
                }
                None => (None, store.uploaded_draft(w)?),
            },
            (None, Some(c)) => {
                let copy = store.draft_copy(AccountId(c.account_id), &c.mailbox, c.uid)?;
                (None, Some(copy))
            }
            (None, None) => (None, None),
        }
    };
    let password = match crate::login::load(id) {
        Ok(password) => password,
        Err(_) => {
            if let Some(d) = &held {
                store()?.release_waiting_draft(d.id, &me)?;
            }
            let kept = keep_offline(draft, held.map(|d| d.id), earlier)?;
            return Ok(waiting_ref(id, kept));
        }
    };
    let shared = engine.store.clone();
    let (sent, in_place_of, ours) = (draft.clone(), earlier.clone(), held.clone());
    let saved = engine
        .runtime
        .spawn(async move {
            let _claim = ours.as_ref().map(|d| UploadClaim::new(&shared, d.id, &me));
            let mut conn = Remote::open(&account, &password).await?;
            conn.learn_roles(&shared, id)?;
            let saved = drafts::save(
                &shared,
                id,
                &mut ServerDrafts {
                    conn: &mut conn,
                    store: &shared,
                    account: id,
                },
                &sent.raw,
                &sent.message_id,
                in_place_of.as_ref(),
                ours.as_ref().map(|d| (d, me.as_str())),
            )
            .await?;
            conn.close().await;
            Ok::<_, RemoteError>(saved)
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?;
    let saved = match saved {
        Err(RemoteError::Store(e)) => return Err(e.into()),
        Err(_) => {
            let kept = keep_offline(draft, held.map(|d| d.id), earlier)?;
            return Ok(waiting_ref(id, kept));
        }
        Ok(saved) => saved,
    };
    if let Some(e) = earlier.filter(|_| saved.replaced) {
        store()?.remove_setting(&draft_signature_key(&copy_ref(&e)))?;
        if e.account != id {
            engine.runtime.spawn(erase_copies(vec![e])).await.ok();
        }
    }
    match (saved.uid, held) {
        (Some(uid), _) => {
            let copy = MessageRef {
                account_id: id.0,
                mailbox: saved.mailbox,
                uid,
            };
            if let Some(picked) = picked {
                store()?.set_setting(&draft_signature_key(&copy), &picked)?;
            }
            Ok(copy)
        }
        // Found by the number it waited with, once the server shows it.
        (None, Some(d)) => Ok(waiting_ref(id, d.id)),
        (None, None) => Err(EngineError::new(
            ErrorKind::Other,
            "the saved draft is not on the server",
        )),
    }
}

/// Keeps a draft whose server can't be reached, and gives the number it
/// waits with. `held` is the one it was written over already.
fn keep_offline(
    draft: WaitingDraft,
    held: Option<i64>,
    earlier: Option<DraftCopy>,
) -> Result<i64, EngineError> {
    let store = store()?;
    let mut earlier = earlier;
    if let Some(w) = held {
        // The line may have dropped right after the server took it.
        if store.waiting_draft(w)?.is_some() || store.waiting_draft_went_up(w)? {
            return Ok(w);
        }
        // Deleted meanwhile, with its earlier copy; what is being written
        // is still kept.
        earlier = None;
    }
    Ok(store.keep_waiting_draft(&WaitingDraft { earlier, ..draft }, None, now_secs())?)
}

/// A name for one upload of drafts that no other has, in this process or
/// another.
fn upload_name() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!(
        "{}-{}",
        outbox_sender(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// The waiting draft a copy names: it has no mailbox, and its uid is the
/// number it waits with.
pub(super) fn waiting_id(draft: &MessageRef) -> Option<i64> {
    draft.mailbox.is_empty().then_some(draft.uid as i64)
}

fn waiting_ref(account: AccountId, id: i64) -> MessageRef {
    MessageRef {
        account_id: account.0,
        mailbox: String::new(),
        uid: id as u32,
    }
}

pub(super) fn copy_ref(copy: &DraftCopy) -> MessageRef {
    MessageRef {
        account_id: copy.account.0,
        mailbox: copy.mailbox.clone(),
        uid: copy.uid,
    }
}

/// Forgets a draft waiting on this device, when the copy names one, and
/// gives the server copy it leaves behind (the one it was to replace, or
/// itself if it went up meanwhile). Other copies come back as they are.
pub(super) fn settle_waiting(draft: Option<MessageRef>) -> Result<Option<MessageRef>, EngineError> {
    let Some(draft) = draft else { return Ok(None) };
    let Some(w) = waiting_id(&draft) else {
        return Ok(Some(draft));
    };
    let store = store()?;
    let left = store.all_or_nothing::<_, StoreError>(|s| s.settle_waiting_draft(w))?;
    match left {
        Some(copy) if store.draft_copy_holds(&copy)? => Ok(Some(copy_ref(&copy))),
        _ => Ok(None),
    }
}

/// Erases copies of drafts, each on its own account's server. One whose
/// account can't be opened stays, an extra draft; it is never looked for
/// in another account. Runs on the engine's runtime.
pub(super) async fn erase_copies(copies: Vec<DraftCopy>) {
    let Ok(engine) = engine() else { return };
    let shared = &engine.store;
    for (id, copies) in drafts::by_account(copies) {
        let Ok((account, password)) = signed_in(id) else {
            continue;
        };
        let Ok(mut conn) = Remote::open(&account, &password).await else {
            continue;
        };
        let mut folder = ServerDrafts {
            conn: &mut conn,
            store: shared,
            account: id,
        };
        drafts::erase_copies(shared, id, &copies, &mut folder).await;
        conn.close().await;
        emit(SyncEvent::new(SyncEventKind::Synced, id.0));
    }
}

/// Accounts whose waiting drafts are going up, so nothing goes twice.
static SAVING: Mutex<Vec<i64>> = Mutex::new(Vec::new());

/// Puts the drafts that waited on this device in the account's Drafts
/// folder, each in place of its earlier copy, and says so with
/// [SyncEventKind::Synced].
pub(crate) fn save_waiting_drafts(account: Account, password: Login) {
    let Ok(engine) = engine() else { return };
    let id = account.id;
    // Looked at only once it is this call's turn: an upload already going
    // costs nothing more than this.
    let Some(turn) = Turn::take(&SAVING, id.0) else {
        return;
    };
    let none = hold(&engine.store)
        .and_then(|s| s.waiting_draft_ids(id))
        .map_or(true, |w| w.is_empty());
    if none {
        return;
    }
    let shared = engine.store.clone();
    engine.runtime.spawn(async move {
        let _turn = turn;
        let Ok(mut conn) = Remote::open(&account, &password).await else {
            return;
        };
        if conn.learn_roles(&shared, id).is_err() {
            return;
        }
        let mut folder = ServerDrafts {
            conn: &mut conn,
            store: &shared,
            account: id,
        };
        let up = drafts::upload_waiting(&shared, id, &mut folder, &upload_name()).await;
        conn.close().await;
        if let Ok(store) = hold(&shared) {
            for (copy, picked) in &up.saved {
                if let Some(picked) = picked {
                    let key = draft_signature_key(&copy_ref(copy));
                    store.set_setting(&key, picked).ok();
                }
            }
        }
        if let Some(e) = &up.stopped {
            log::warn!("drafts waiting on this device: {e}");
        }
        if up.stopped.is_none() || !up.saved.is_empty() {
            emit(SyncEvent::new(SyncEventKind::Synced, id.0));
        }
        erase_copies(up.elsewhere).await;
    });
}

pub(crate) async fn discard_draft(draft: MessageRef) -> Result<(), EngineError> {
    erase_draft(draft).await
}

async fn erase_draft(draft: MessageRef) -> Result<(), EngineError> {
    let Some(draft) = settle_waiting(Some(draft))? else {
        return Ok(());
    };
    let engine = engine()?;
    store()?.remove_setting(&draft_signature_key(&draft))?;
    let id = AccountId(draft.account_id);
    let (account, password) = signed_in(id)?;
    let shared = engine.store.clone();
    engine
        .runtime
        .spawn(async move {
            let mut conn = Remote::open(&account, &password).await?;
            conn.erase(&shared, id, &draft.mailbox, &[draft.uid])
                .await?;
            conn.close().await;
            Ok::<_, RemoteError>(())
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
        .map_err(EngineError::from)
}

pub(crate) async fn open_draft(draft: MessageRef) -> Result<OutgoingMessage, EngineError> {
    let engine = engine()?;
    let mut draft = draft;
    let here = match waiting_id(&draft) {
        Some(w) => {
            let store = store()?;
            let here = store.waiting_draft(w)?;
            // Since the list was read it may have moved to another
            // account, or gone up.
            if let Some(d) = &here {
                draft = waiting_ref(d.account, w);
            } else if let Some(copy) = store.uploaded_draft(w)? {
                draft = copy_ref(&copy);
            }
            here
        }
        None => None,
    };
    let (raw, picked) = match here {
        Some(d) => (d.raw, d.signature),
        None => {
            let id = AccountId(draft.account_id);
            let (account, password) = signed_in(id)?;
            let (mailbox, uid) = (draft.mailbox.clone(), draft.uid);
            let shared = engine.store.clone();
            let raw = engine
                .runtime
                .spawn(async move {
                    let mut conn = Remote::open(&account, &password).await?;
                    let raw = conn.raw(&shared, id, &mailbox, uid).await?;
                    conn.close().await;
                    Ok::<_, RemoteError>(raw)
                })
                .await
                .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))??;
            (raw, store()?.setting(&draft_signature_key(&draft))?)
        }
    };
    let d = imap::parse_draft(&raw);
    Ok(OutgoingMessage {
        account_id: draft.account_id,
        from_email: Some(d.from_email.clone()).filter(|e| !e.is_empty()),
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
        signature_id: picked.as_deref().and_then(|v| v.parse().ok()),
        signature_picked: picked.is_some(),
        remind_at: None,
        marks: body_marks(d.marks),
        images: image_data(d.images),
        plain_text: d.plain_text,
        read_receipt: d.read_receipt,
        high_priority: d.high_priority,
        draft: Some(draft),
    })
}
