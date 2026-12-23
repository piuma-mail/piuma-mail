//! Folders, messages and the changes waiting for the server.

use super::{imap_account, msg};
use crate::model::{AccountId, Flags, Folder, MessageSummary, ReplyInfo, Section};
use crate::pending::{Change, Refusal, GIVE_UP_AFTER, MAX_ATTEMPTS, REFUSED_ATTEMPTS};
use crate::store::{AccountFolder, MailboxState, Store};

#[test]
fn a_message_knows_its_shared_folder() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
    store
        .upsert_messages(&[
            MessageSummary {
                mailbox: "Sent".into(),
                ..msg(a, 1, 100, true)
            },
            MessageSummary {
                mailbox: "Clients".into(),
                ..msg(a, 2, 100, true)
            },
        ])
        .unwrap();
    assert_eq!(store.folder_of(a, "Sent", 1).unwrap(), Some(Folder::Sent));
    assert_eq!(store.folder_of(a, "Clients", 2).unwrap(), None);
    assert_eq!(store.folder_of(a, "Sent", 9).unwrap(), None);
}

#[test]
fn recipients_are_kept_and_read_again() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    let mut m = msg(a, 1, 100, false);
    m.reply.recipients = "fatture@studio.it".into();
    store.upsert_messages(&[m, msg(a, 2, 200, false)]).unwrap();
    assert_eq!(
        store.recipients(a, "INBOX", 1).unwrap(),
        "fatture@studio.it"
    );
    assert_eq!(store.recipients(a, "INBOX", 2).unwrap(), "");
    store
        .set_recipients(a, "INBOX", &[(2, "info@studio.it".into())])
        .unwrap();
    assert_eq!(store.recipients(a, "INBOX", 2).unwrap(), "info@studio.it");
    assert_eq!(store.recipients(a, "INBOX", 9).unwrap(), "");
}

#[test]
fn jmap_ids_get_numbers_that_are_never_reused() {
    let mut store = Store::open_in_memory().unwrap();
    let account = store
        .add_account(&imap_account("Work", "a@example.com", "#3451D1"))
        .unwrap();
    let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(
        store
            .add_jmap_ids(account, "INBOX", &ids(&["Ma", "Mb"]))
            .unwrap(),
        [1, 2]
    );
    // Known ids keep their number; new ones carry on.
    assert_eq!(
        store
            .add_jmap_ids(account, "INBOX", &ids(&["Mb", "Mc"]))
            .unwrap(),
        [2, 3]
    );
    assert_eq!(
        store.jmap_id(account, "INBOX", 3).unwrap().as_deref(),
        Some("Mc")
    );
    store.remove_messages(account, "INBOX", &[3]).unwrap();
    assert_eq!(store.jmap_id(account, "INBOX", 3).unwrap(), None);
    assert_eq!(
        store.add_jmap_ids(account, "INBOX", &ids(&["Md"])).unwrap(),
        [4]
    );
    let known = store.jmap_ids(account, "INBOX").unwrap();
    assert_eq!(known.len(), 3);
    assert_eq!(known["Ma"], 1);
    // Other folders count on their own.
    assert_eq!(
        store.add_jmap_ids(account, "Mbx2", &ids(&["Ma"])).unwrap(),
        [1]
    );
}

#[test]
fn upsert_updates_and_flags_change() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    store.upsert_messages(&[msg(a, 7, 100, false)]).unwrap();
    let mut changed = msg(a, 7, 100, false);
    changed.subject = "New subject".into();
    store.upsert_messages(&[changed]).unwrap();
    assert_eq!(store.unified(Folder::Inbox, None, 10).unwrap().len(), 1);

    let read = Flags {
        seen: true,
        flagged: true,
        answered: false,
    };
    assert!(store.set_flags(a, "INBOX", 7, read).unwrap());
    let m = store.message(a, "INBOX", 7).unwrap().unwrap();
    assert_eq!(m.subject, "New subject");
    assert_eq!(m.flags, read);
    assert!(!store.set_flags(a, "INBOX", 99, read).unwrap());
}

