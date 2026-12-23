//! Snoozes, waiting mail and reminders.

use super::{imap_account, msg};
use crate::model::{AccountId, Folder, ListInfo, MessageSummary, ReplyInfo};
use crate::pending::Change;
use crate::store::snoozes::closer;
use crate::store::Store;

#[test]
fn waiting_keeps_sent_mail_nobody_answered() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
    let day = 86_400;
    let now = 100 * day;
    let sent = |uid, at, to: &str, preview: &str, refs: &str| MessageSummary {
        mailbox: "Sent".into(),
        from_email: "matteo@studio.it".into(),
        preview: preview.into(),
        reply: ReplyInfo {
            message_id: format!("<s{uid}@studio.it>"),
            references: refs.into(),
            recipients: to.into(),
            ..ReplyInfo::default()
        },
        ..msg(a, uid, at, true)
    };
    store
        .upsert_messages(&[
            sent(
                1,
                now - 5 * day,
                "julia@example.org matteo@studio.it",
                "Can you send the quote?",
                "",
            ),
            sent(
                2,
                now - 4 * day,
                "anna@example.org",
                "Are we still on for Friday?",
                "",
            ),
            sent(
                3,
                now - 3 * day,
                "luca@example.org",
                "Thanks! On Oct 2, Luca wrote: here",
                "",
            ),
            sent(
                4,
                now - 2 * day,
                "noreply@shop.example",
                "Where is my parcel?",
                "",
            ),
            sent(
                5,
                now - 2 * day,
                "matteo@studio.it",
                "Note to self about taxes",
                "",
            ),
            sent(6, now - 40 * day, "paolo@example.org", "Long ago", ""),
            sent(7, now - day, "news@list.example", "Please remove me", ""),
        ])
        .unwrap();
    // Anna answered.
    store
        .upsert_messages(&[MessageSummary {
            from_email: "anna@example.org".into(),
            reply: ReplyInfo {
                message_id: "<a1@example.org>".into(),
                references: "<s2@studio.it>".into(),
                ..ReplyInfo::default()
            },
            ..msg(a, 20, now - 3 * day, false)
        }])
        .unwrap();
    // The list sends newsletters.
    store
        .upsert_messages(&[MessageSummary {
            from_email: "news@list.example".into(),
            list: ListInfo {
                unsubscribe: "https://list.example/u".into(),
                ..ListInfo::default()
            },
            ..msg(a, 21, now - 6 * day, false)
        }])
        .unwrap();
    let uids = |store: &Store| -> Vec<u32> {
        store
            .waiting(None, now)
            .unwrap()
            .iter()
            .map(|m| m.uid)
            .collect()
    };
    assert_eq!(uids(&store), [1]);
    assert_eq!(
        store.waiting(None, now).unwrap()[0].reply.recipients,
        "julia@example.org"
    );
    // Writing again: the newer one waits instead.
    store
        .upsert_messages(&[sent(
            8,
            now - day,
            "julia@example.org",
            "Any news on the quote?",
            "<s1@studio.it>",
        )])
        .unwrap();
    assert_eq!(uids(&store), [8]);
    store.stop_waiting(a, "<s8@studio.it>").unwrap();
    assert!(uids(&store).is_empty());
    assert!(store.waiting(Some(a), now).unwrap().is_empty());
}

/// A store with Luca's quote in Sent, sent at `sent_at`, waiting for
/// a reply.
fn quote_waiting(sent_at: i64) -> (Store, AccountId) {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
    store
        .upsert_messages(&[MessageSummary {
            mailbox: "Sent".into(),
            from_email: "matteo@studio.it".into(),
            subject: "Quote for the Acme site".into(),
            preview: "Here is the quote for the new site.".into(),
            reply: ReplyInfo {
                message_id: "<q1@studio.it>".into(),
                recipients: "luca@example.org".into(),
                ..ReplyInfo::default()
            },
            ..msg(a, 1, sent_at, true)
        }])
        .unwrap();
    (store, a)
}

