//! What is done to messages: read, archive, delete, move.

use piuma_core::imap::FolderRole;
use piuma_core::pending::Change;
use piuma_core::remote::{Remote, RemoteError};
use piuma_core::{AccountId, Folder, Store};

use super::account_setup::signed_in;
use super::connections::{engine, hold, store};
use super::drafting::{settle_waiting, waiting_id};
use crate::api::engine::{EngineError, ErrorKind, MessageAction, MessageRef};

pub(crate) fn set_messages_seen(messages: Vec<MessageRef>, seen: bool) -> Result<(), EngineError> {
    let store = store()?;
    store.set_copies_seen(
        &messages
            .iter()
            .map(|m| (AccountId(m.account_id), m.mailbox.clone(), m.uid))
            .collect::<Vec<_>>(),
        seen,
    )?;
    Ok(())
}

pub(crate) async fn push_messages_seen(
    messages: Vec<MessageRef>,
    seen: bool,
) -> Result<(), EngineError> {
    let engine = engine()?;
    {
        let store = store()?;
        for m in &messages {
            store.queue_change(
                AccountId(m.account_id),
                &m.mailbox,
                m.uid,
                Change::Seen(seen),
            )?;
        }
    }
    let mut by_account: std::collections::BTreeMap<i64, Vec<(String, u32)>> = Default::default();
    for m in &messages {
        by_account
            .entry(m.account_id)
            .or_default()
            .push((m.mailbox.clone(), m.uid));
    }
    let mut result = Ok(());
    for (account_id, list) in by_account {
        let id = AccountId(account_id);
        // Folders whose server took the change, in case a later one fails.
        let mut delivered: Vec<String> = Vec::new();
        let pushed = async {
            let (account, password) = signed_in(id)?;
            let shared = engine.store.clone();
            let list = list.clone();
            let (done, sent) = engine
                .runtime
                .spawn(async move {
                    let mut by_folder: std::collections::BTreeMap<String, Vec<u32>> =
                        Default::default();
                    for (mailbox, uid) in list {
                        by_folder.entry(mailbox).or_default().push(uid);
                    }
                    let mut done = Vec::new();
                    let pushed = async {
                        let mut conn = Remote::open(&account, &password).await?;
                        for (mailbox, uids) in &by_folder {
                            conn.set_seen(&shared, id, mailbox, uids, seen).await?;
                            let store = hold(&shared)?;
                            store.settle_seen(id, mailbox, uids, seen)?;
                            done.push(mailbox.clone());
                        }
                        conn.close().await;
                        Ok::<_, RemoteError>(())
                    }
                    .await;
                    let pushed = match pushed {
                        // Queued already: it goes out once the server can
                        // be reached.
                        Err(e) if e.is_offline() => Ok(()),
                        other => other,
                    };
                    (done, pushed)
                })
                .await
                .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?;
            delivered = done;
            sent.map_err(EngineError::from)
        }
        .await;
        if let Err(e) = pushed {
            let store = store()?;
            undo_seen(&store, id, &list, &delivered, seen)?;
            result = Err(e);
        }
    }
    result
}

/// A read or unread change that didn't reach the server: out of the queue,
/// and back as it was here, for every message but those in `delivered`,
/// folders whose server already took it.
fn undo_seen(
    store: &Store,
    id: AccountId,
    list: &[(String, u32)],
    delivered: &[String],
    seen: bool,
) -> Result<(), piuma_core::StoreError> {
    for (mailbox, uid) in list.iter().filter(|(m, _)| !delivered.contains(m)) {
        store.settle_seen(id, mailbox, &[*uid], seen)?;
        store.set_seen(id, mailbox, *uid, !seen)?;
    }
    Ok(())
}