#[test]
fn pages_by_position_and_tracks_folder_state() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    let msgs: Vec<_> = (1..=10).map(|u| msg(a, u, u as i64 * 10, false)).collect();
    store.upsert_messages(&msgs).unwrap();
    assert_eq!(store.count(Folder::Inbox).unwrap(), 10);
    let page = store.unified_page(Folder::Inbox, 8, 5).unwrap();
    assert_eq!(page.iter().map(|m| m.uid).collect::<Vec<_>>(), [2, 1]);

    assert_eq!(store.mailbox_state(a, "INBOX").unwrap(), None);
    let state = MailboxState {
        uid_validity: 7,
        highest_modseq: Some(42),
    };
    store.set_mailbox_state(a, "INBOX", state).unwrap();
    assert_eq!(store.mailbox_state(a, "INBOX").unwrap(), Some(state));

    store.set_body(a, "INBOX", 3, "Hello").unwrap();
    store.remove_messages(a, "INBOX", &[3, 4]).unwrap();
    let mut uids = store.uids(a, "INBOX").unwrap();
    uids.sort();
    assert_eq!(uids, [1, 2, 5, 6, 7, 8, 9, 10]);
    assert_eq!(store.body(a, "INBOX", 3).unwrap(), None);

    let seen = Flags {
        seen: true,
        ..Flags::default()
    };
    let n = store
        .update_flags(a, "INBOX", &[(1, seen), (2, Flags::default()), (99, seen)])
        .unwrap();
    assert_eq!(n, 1);
    store.clear_mailbox(a, "INBOX").unwrap();
    assert_eq!(store.count(Folder::Inbox).unwrap(), 0);
}

#[test]
fn hidden_messages_leave_every_list_until_shown() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    let mut m = msg(a, 1, 100, false);
    m.reply = ReplyInfo {
        message_id: "<1@x>".into(),
        references: "<0@x>".into(),
        reply_to: "list@example.org".into(),
        recipients: String::new(),
        envelope: None,
    };
    store
        .upsert_messages(&[m.clone(), msg(a, 2, 200, true)])
        .unwrap();
    assert_eq!(store.message(a, "INBOX", 1).unwrap(), Some(m.clone()));

    store.set_hidden(a, "INBOX", 1, true).unwrap();
    assert_eq!(store.count(Folder::Inbox).unwrap(), 1);
    assert_eq!(
        store
            .unread_count(Folder::Inbox, None, Section::All)
            .unwrap(),
        0
    );
    assert_eq!(store.count_between(Folder::Inbox, 0, 1000).unwrap(), 1);
    assert_eq!(store.unified_page(Folder::Inbox, 0, 10).unwrap().len(), 1);
    // A sync that sees the message again does not bring it back.
    store.upsert_messages(&[m]).unwrap();
    assert_eq!(store.count(Folder::Inbox).unwrap(), 1);

    store.unhide_all().unwrap();
    assert_eq!(store.count(Folder::Inbox).unwrap(), 2);
}

#[test]
fn remembers_the_spam_folder_and_queues_spam_moves() {
    use crate::imap::FolderRole;
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    assert_eq!(store.junk_mailbox(a).unwrap(), None);
    store.set_junk_mailbox(a, Some("INBOX.Spam")).unwrap();
    assert_eq!(
        store.junk_mailbox(a).unwrap().as_deref(),
        Some("INBOX.Spam")
    );
    store.set_junk_mailbox(a, None).unwrap();
    assert_eq!(store.junk_mailbox(a).unwrap(), None);

    // Offline, Report spam waits as a spam move, not an archive.
    store.upsert_messages(&[msg(a, 1, 100, false)]).unwrap();
    store
        .queue_change(a, "INBOX", 1, Change::Move(FolderRole::Junk))
        .unwrap();
    let queued = store.pending_changes(a).unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].change, Change::Move(FolderRole::Junk));
}