#[test]
fn a_reminder_is_kept_for_waiting_mail() {
    let day = 86_400;
    let now = 100 * day;
    let (store, a) = quote_waiting(now);
    assert!(store.reply_reminders(None).unwrap().is_empty());
    store
        .set_reply_reminder(a, "<q1@studio.it>", Some(now + 3 * day))
        .unwrap();
    assert_eq!(
        store.reply_reminders(Some(a)).unwrap()[&(a, "<q1@studio.it>".to_owned())],
        now + 3 * day
    );
    // Not back yet; the watcher looks again then.
    assert!(store.reminded(None, now + day).unwrap().is_empty());
    assert_eq!(store.next_due(a, now).unwrap(), Some(now + 3 * day));
    // Picked again, the later time stands; Don't remind me forgets it.
    store
        .set_reply_reminder(a, "<q1@studio.it>", Some(now + 7 * day))
        .unwrap();
    assert_eq!(store.next_due(a, now).unwrap(), Some(now + 7 * day));
    store.set_reply_reminder(a, "<q1@studio.it>", None).unwrap();
    assert!(store.reply_reminders(None).unwrap().is_empty());
    assert_eq!(store.next_due(a, now).unwrap(), None);
    // Stop waiting forgets it too.
    store
        .set_reply_reminder(a, "<q1@studio.it>", Some(now + day))
        .unwrap();
    store.stop_waiting(a, "<q1@studio.it>").unwrap();
    assert!(store.reply_reminders(None).unwrap().is_empty());
}

#[test]
fn a_reminder_comes_back_when_due_and_notifies_once() {
    let day = 86_400;
    let now = 100 * day;
    let (store, a) = quote_waiting(now);
    let at = now + 3 * day;
    store
        .set_reply_reminder(a, "<q1@studio.it>", Some(at))
        .unwrap();
    let back = store.reminded(Some(a), at).unwrap();
    assert_eq!(back.len(), 1);
    assert_eq!((back[0].0.uid, back[0].1), (1, at));
    // Only the people it waits on.
    assert_eq!(back[0].0.reply.recipients, "luca@example.org");
    // Passed, the watcher no longer waits for it.
    assert_eq!(store.next_due(a, at).unwrap(), None);
    let told = store.take_reminded(at + 60).unwrap();
    assert_eq!(told.len(), 1);
    assert!(store.take_reminded(at + 120).unwrap().is_empty());
    // It stays at the top of the inbox until someone answers.
    assert_eq!(store.reminded(None, at + day).unwrap().len(), 1);
}

#[test]
fn a_reply_takes_the_reminder_away() {
    let day = 86_400;
    let now = 100 * day;
    let (mut store, a) = quote_waiting(now);
    store
        .set_reply_reminder(a, "<q1@studio.it>", Some(now + 3 * day))
        .unwrap();
    assert_eq!(store.drop_answered_reminders(a).unwrap(), 0);
    // Luca answers the next day.
    store
        .upsert_messages(&[MessageSummary {
            from_email: "luca@example.org".into(),
            reply: ReplyInfo {
                message_id: "<l1@example.org>".into(),
                references: "<q1@studio.it>".into(),
                ..ReplyInfo::default()
            },
            ..msg(a, 20, now + day, false)
        }])
        .unwrap();
    assert!(store.reminded(None, now + 3 * day).unwrap().is_empty());
    assert_eq!(store.drop_answered_reminders(a).unwrap(), 1);
    assert!(store.reply_reminders(None).unwrap().is_empty());
    assert!(store.take_reminded(now + 4 * day).unwrap().is_empty());
}

#[test]
fn waiting_leaves_out_leaving_lists_and_forwards() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
    let day = 86_400;
    let now = 100 * day;
    let sent = |uid, to: &str, subject: &str| MessageSummary {
        mailbox: "Sent".into(),
        from_email: "matteo@studio.it".into(),
        subject: subject.into(),
        preview: "Hello".into(),
        reply: ReplyInfo {
            message_id: format!("<s{uid}@studio.it>"),
            recipients: to.into(),
            ..ReplyInfo::default()
        },
        ..msg(a, uid, now - day, true)
    };
    store
        .upsert_messages(&[
            sent(1, "32.mrtvg2@unsub.shop.example", "Unsubscribe"),
            sent(2, "luca@example.org", "Fwd: the tickets"),
            sent(3, "leave-42@lists.example", "Hello"),
            sent(4, "anna@example.org", ""),
        ])
        .unwrap();
    // A list that takes requests to leave by mail.
    store
        .upsert_messages(&[MessageSummary {
            from_email: "digest@lists.example".into(),
            list: ListInfo {
                unsubscribe: "<mailto:Leave-42@lists.example>".into(),
                ..ListInfo::default()
            },
            ..msg(a, 20, now - 5 * day, false)
        }])
        .unwrap();
    let uids: Vec<u32> = store
        .waiting(None, now)
        .unwrap()
        .iter()
        .map(|m| m.uid)
        .collect();
    assert_eq!(uids, [4]);
}