pub(crate) async fn apply_message_action(
    messages: Vec<MessageRef>,
    action: MessageAction,
) -> Result<(), EngineError> {
    let engine = engine()?;
    // Not spam goes to the inbox by name; the rest to a folder by role.
    let role = match action {
        MessageAction::Archive => Some(FolderRole::Archive),
        MessageAction::Delete => Some(FolderRole::Trash),
        MessageAction::Junk => Some(FolderRole::Junk),
        MessageAction::NotJunk => None,
    };
    let junk = match action {
        MessageAction::Junk => Some(true),
        MessageAction::NotJunk => Some(false),
        _ => None,
    };
    // A draft still waiting on this device is simply forgotten; the
    // server copy it was to replace goes in its place.
    let mut on_server = Vec::new();
    for m in messages {
        if waiting_id(&m).is_some() {
            on_server.extend(settle_waiting(Some(m))?);
        } else {
            on_server.push(m);
        }
    }
    // Delete in Trash or spam is for good, and only ever after the person
    // confirmed it, through `delete_forever`: here such messages are left
    // where they are and shown again, never deleted silently.
    if action == MessageAction::Delete {
        let kept;
        (kept, on_server) = crate::api::mailbox::split_for_good(on_server)?;
        let store = store()?;
        for m in &kept {
            store.set_hidden(AccountId(m.account_id), &m.mailbox, m.uid, false)?;
        }
    }
    let mut by_account: std::collections::BTreeMap<i64, Vec<(String, u32)>> = Default::default();
    for m in on_server {
        by_account
            .entry(m.account_id)
            .or_default()
            .push((m.mailbox, m.uid));
    }
    let mut result = Ok(());
    for (account_id, list) in by_account {
        let id = AccountId(account_id);
        let moved = async {
            let (account, password) = signed_in(id)?;
            let shared = engine.store.clone();
            let list = list.clone();
            engine
                .runtime
                .spawn(async move {
                    let mut by_folder: std::collections::BTreeMap<String, Vec<u32>> =
                        Default::default();
                    for (mailbox, uid) in list {
                        by_folder.entry(mailbox).or_default().push(uid);
                    }
                    let moved = async {
                        let mut conn = Remote::open(&account, &password).await?;
                        let mut target = None;
                        for (mailbox, uids) in &by_folder {
                            if let Some(junk) = junk {
                                // Teaching the filter is a bonus: a server
                                // that refuses it still gets the move.
                                let _ = conn.mark_junk(&shared, id, mailbox, uids, junk).await;
                            }
                            target = Some(match role {
                                Some(role) => {
                                    conn.move_messages(&shared, id, mailbox, uids, role).await?
                                }
                                None => {
                                    conn.move_to(&shared, id, mailbox, uids, "INBOX").await?;
                                    "INBOX".to_owned()
                                }
                            });
                        }
                        if let (Some(FolderRole::Archive), Some(target)) = (role, target) {
                            // Show them in Archive right away, not at the next look.
                            hold(&shared)?.set_folder_role(id, Folder::Archive, &target)?;
                            conn.sync_mailbox(&shared, id, &target).await?;
                        }
                        conn.close().await;
                        Ok::<_, RemoteError>(())
                    }
                    .await;
                    match moved {
                        // Messages already moved are gone from the store,
                        // so only the rest wait.
                        Err(e) if e.is_offline() => {
                            let store = hold(&shared)?;
                            for (mailbox, uids) in &by_folder {
                                for uid in uids {
                                    if store.message(id, mailbox, *uid)?.is_some() {
                                        let change = match role {
                                            Some(role) => Change::Move(role),
                                            None => Change::MoveTo("INBOX".to_owned()),
                                        };
                                        store.queue_change(id, mailbox, *uid, change)?;
                                    }
                                }
                            }
                            Ok(())
                        }
                        other => other,
                    }
                })
                .await
                .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
                .map_err(EngineError::from)
        }
        .await;
        if let Err(e) = moved {
            let store = store()?;
            for (mailbox, uid) in &list {
                store.set_hidden(id, mailbox, *uid, false)?;
            }
            result = Err(e);
        }
    }
    result
}