#[test]
fn offline_changes_wait_and_are_given_up_after_a_few_tries() {
    use crate::imap::FolderRole;
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    store
        .upsert_messages(&[msg(a, 1, 100, false), msg(a, 2, 200, false)])
        .unwrap();
    store
        .queue_change(a, "INBOX", 1, Change::Seen(true))
        .unwrap();
    store
        .queue_change(a, "INBOX", 1, Change::Seen(false))
        .unwrap();
    store.set_hidden(a, "INBOX", 2, true).unwrap();
    store
        .queue_change(a, "INBOX", 2, Change::Move(FolderRole::Archive))
        .unwrap();
    let changes: Vec<_> = store
        .pending_changes(a)
        .unwrap()
        .into_iter()
        .map(|p| (p.uid, p.change))
        .collect();
    assert_eq!(
        changes,
        [
            (1, Change::Seen(false)),
            (2, Change::Move(FolderRole::Archive))
        ]
    );

    // A move on its way keeps the message hidden after a restart.
    store.unhide_all().unwrap();
    assert_eq!(store.count(Folder::Inbox).unwrap(), 1);

    let move_id = store.pending_changes(a).unwrap()[1].id;
    for _ in 0..REFUSED_ATTEMPTS - 1 {
        assert_eq!(
            store
                .failed_changes(&[move_id], 1_000, Refusal::Permanent)
                .unwrap(),
            0
        );
    }
    assert_eq!(
        store
            .failed_changes(&[move_id], 1_000, Refusal::Permanent)
            .unwrap(),
        1
    );
    assert_eq!(store.pending_changes(a).unwrap().len(), 1);
    assert_eq!(store.count(Folder::Inbox).unwrap(), 2);

    let seen_id = store.pending_changes(a).unwrap()[0].id;
    store.drop_changes(&[seen_id]).unwrap();
    assert!(store.pending_changes(a).unwrap().is_empty());
}

/// A busy server (THROTTLED, UNAVAILABLE) costs a change nothing for a
/// day: tries are spaced out, and only many tries over a whole day
/// give it up.
#[test]
fn refused_for_now_waits_longer_each_time_and_gives_up_only_after_a_day() {
    use crate::imap::FolderRole;
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    store.upsert_messages(&[msg(a, 1, 100, false)]).unwrap();
    store.set_hidden(a, "INBOX", 1, true).unwrap();
    store
        .queue_change(a, "INBOX", 1, Change::Move(FolderRole::Trash))
        .unwrap();
    let id = store.pending_changes(a).unwrap()[0].id;
    let start = 1_000_000;
    // Five refusals within a minute, as five IDLE wakes would bring.
    let mut at = start;
    let mut waits = Vec::new();
    for _ in 0..5 {
        assert_eq!(
            store.failed_changes(&[id], at, Refusal::Temporary).unwrap(),
            0
        );
        // Not due again until its wait is over.
        assert!(store.due_changes(a, at).unwrap().is_empty());
        let next = store.next_due(a, at).unwrap().unwrap();
        waits.push(next - at);
        at = next;
        assert_eq!(store.due_changes(a, at).unwrap().len(), 1);
    }
    assert_eq!(waits, [60, 120, 240, 480, 960]);
    // Still hidden, still waiting, also after a restart.
    store.unhide_all().unwrap();
    assert_eq!(store.count(Folder::Inbox).unwrap(), 0);
    // Many more tries within the day: kept.
    for _ in 0..MAX_ATTEMPTS {
        at += 60 * 60;
        assert!(at - start < GIVE_UP_AFTER);
        store.failed_changes(&[id], at, Refusal::Temporary).unwrap();
    }
    assert_eq!(store.pending_changes(a).unwrap().len(), 1);
    // A day after the first refusal it is given up, and the message
    // is back.
    assert_eq!(
        store
            .failed_changes(&[id], start + GIVE_UP_AFTER, Refusal::Temporary)
            .unwrap(),
        1
    );
    assert!(store.pending_changes(a).unwrap().is_empty());
    assert_eq!(store.count(Folder::Inbox).unwrap(), 1);
}