#[test]
fn closers_only_close() {
    assert!(closer("Thanks!"));
    assert!(closer("Ok, great 👍"));
    assert!(closer(
        "Grazie mille! Il giorno lun 2 ott, Luca ha scritto: ecco"
    ));
    assert!(!closer("Thanks, can you also send the invoice?"));
    assert!(!closer(""));
}

#[test]
fn snoozes_follow_the_message_to_its_new_folder() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    store
        .set_folder_role(a, Folder::Snoozed, "Snoozed")
        .unwrap();
    let mut first = msg(a, 1, 100, true);
    first.reply.message_id = "<m1@example.org>".into();
    store.upsert_messages(&[first.clone()]).unwrap();
    store.snooze(a, "INBOX", &[1], 5_000).unwrap();
    assert_eq!(store.unified(Folder::Inbox, None, 10).unwrap().len(), 0);

    // The server moved it, without keywords: a new UID in Snoozed.
    store.remove_messages(a, "INBOX", &[1]).unwrap();
    let mut moved = first;
    moved.mailbox = "Snoozed".into();
    moved.uid = 7;
    store.upsert_messages(&[moved]).unwrap();
    let snoozed = store.snoozed_page(None, 0, 10).unwrap();
    assert_eq!((snoozed[0].0.uid, snoozed[0].1), (7, Some(5_000)));
    assert_eq!(store.next_wake(a).unwrap(), Some(5_000));

    // Not yet, then yes.
    assert_eq!(store.queue_wakes(a, 4_999).unwrap(), 0);
    assert_eq!(store.queue_wakes(a, 5_000).unwrap(), 1);
    assert_eq!(store.queue_wakes(a, 5_001).unwrap(), 0);
    let pending = store.pending_changes(a).unwrap();
    assert_eq!(pending[0].change, Change::Wake(5_000));
    assert!(store.snoozed_page(None, 0, 10).unwrap().is_empty());
    assert_eq!(store.next_wake(a).unwrap(), None);
}

#[test]
fn a_reply_brings_a_message_snoozed_unless_reply_back() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    store
        .set_folder_role(a, Folder::Snoozed, "Snoozed")
        .unwrap();
    let mut asked = msg(a, 1, 100, true);
    asked.reply.message_id = "<q@example.org>".into();
    store.upsert_messages(&[asked.clone()]).unwrap();
    store.snooze(a, "INBOX", &[1], 900_000).unwrap();
    store.snooze_unless_reply(a, "INBOX", &[1], 1_000).unwrap();
    store.remove_messages(a, "INBOX", &[1]).unwrap();
    asked.mailbox = "Snoozed".into();
    asked.uid = 7;
    store.upsert_messages(&[asked]).unwrap();
    assert_eq!(store.next_wake(a).unwrap(), Some(900_000));

    // Our own message in the thread is no reply.
    let mut mine = msg(a, 2, 2_000, true);
    mine.from_email = "A@example.org".into();
    mine.reply.message_id = "<mine@example.org>".into();
    mine.reply.references = "<q@example.org>".into();
    store.upsert_messages(&[mine]).unwrap();
    assert_eq!(store.queue_wakes(a, 2_000).unwrap(), 0);

    // Someone else's is: it comes back now.
    let mut theirs = msg(a, 3, 3_000, true);
    theirs.reply.message_id = "<r@example.org>".into();
    theirs.reply.references = "<q@example.org>".into();
    store.upsert_messages(&[theirs]).unwrap();
    assert_eq!(store.next_wake(a).unwrap(), Some(0));
    assert_eq!(store.queue_wakes(a, 3_000).unwrap(), 1);
    assert_eq!(
        store.pending_changes(a).unwrap()[0].change,
        Change::Wake(900_000)
    );
}