pub(crate) async fn move_messages_to(
    messages: Vec<MessageRef>,
    target: String,
) -> Result<(), EngineError> {
    let engine = engine()?;
    // A draft still waiting on this device is simply forgotten; the
    // server copy it was to replace goes in its place.
    let mut on_server = Vec::new();
    for m in messages {
        if waiting_id(&m).is_some() {
            on_server.extend(settle_waiting(Some(m))?);
        } else {
            on_server.push(m);
        }
    }
    let mut by_account: std::collections::BTreeMap<i64, Vec<(String, u32)>> = Default::default();
    for m in on_server {
        by_account
            .entry(m.account_id)
            .or_default()
            .push((m.mailbox, m.uid));
    }
    let mut result = Ok(());
    for (account_id, list) in by_account {
        let id = AccountId(account_id);
        let moved = async {
            let (account, password) = signed_in(id)?;
            let shared = engine.store.clone();
            let (list, target) = (list.clone(), target.clone());
            engine
                .runtime
                .spawn(async move {
                    let mut by_folder: std::collections::BTreeMap<String, Vec<u32>> =
                        Default::default();
                    for (mailbox, uid) in list {
                        by_folder.entry(mailbox).or_default().push(uid);
                    }
                    let moved = async {
                        let mut conn = Remote::open(&account, &password).await?;
                        for (mailbox, uids) in &by_folder {
                            conn.move_to(&shared, id, mailbox, uids, &target).await?;
                        }
                        conn.close().await;
                        Ok::<_, RemoteError>(())
                    }
                    .await;
                    match moved {
                        Err(e) if e.is_offline() => {
                            let store = hold(&shared)?;
                            for (mailbox, uids) in &by_folder {
                                for uid in uids {
                                    if store.message(id, mailbox, *uid)?.is_some() {
                                        let change = Change::MoveTo(target.clone());
                                        store.queue_change(id, mailbox, *uid, change)?;
                                    }
                                }
                            }
                            Ok(())
                        }
                        other => other,
                    }
                })
                .await
                .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
                .map_err(EngineError::from)
        }
        .await;
        if let Err(e) = moved {
            let store = store()?;
            for (mailbox, uid) in &list {
                store.set_hidden(id, mailbox, *uid, false)?;
            }
            result = Err(e);
        }
    }
    result
}

#[cfg(test)]
mod seen_rollback_tests {
    use super::*;
    use piuma_core::model::ReplyInfo;
    use piuma_core::{Account, AccountKind, MessageSummary};
    use piuma_core::{Flags, ListInfo, Security, Server};

    fn message(account: AccountId, mailbox: &str, uid: u32) -> MessageSummary {
        MessageSummary {
            account,
            mailbox: mailbox.into(),
            uid,
            from_name: "Julia".into(),
            from_email: "julia@example.org".into(),
            to: String::new(),
            subject: format!("Message {uid}"),
            preview: String::new(),
            received_at: 1_000 + uid as i64,
            flags: Flags::default(),
            reply: ReplyInfo::default(),
            list: ListInfo::default(),
        }
    }

    /// Marked read in two folders; the server took the first and refused
    /// the second: only the second goes back to unread and leaves the
    /// queue.
    #[test]
    fn a_failed_push_undoes_only_the_folders_the_server_did_not_take() {
        let mut store = Store::open_in_memory().unwrap();
        let server = Server {
            host: "127.0.0.1".into(),
            port: 1,
            security: Security::None,
        };
        let id = store
            .add_account(&Account {
                id: AccountId(0),
                name: "Test".into(),
                email: "me@example.org".into(),
                sender_name: String::new(),
                color: "#2F8F83".into(),
                kind: AccountKind::Imap {
                    imap: server.clone(),
                    smtp: server,
                    username: "me".into(),
                },
            })
            .unwrap();
        store
            .upsert_messages(&[message(id, "INBOX", 1), message(id, "Work", 2)])
            .unwrap();
        let list = vec![("INBOX".to_owned(), 1), ("Work".to_owned(), 2)];
        for (mailbox, uid) in &list {
            store.set_seen(id, mailbox, *uid, true).unwrap();
            store
                .queue_change(id, mailbox, *uid, Change::Seen(true))
                .unwrap();
        }
        // The inbox went through and was settled, as the push does.
        store.settle_seen(id, "INBOX", &[1], true).unwrap();
        undo_seen(&store, id, &list, &["INBOX".to_owned()], true).unwrap();
        let seen = |m: &str, u| store.message(id, m, u).unwrap().unwrap().flags.seen;
        assert!(seen("INBOX", 1), "delivered: stays read");
        assert!(!seen("Work", 2), "not delivered: back to unread");
        assert!(store.pending_changes(id).unwrap().is_empty());
    }
}