/// Spam, Snooze and the way back from Snoozed hide their message like
/// Archive and Trash: kept hidden across a restart while on their way,
/// shown again when given up.
#[test]
fn every_move_kind_stays_hidden_while_queued_and_shows_when_given_up() {
    use crate::imap::FolderRole;
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    store
        .upsert_messages(&[msg(a, 1, 100, false), msg(a, 2, 200, false)])
        .unwrap();
    for (uid, change) in [
        (1, Change::Move(FolderRole::Junk)),
        (2, Change::Snooze(5_000)),
    ] {
        store.set_hidden(a, "INBOX", uid, true).unwrap();
        store.queue_change(a, "INBOX", uid, change).unwrap();
    }
    store.unhide_all().unwrap();
    assert_eq!(store.count(Folder::Inbox).unwrap(), 0);
    let ids: Vec<i64> = store
        .pending_changes(a)
        .unwrap()
        .iter()
        .map(|p| p.id)
        .collect();
    for _ in 0..REFUSED_ATTEMPTS {
        store
            .failed_changes(&ids, 1_000, Refusal::Permanent)
            .unwrap();
    }
    assert!(store.pending_changes(a).unwrap().is_empty());
    assert_eq!(store.count(Folder::Inbox).unwrap(), 2);
}

/// A folder renumbered on the server takes its waiting changes with it,
/// and what they had hidden shows again; other folders keep theirs.
#[test]
fn a_renumbered_folder_drops_its_changes_and_shows_their_messages() {
    use crate::imap::FolderRole;
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    store
        .upsert_messages(&[msg(a, 1, 100, false), msg(a, 2, 200, false)])
        .unwrap();
    store.set_hidden(a, "INBOX", 1, true).unwrap();
    store
        .queue_change(a, "INBOX", 1, Change::Move(FolderRole::Archive))
        .unwrap();
    store
        .queue_change(a, "INBOX", 2, Change::Seen(true))
        .unwrap();
    store
        .queue_change(a, "Work", 7, Change::Seen(true))
        .unwrap();
    store.drop_renumbered(a, "INBOX").unwrap();
    let left: Vec<_> = store
        .pending_changes(a)
        .unwrap()
        .into_iter()
        .map(|p| (p.mailbox, p.uid))
        .collect();
    assert_eq!(left, [("Work".to_owned(), 7)]);
    assert_eq!(store.count(Folder::Inbox).unwrap(), 2);
}

/// Flags the server sent before a read or unread change here reached
/// it don't undo the change.
#[test]
fn server_flags_leave_a_waiting_read_change_alone() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    store
        .upsert_messages(&[msg(a, 1, 100, false), msg(a, 2, 200, false)])
        .unwrap();
    store.set_seen(a, "INBOX", 1, true).unwrap();
    store
        .queue_change(a, "INBOX", 1, Change::Seen(true))
        .unwrap();
    let flagged_unread = Flags {
        seen: false,
        flagged: true,
        answered: false,
    };
    store
        .update_flags(a, "INBOX", &[(1, flagged_unread), (2, flagged_unread)])
        .unwrap();
    let one = store.message(a, "INBOX", 1).unwrap().unwrap().flags;
    assert!(one.seen, "the read change waiting wins");
    assert!(one.flagged, "the rest is the server's");
    assert!(!store.message(a, "INBOX", 2).unwrap().unwrap().flags.seen);
    // Once the server has it, its word counts again.
    store.settle_seen(a, "INBOX", &[1], true).unwrap();
    store
        .update_flags(a, "INBOX", &[(1, flagged_unread)])
        .unwrap();
    assert!(!store.message(a, "INBOX", 1).unwrap().unwrap().flags.seen);
}

