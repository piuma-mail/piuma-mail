//! Drafts: saved on the server, kept here while it can't be reached.

use std::sync::Mutex;

use piuma_core::remote::{Remote, RemoteError};
use piuma_core::store::WaitingDraft;
use piuma_core::{imap, smtp, Account, AccountId, Folder, Login};

use super::account_setup::signed_in;
use super::composing::{body_marks, core_draft, draft_signature_key, image_data};
use super::connections::{engine, hold, store};
use super::now_secs;
use super::watchers::emit;
use crate::api::engine::{
    EngineError, ErrorKind, MessageRef, OutgoingFile, OutgoingMessage, SyncEvent, SyncEventKind,
};

pub(crate) async fn save_draft(message: OutgoingMessage) -> Result<MessageRef, EngineError> {
    let engine = engine()?;
    let id = AccountId(message.account_id);
    let (account, password) = signed_in(id)?;
    let waiting = message.draft.as_ref().and_then(waiting_id);
    let earlier = match waiting {
        Some(w) => store()?.waiting_draft(w)?.and_then(|d| {
            d.earlier.map(|(a, mailbox, uid)| MessageRef {
                account_id: a.0,
                mailbox,
                uid,
            })
        }),
        None => message.draft.clone(),
    };
    let picked = message.signature_picked.then(|| {
        message
            .signature_id
            .map_or_else(|| "none".to_owned(), |s| s.to_string())
    });
    let raw = smtp::build_unsent(&core_draft(&account, message)?)?;
    let message_id = raw
        .headers()
        .get_raw("Message-ID")
        .unwrap_or_default()
        .trim()
        .to_owned();
    let raw = raw.formatted();
    let shared = engine.store.clone();
    let earlier_here = earlier.as_ref().filter(|e| e.account_id == id.0).cloned();
    let (to_append, wanted) = (raw.clone(), message_id.clone());
    let saved = engine
        .runtime
        .spawn(async move {
            let mut conn = Remote::open(&account, &password).await?;
            conn.learn_roles(&shared, id)?;
            let folder = conn.append_draft(&to_append).await?;
            if let Some(e) = &earlier_here {
                conn.erase(&shared, id, &e.mailbox, &[e.uid]).await?;
            }
            hold(&shared)?.set_folder_role(id, Folder::Drafts, &folder)?;
            conn.sync_mailbox(&shared, id, &folder).await?;
            conn.close().await;
            let uid = hold(&shared)?.uid_of(id, &folder, &wanted)?;
            Ok::<_, RemoteError>((folder, uid))
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?;
    let saved = match saved {
        Err(e) if e.is_offline() => {
            let kept = store()?.keep_waiting_draft(
                &WaitingDraft {
                    id: 0,
                    account: id,
                    raw,
                    message_id,
                    earlier: earlier.map(|e| (AccountId(e.account_id), e.mailbox, e.uid)),
                    signature: picked,
                },
                waiting,
                now_secs(),
            )?;
            return Ok(MessageRef {
                account_id: id.0,
                mailbox: String::new(),
                uid: kept as u32,
            });
        }
        other => other?,
    };
    if let Some(w) = waiting {
        store()?.drop_waiting_draft(w)?;
    }
    if let Some(e) = &earlier {
        store()?.remove_setting(&draft_signature_key(e))?;
    }
    if let Some(e) = earlier.filter(|e| e.account_id != id.0) {
        erase_draft(e).await.ok();
    }
    match saved {
        (mailbox, Some(uid)) => {
            let copy = MessageRef {
                account_id: id.0,
                mailbox,
                uid,
            };
            if let Some(picked) = picked {
                store()?.set_setting(&draft_signature_key(&copy), &picked)?;
            }
            Ok(copy)
        }
        _ => Err(EngineError::new(
            ErrorKind::Other,
            "the saved draft is not on the server",
        )),
    }
}

/// The waiting draft a copy names: it has no mailbox, and its uid is the
/// waiting row.
pub(super) fn waiting_id(draft: &MessageRef) -> Option<i64> {
    draft.mailbox.is_empty().then_some(draft.uid as i64)
}

/// Forgets a draft waiting on this device, when the copy names one, and
/// gives the server copy it was to replace. Other copies come back as they are.
pub(super) fn settle_waiting(draft: Option<MessageRef>) -> Result<Option<MessageRef>, EngineError> {
    let Some(draft) = draft else { return Ok(None) };
    let Some(w) = waiting_id(&draft) else {
        return Ok(Some(draft));
    };
    let store = store()?;
    let earlier = store.waiting_draft(w)?.and_then(|d| d.earlier);
    store.drop_waiting_draft(w)?;
    Ok(earlier.map(|(a, mailbox, uid)| MessageRef {
        account_id: a.0,
        mailbox,
        uid,
    }))
}

/// Accounts whose waiting drafts are going up, so nothing goes twice.
static SAVING: Mutex<Vec<i64>> = Mutex::new(Vec::new());

/// Puts the drafts that waited on this device in the account's Drafts
/// folder, each in place of its earlier copy, and says so with
/// [SyncEventKind::Synced].
pub(crate) fn save_waiting_drafts(account: Account, password: Login) {
    let Ok(engine) = engine() else { return };
    let id = account.id;
    let waiting = hold(&engine.store)
        .and_then(|s| s.waiting_drafts(id))
        .unwrap_or_default();
    {
        let mut saving = SAVING.lock().unwrap_or_else(|e| e.into_inner());
        if waiting.is_empty() || saving.contains(&id.0) {
            return;
        }
        saving.push(id.0);
    }
    let shared = engine.store.clone();
    engine.runtime.spawn(async move {
        let mut elsewhere = Vec::new();
        let saved = async {
            let mut conn = Remote::open(&account, &password).await?;
            conn.learn_roles(&shared, id)?;
            let mut folder = None;
            for d in &waiting {
                let into = conn.append_draft(&d.raw).await?;
                match &d.earlier {
                    Some((a, mailbox, uid)) if *a == id => {
                        conn.erase(&shared, id, mailbox, &[*uid]).await.ok();
                    }
                    Some((a, mailbox, uid)) => elsewhere.push(MessageRef {
                        account_id: a.0,
                        mailbox: mailbox.clone(),
                        uid: *uid,
                    }),
                    None => {}
                }
                hold(&shared)?.drop_waiting_draft(d.id)?;
                folder = Some(into);
            }
            if let Some(folder) = &folder {
                hold(&shared)?.set_folder_role(id, Folder::Drafts, folder)?;
                conn.sync_mailbox(&shared, id, folder).await?;
                let store = hold(&shared)?;
                for d in &waiting {
                    let (Some(picked), Ok(Some(uid))) =
                        (&d.signature, store.uid_of(id, folder, &d.message_id))
                    else {
                        continue;
                    };
                    let copy = MessageRef {
                        account_id: id.0,
                        mailbox: folder.clone(),
                        uid,
                    };
                    store.set_setting(&draft_signature_key(&copy), picked).ok();
                }
            }
            conn.close().await;
            Ok::<_, RemoteError>(())
        }
        .await;
        SAVING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|a| *a != id.0);
        for e in elsewhere {
            erase_draft(e).await.ok();
        }
        if saved.is_ok() {
            emit(SyncEvent::new(SyncEventKind::Synced, id.0));
        }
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
    let id = AccountId(draft.account_id);
    let (account, password) = signed_in(id)?;
    let (mailbox, uid) = (draft.mailbox.clone(), draft.uid);
    let shared = engine.store.clone();
    let here = match waiting_id(&draft) {
        Some(w) => store()?.waiting_draft(w)?,
        None => None,
    };
    let (raw, picked) = match here {
        Some(d) => (d.raw, d.signature),
        None => {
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
