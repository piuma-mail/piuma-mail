//! Blocked senders: their new mail goes from the inbox to Trash as it
//! lands, through the same queue as changes made offline, so the server
//! gets it on the next round and nothing is lost without a connection.

use std::collections::HashSet;
use std::sync::Mutex;

use crate::imap::{FolderRole, SyncReport};
use crate::model::AccountId;
use crate::pending::Change;
use crate::store::{Result, Store};

const INBOX: &str = "INBOX";

/// The setting that says up to when an account's inbox has been looked
/// at. Named for the rules that once shared it: another name would make
/// every inbox start over.
fn sorted_key(account: AccountId) -> String {
    format!("rules.sorted.{}", account.0)
}

/// Sends the inbox mail of `account` that arrived from blocked senders
/// since the last time to Trash: hidden here at once, the move waiting in
/// the queue for the server. Returns the messages moved, by (mailbox,
/// uid).
fn apply(store: &Mutex<Store>, account: AccountId) -> Result<HashSet<(String, u32)>> {
    let store = store.lock().unwrap_or_else(|e| e.into_inner());
    let mut moved = HashSet::new();
    let key = sorted_key(account);
    let since = store.setting(&key)?.and_then(|v| v.parse::<i64>().ok());
    let newest = store.newest_received(account, INBOX)?;
    let Some(since) = since else {
        // The first time: what is already here stays as it is.
        store.set_setting(&key, &newest.unwrap_or_default().to_string())?;
        return Ok(moved);
    };
    if newest.is_none_or(|n| n <= since) {
        return Ok(moved);
    }
    let arrived = store.received_since(account, INBOX, since)?;
    for m in &arrived {
        if !store.is_blocked(&m.from_email)? {
            continue;
        }
        store.set_hidden(account, &m.mailbox, m.uid, true)?;
        store.queue_change(account, &m.mailbox, m.uid, Change::Move(FolderRole::Trash))?;
        moved.insert((m.mailbox.clone(), m.uid));
    }
    let last = arrived.iter().map(|m| m.received_at).max().unwrap_or(since);
    store.set_setting(&key, &last.max(since).to_string())?;
    Ok(moved)
}

/// Looks at what a sync round brought, after it: mail from a blocked
/// sender makes no notification. Returns whether anything waits for the
/// server.
pub fn after_sync(
    store: &Mutex<Store>,
    account: AccountId,
    report: &mut SyncReport,
) -> Result<bool> {
    let moved = apply(store, account)?;
    report
        .arrived
        .retain(|a| !moved.contains(&(a.summary.mailbox.clone(), a.summary.uid)));
    Ok(!moved.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Account, AccountKind, Flags, MessageSummary, Security, Server};

    fn mail(account: AccountId, uid: u32, from: &str, received_at: i64) -> MessageSummary {
        MessageSummary {
            account,
            mailbox: INBOX.into(),
            uid,
            from_name: String::new(),
            from_email: from.into(),
            to: String::new(),
            subject: "Hello".into(),
            preview: String::new(),
            received_at,
            flags: Flags::default(),
            reply: Default::default(),
            list: Default::default(),
        }
    }

    #[test]
    fn only_new_mail_from_a_blocked_sender_goes_to_trash() {
        let server = |port| Server {
            host: "mail.example.org".into(),
            port,
            security: Security::Tls,
        };
        let mut store = Store::open_in_memory().unwrap();
        let work = store
            .add_account(&Account {
                id: AccountId(0),
                name: "Work".into(),
                email: "a@example.org".into(),
                sender_name: String::new(),
                color: "#3451D1".into(),
                kind: AccountKind::Imap {
                    imap: server(993),
                    smtp: server(465),
                    username: "a@example.org".into(),
                },
            })
            .unwrap();
        store.set_blocked("Sara@example.org", true).unwrap();
        store
            .upsert_messages(&[mail(work, 1, "sara@example.org", 100)])
            .unwrap();
        // Left over from an older version: nothing runs it any more.
        store.add_legacy_rule("julia", "archive", "").unwrap();
        let store = Mutex::new(store);

        // The first look leaves what is there.
        assert!(apply(&store, work).unwrap().is_empty());
        store
            .lock()
            .unwrap()
            .upsert_messages(&[
                mail(work, 2, "julia@example.org", 200),
                mail(work, 3, "sara@example.org", 300),
            ])
            .unwrap();
        assert_eq!(
            apply(&store, work).unwrap(),
            HashSet::from([(INBOX.to_string(), 3)])
        );
        assert!(apply(&store, work).unwrap().is_empty());
        let s = store.lock().unwrap();
        let queued = s.pending_changes(work).unwrap();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].uid, 3);
        assert_eq!(queued[0].change, Change::Move(FolderRole::Trash));
        // Hidden here at once; the other one stays in the inbox.
        let left = s.received_since(work, INBOX, 100).unwrap();
        assert_eq!(left.iter().map(|m| m.uid).collect::<Vec<_>>(), [2]);
    }
}