#[test]
fn envelopes_are_kept_and_not_lost_to_a_flag_refresh() {
    use crate::envelope::{Address, Envelope};
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "w@example.org", "#2F8F83"))
        .unwrap();
    let envelope = Envelope {
        to: vec![
            Address::new("", "w@example.org"),
            Address::new("Bo", "bo@x.it"),
        ],
        cc: vec![Address::new("", "carla@x.it")],
        reply_to: vec![Address::new("", "desk@x.it"), Address::new("", "help@x.it")],
        ..Envelope::default()
    };
    let mut m = msg(a, 1, 100, false);
    m.reply.envelope = Some(envelope.clone());
    store.upsert_messages(&[m]).unwrap();
    assert_eq!(
        store.envelope(a, "INBOX", 1).unwrap(),
        Some(envelope.clone())
    );
    // A row seen again without its headers keeps what was read.
    store.upsert_messages(&[msg(a, 1, 100, true)]).unwrap();
    assert_eq!(store.envelope(a, "INBOX", 1).unwrap(), Some(envelope));
    // Mail kept before has none until it is read again.
    store.upsert_messages(&[msg(a, 2, 100, true)]).unwrap();
    assert_eq!(store.envelope(a, "INBOX", 2).unwrap(), None);
    let read = Envelope {
        list: true,
        ..Envelope::default()
    };
    store.set_envelope(a, "INBOX", 2, &read).unwrap();
    assert_eq!(store.envelope(a, "INBOX", 2).unwrap(), Some(read));
    assert_eq!(store.envelope(a, "INBOX", 99).unwrap(), None);
}

#[test]
fn folders_with_a_job_are_unified_across_accounts() {
    let mut store = Store::open_in_memory().unwrap();
    let p = store
        .add_account(&imap_account("Personal", "p@example.org", "#E0782F"))
        .unwrap();
    let w = store
        .add_account(&imap_account("Work", "w@example.org", "#2F8F83"))
        .unwrap();
    let in_folder = |a, uid, at, mailbox: &str| MessageSummary {
        mailbox: mailbox.into(),
        ..msg(a, uid, at, true)
    };
    // Cached before the folder's job was known: filed when it is.
    store
        .upsert_messages(&[in_folder(p, 1, 100, "Sent")])
        .unwrap();
    assert_eq!(store.count(Folder::Sent).unwrap(), 0);
    store.set_folder_role(p, Folder::Sent, "Sent").unwrap();
    store
        .set_folder_role(w, Folder::Sent, "Sent Items")
        .unwrap();
    store
        .upsert_messages(&[
            in_folder(w, 1, 300, "Sent Items"),
            in_folder(p, 2, 200, "Sent"),
            msg(p, 1, 400, false),
        ])
        .unwrap();
    let sent: Vec<_> = store
        .unified_page(Folder::Sent, 0, 10)
        .unwrap()
        .into_iter()
        .map(|m| (m.account, m.uid))
        .collect();
    assert_eq!(sent, [(w, 1), (p, 2), (p, 1)]);
    assert_eq!(store.count(Folder::Inbox).unwrap(), 1);
    assert_eq!(
        store.unified_page(Folder::Inbox, 0, 1).unwrap()[0].to,
        "Matteo"
    );
    assert_eq!(
        store.folder_mailbox(w, Folder::Sent).unwrap().as_deref(),
        Some("Sent Items")
    );
    assert_eq!(store.folder_mailbox(w, Folder::Archive).unwrap(), None);
    // The job moves to another folder: the old one leaves the list.
    store.set_folder_role(p, Folder::Sent, "Outbox").unwrap();
    assert_eq!(store.count(Folder::Sent).unwrap(), 1);
}

#[test]
fn gmail_folders_read_without_brackets() {
    let store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "me@gmail.com", "#3451D1"))
        .unwrap();
    let f = |mailbox: &str, name: &str, depth, selectable| AccountFolder {
        mailbox: mailbox.into(),
        name: name.into(),
        depth,
        selectable,
        unread: 0,
        total: 0,
        subscribed: true,
        delimiter: "/".into(),
    };
    store
        .set_account_folders(
            a,
            &[
                f("[Gmail]", "[Gmail]", 0, false),
                f("[Gmail]/Spam", "Spam", 1, true),
                f("[]", "[]", 0, true),
            ],
        )
        .unwrap();
    let names: Vec<(String, String)> = store
        .account_folders(a)
        .unwrap()
        .into_iter()
        .map(|f| (f.mailbox, f.name))
        .collect();
    assert!(names.contains(&("[Gmail]".into(), "Gmail".into())));
    assert!(names.contains(&("[Gmail]/Spam".into(), "Spam".into())));
    assert!(names.contains(&("[]".into(), "[]".into())));
}

#[test]
fn dragged_folders_keep_their_order_among_siblings() {
    let store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "me@work.it", "#3451D1"))
        .unwrap();
    let f = |mailbox: &str, depth| AccountFolder {
        mailbox: mailbox.into(),
        name: mailbox.rsplit('/').next().unwrap().into(),
        depth,
        selectable: true,
        unread: 0,
        total: 0,
        subscribed: true,
        delimiter: "/".into(),
    };
    let names = |store: &Store| -> Vec<String> {
        store
            .account_folders(a)
            .unwrap()
            .into_iter()
            .map(|f| f.mailbox)
            .collect()
    };
    store
        .set_account_folders(
            a,
            &[
                f("Clients", 0),
                f("Clients/Acme", 1),
                f("Clients/Bianchi", 1),
                f("Invoices", 0),
                f("Travel", 0),
            ],
        )
        .unwrap();
    store
        .set_folder_order(a, &["Travel".into(), "Clients".into(), "Invoices".into()])
        .unwrap();
    store
        .set_folder_order(a, &["Clients/Bianchi".into(), "Clients/Acme".into()])
        .unwrap();
    assert_eq!(
        names(&store),
        [
            "Travel",
            "Clients",
            "Clients/Bianchi",
            "Clients/Acme",
            "Invoices"
        ]
    );
    // The next look at the server keeps it; a new folder goes after.
    store
        .set_account_folders(
            a,
            &[
                f("Archive 2025", 0),
                f("Clients", 0),
                f("Clients/Acme", 1),
                f("Clients/Bianchi", 1),
                f("Invoices", 0),
                f("Travel", 0),
            ],
        )
        .unwrap();
    assert_eq!(
        names(&store),
        [
            "Travel",
            "Clients",
            "Clients/Bianchi",
            "Clients/Acme",
            "Invoices",
            "Archive 2025"
        ]
    );
}

#[test]
fn a_folder_left_as_it_was_needs_no_listing() {
    let store = {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
            .unwrap();
        let mail: Vec<_> = (1..=5).map(|u| msg(a, u, u as i64, false)).collect();
        store.upsert_messages(&mail).unwrap();
        store
    };
    let a = AccountId(1);
    assert!(!store.mailbox_unchanged(a, "INBOX", 7, Some(6), 5).unwrap());
    store
        .set_mailbox_scan(a, "INBOX", Some((7, 6, 5)), Some(3))
        .unwrap();
    assert!(store.mailbox_unchanged(a, "INBOX", 7, Some(6), 5).unwrap());
    // A new message, one gone, numbers renewed, no UIDNEXT: list it.
    assert!(!store.mailbox_unchanged(a, "INBOX", 7, Some(7), 6).unwrap());
    assert!(!store.mailbox_unchanged(a, "INBOX", 7, Some(6), 4).unwrap());
    assert!(!store.mailbox_unchanged(a, "INBOX", 8, Some(6), 5).unwrap());
    assert!(!store.mailbox_unchanged(a, "INBOX", 7, None, 5).unwrap());
    assert_eq!(store.flags_below(a, "INBOX").unwrap(), Some(3));
    assert_eq!(store.uids_below(a, "INBOX", Some(3), 10).unwrap(), [2, 1]);
    assert_eq!(store.uids_below(a, "INBOX", None, 2).unwrap(), [5, 4]);
    // A round that left work keeps the folder listed next time.
    store.set_mailbox_scan(a, "INBOX", None, None).unwrap();
    assert!(!store.mailbox_unchanged(a, "INBOX", 7, Some(6), 5).unwrap());
    store.clear_mailbox(a, "INBOX").unwrap();
    assert_eq!(store.flags_below(a, "INBOX").unwrap(), None);
}
