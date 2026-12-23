//! The lists and their conversations.

use super::{imap_account, msg};
use crate::groups::{AddressGroup, GroupAddress, Within};
use crate::model::{Folder, ListFilter, MessageSummary, ReplyInfo, Section};
use crate::pending::Change;
use crate::store::messages::SUBJECT_THREAD_DAYS;
use crate::store::Store;

#[test]
fn combined_rows_keep_cross_account_copies_and_fan_out_seen() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Info", "info@studio.it", "#2F8F83"))
        .unwrap();
    let b = store
        .add_account(&imap_account("Video", "video@studio.it", "#E0782F"))
        .unwrap();
    let mut first = msg(a, 1, 100, true);
    first.reply.message_id = "<quote@client.it>".into();
    let mut second = first.clone();
    second.account = b;
    second.uid = 7;
    second.flags.seen = false;
    let mut different = msg(b, 8, 90, true);
    different.reply.message_id = "<another@client.it>".into();
    different.subject = "Another request".into();
    store.upsert_messages(&[first, second, different]).unwrap();
    store
        .set_recipients(a, "INBOX", &[(1, "video@studio.it info@studio.it".into())])
        .unwrap();
    let rows = store
        .conversations_page(Folder::Inbox, None, Section::All, 0, 20)
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        store
            .conversation_count(Folder::Inbox, None, Section::All)
            .unwrap(),
        2
    );
    assert_eq!(
        store
            .conversation_count_between(Folder::Inbox, None, Section::All, 0, 200)
            .unwrap(),
        2
    );
    let copies = store
        .combined_copies(&rows[0].latest, Folder::Inbox, &Within::All)
        .unwrap();
    assert_eq!(copies.len(), 2);
    assert!(!copies.iter().all(|c| c.flags.seen));
    assert_eq!(copies[store.reply_copy(&copies).unwrap()].account, b);
    assert_eq!(
        store
            .conversations_page(Folder::Inbox, Some(b), Section::All, 0, 20)
            .unwrap()
            .len(),
        2
    );
    assert!(store
        .combined_copies(&rows[0].latest, Folder::Inbox, &Within::Account(a))
        .unwrap()
        .is_empty());
    let group = store
        .save_address_group(&AddressGroup {
            name: "Studio".into(),
            addresses: vec![
                GroupAddress {
                    account: a,
                    email: "info@studio.it".into(),
                },
                GroupAddress {
                    account: b,
                    email: "video@studio.it".into(),
                },
            ],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        store
            .conversation_count(Folder::Inbox, Within::Group(group), Section::All)
            .unwrap(),
        2
    );
    assert_eq!(
        store
            .combined_copies(&rows[0].latest, Folder::Inbox, &Within::Group(group))
            .unwrap()
            .len(),
        2
    );
    let page = store
        .conversations_page(Folder::Inbox, None, Section::All, 1, 1)
        .unwrap();
    assert_eq!(page[0].latest.reply.message_id, "<another@client.it>");
    store
        .set_recipients(a, "INBOX", &[(1, String::new())])
        .unwrap();
    assert_eq!(copies[store.reply_copy(&copies).unwrap()].account, a);
    let refs: Vec<_> = copies
        .iter()
        .map(|c| (c.account, c.mailbox.clone(), c.uid))
        .collect();
    for seen in [true, false] {
        store.set_copies_seen(&refs, seen).unwrap();
        assert_eq!(
            store
                .unread_count(Folder::Inbox, None, Section::All)
                .unwrap(),
            if seen { 0 } else { 1 }
        );
        for (account, mailbox, uid) in &refs {
            assert_eq!(
                store
                    .message(*account, mailbox, *uid)
                    .unwrap()
                    .unwrap()
                    .flags
                    .seen,
                seen
            );
        }
    }
}

#[test]
fn combined_rows_do_not_merge_same_account_folder_copies_or_empty_ids() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Info", "info@studio.it", "#2F8F83"))
        .unwrap();
    let mut first = msg(a, 1, 100, false);
    first.reply.message_id = "<quote@client.it>".into();
    let mut second = first.clone();
    second.mailbox = "Other inbox".into();
    store.upsert_messages(&[first, second]).unwrap();
    store
        .conn
        .execute("UPDATE message SET folder = 'inbox'", [])
        .unwrap();
    let all = store
        .conversations_page(Folder::Inbox, None, Section::All, 0, 20)
        .unwrap();
    let single = store
        .conversations_page(Folder::Inbox, Some(a), Section::All, 0, 20)
        .unwrap();
    assert_eq!(all, single);
    assert!(store
        .combined_copies(&all[0].latest, Folder::Inbox, &Within::All)
        .unwrap()
        .is_empty());
    store
        .upsert_messages(&[msg(a, 4, 200, false), msg(a, 5, 210, false)])
        .unwrap();
    assert_eq!(
        store
            .conversation_count(Folder::Inbox, None, Section::All)
            .unwrap(),
        store
            .conversation_count(Folder::Inbox, Some(a), Section::All)
            .unwrap()
    );
}

#[test]
fn replies_without_references_join_by_subject_and_people() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    let mail = |uid, at, from: &str, to: &str, subject: &str| MessageSummary {
        from_email: from.into(),
        subject: subject.into(),
        reply: ReplyInfo {
            message_id: format!("<m{uid}@example.org>"),
            recipients: to.into(),
            ..ReplyInfo::default()
        },
        ..msg(a, uid, at, true)
    };
    store
        .upsert_messages(&[
            mail(1, 100, "julia@example.org", "matteo@studio.it", "Quote"),
            // A reply from a client that sends no References.
            mail(2, 200, "matteo@studio.it", "julia@example.org", "Re: Quote"),
            mail(
                3,
                300,
                "julia@example.org",
                "matteo@studio.it",
                "RE: re: quote",
            ),
            // Same words, other people: its own conversation.
            mail(4, 400, "anna@example.org", "matteo@studio.it", "Re: Quote"),
            // Not a reply: same subject, still its own.
            mail(5, 500, "julia@example.org", "matteo@studio.it", "Quote"),
        ])
        .unwrap();
    let thread = |store: &Store, uid| store.thread_of(a, "INBOX", uid).unwrap();
    let first = thread(&store, 1);
    assert_eq!(thread(&store, 2), first);
    assert_eq!(thread(&store, 3), first);
    assert_ne!(thread(&store, 4), first);
    assert_ne!(thread(&store, 5), first);
    // Too long after, it starts again.
    store
        .upsert_messages(&[mail(
            6,
            100 + (SUBJECT_THREAD_DAYS + 1) * 86_400 + 300,
            "matteo@studio.it",
            "julia@example.org",
            "Re: Quote",
        )])
        .unwrap();
    assert_ne!(thread(&store, 6), first);
}

#[test]
fn unified_inbox_merges_accounts_newest_first_and_pages() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    let b = store
        .add_account(&imap_account("Work", "b@example.org", "#2F8F83"))
        .unwrap();
    store
        .upsert_messages(&[
            msg(a, 1, 100, true),
            msg(b, 1, 300, false),
            msg(a, 2, 200, false),
        ])
        .unwrap();

    let page1 = store.unified(Folder::Inbox, None, 2).unwrap();
    assert_eq!(
        page1.iter().map(|m| m.received_at).collect::<Vec<_>>(),
        [300, 200]
    );
    let page2 = store.unified(Folder::Inbox, Some(200), 2).unwrap();
    assert_eq!(
        page2.iter().map(|m| m.received_at).collect::<Vec<_>>(),
        [100]
    );
    assert_eq!(
        store
            .unread_count(Folder::Inbox, None, Section::All)
            .unwrap(),
        2
    );
}

#[test]
fn a_mute_follows_its_conversation_when_threads_merge() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "w@example.org", "#2F8F83"))
        .unwrap();
    // A reply arrives before the message it answers: its thread is the
    // parent's id, and it is muted under that id.
    let mut reply = msg(a, 2, 200, true);
    reply.reply.message_id = "<2@x.it>".into();
    reply.reply.references = "<1@x.it>".into();
    store.upsert_messages(&[reply]).unwrap();
    store.set_thread_muted(a, "INBOX", 2, true).unwrap();
    let before = store.thread_of(a, "INBOX", 2).unwrap();
    // The parent comes, with the conversation's real root: they merge.
    let mut parent = msg(a, 1, 100, true);
    parent.reply.message_id = "<1@x.it>".into();
    parent.reply.references = "<0@x.it>".into();
    store.upsert_messages(&[parent]).unwrap();
    let after = store.thread_of(a, "INBOX", 2).unwrap();
    assert_ne!(before, after, "the threads merged");
    assert!(
        store.thread_muted(a, "INBOX", 2).unwrap(),
        "{before} → {after}"
    );
    assert!(store.thread_muted(a, "INBOX", 1).unwrap());
}

#[test]
fn new_mail_in_a_muted_conversation_arrives_read() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "w@example.org", "#2F8F83"))
        .unwrap();
    let mut first = msg(a, 1, 100, true);
    first.reply.message_id = "<1@x.it>".into();
    store.upsert_messages(&[first]).unwrap();
    assert!(!store.thread_muted(a, "INBOX", 1).unwrap());
    store.set_thread_muted(a, "INBOX", 1, true).unwrap();
    assert!(store.thread_muted(a, "INBOX", 1).unwrap());

    let mut reply = msg(a, 2, 200, false);
    reply.reply.message_id = "<2@x.it>".into();
    reply.reply.references = "<1@x.it>".into();
    let mut other = msg(a, 3, 300, false);
    other.reply.message_id = "<3@x.it>".into();
    store.upsert_messages(&[reply.clone(), other]).unwrap();
    assert!(store.thread_muted(a, "INBOX", 2).unwrap());
    assert!(store.message(a, "INBOX", 2).unwrap().unwrap().flags.seen);
    assert!(!store.message(a, "INBOX", 3).unwrap().unwrap().flags.seen);
    // The server hears of it before its flags are read again.
    let pending = store.pending_changes(a).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].uid, 2);
    assert_eq!(pending[0].change, Change::Seen(true));
    // Marked unread again later, it stays unread.
    store.set_seen(a, "INBOX", 2, false).unwrap();
    store.upsert_messages(&[reply]).unwrap();
    assert!(!store.message(a, "INBOX", 2).unwrap().unwrap().flags.seen);

    store.set_thread_muted(a, "INBOX", 2, false).unwrap();
    assert!(!store.thread_muted(a, "INBOX", 1).unwrap());
    let mut later = msg(a, 4, 400, false);
    later.reply.references = "<1@x.it>".into();
    store.upsert_messages(&[later]).unwrap();
    assert!(!store.message(a, "INBOX", 4).unwrap().unwrap().flags.seen);
}

#[test]
fn deep_pages_of_a_big_inbox_are_fast() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    let msgs: Vec<_> = (1..=50_000)
        .map(|u| {
            let mut m = msg(a, u, (u % 9_000) as i64, false);
            m.reply.message_id = format!("<m{u}@example.org>");
            m
        })
        .collect();
    store.upsert_messages(&msgs).unwrap();
    let plan: String = store
        .conn
        .query_row(
            "EXPLAIN QUERY PLAN SELECT uid FROM message WHERE folder = 'inbox' AND hidden = 0
                 ORDER BY received_at DESC, account, uid DESC LIMIT 60 OFFSET 49000",
            [],
            |r| r.get(3),
        )
        .unwrap();
    assert!(plan.contains("message_by_folder"), "{plan}");
    assert!(!plan.contains("TEMP B-TREE"), "{plan}");
    let start = std::time::Instant::now();
    let page = store.unified_page(Folder::Inbox, 49_940, 60).unwrap();
    assert_eq!(page.len(), 60);
    eprintln!("deepest page in {:?}", start.elapsed());
    let start = std::time::Instant::now();
    let page = store
        .conversations_page(Folder::Inbox, None, Section::All, 49_940, 60)
        .unwrap();
    assert_eq!(page.len(), 60);
    eprintln!("deepest conversation page in {:?}", start.elapsed());
}

#[test]
fn unread_keeps_conversations_with_something_unread() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "w@example.org", "#2F8F83"))
        .unwrap();
    let mut shop = msg(a, 2, 200, false);
    shop.from_email = "no-reply@shop.example".into();
    store
        .upsert_messages(&[msg(a, 1, 100, false), shop, msg(a, 3, 300, true)])
        .unwrap();
    let unread = |section| ListFilter {
        section,
        unread: true,
        ..ListFilter::default()
    };
    let uids = |filter: ListFilter| -> Vec<u32> {
        store
            .conversations_page(Folder::Inbox, None, filter, 0, 10)
            .unwrap()
            .iter()
            .map(|c| c.latest.uid)
            .collect()
    };
    assert_eq!(uids(unread(Section::All)), [2, 1]);
    assert_eq!(uids(unread(Section::People)), [1]);
    assert_eq!(uids(unread(Section::Notifications)), [2]);
    assert_eq!(
        store
            .conversation_count(Folder::Inbox, None, unread(Section::People))
            .unwrap(),
        1
    );
}

#[test]
fn conversations_filter_by_account() {
    let mut store = Store::open_in_memory().unwrap();
    let p = store
        .add_account(&imap_account("Personal", "p@example.org", "#E0782F"))
        .unwrap();
    let w = store
        .add_account(&imap_account("Work", "w@example.org", "#2F8F83"))
        .unwrap();
    store
        .upsert_messages(&[
            msg(p, 1, 100, false),
            msg(w, 1, 200, true),
            msg(w, 2, 300, false),
        ])
        .unwrap();
    let uids = |account| -> Vec<_> {
        store
            .conversations_page(Folder::Inbox, account, Section::All, 0, 10)
            .unwrap()
            .iter()
            .map(|c| (c.latest.account, c.latest.uid))
            .collect()
    };
    assert_eq!(uids(None), [(w, 2), (w, 1), (p, 1)]);
    assert_eq!(uids(Some(w)), [(w, 2), (w, 1)]);
    assert_eq!(
        store
            .conversation_count(Folder::Inbox, Some(p), Section::All)
            .unwrap(),
        1
    );
    assert_eq!(
        store
            .unread_count(Folder::Inbox, Some(w), Section::All)
            .unwrap(),
        1
    );
    assert_eq!(
        store
            .unread_count(Folder::Inbox, None, Section::All)
            .unwrap(),
        2
    );
    assert_eq!(
        store
            .conversation_count_between(Folder::Inbox, Some(w), Section::All, 150, 400)
            .unwrap(),
        2
    );
}

#[test]
fn replies_gather_into_one_conversation_across_folders() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "w@example.org", "#2F8F83"))
        .unwrap();
    store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
    let mail = |uid, at, mailbox: &str, id: &str, refs: &str| MessageSummary {
        mailbox: mailbox.into(),
        reply: ReplyInfo {
            message_id: id.into(),
            references: refs.into(),
            reply_to: String::new(),
            recipients: String::new(),
            envelope: None,
        },
        ..msg(a, uid, at, true)
    };
    store
        .upsert_messages(&[
            mail(1, 100, "INBOX", "<q1@x>", ""),
            mail(1, 200, "Sent", "<q2@x>", "<q1@x>"),
            // Only In-Reply-To, and its parent arrives later.
            mail(3, 400, "INBOX", "<q4@x>", "<q3@x>"),
            mail(4, 150, "INBOX", "<other@x>", ""),
        ])
        .unwrap();
    assert_eq!(
        store
            .conversation_count(Folder::Inbox, None, Section::All)
            .unwrap(),
        3
    );
    store
        .upsert_messages(&[mail(2, 300, "INBOX", "<q3@x>", "<q1@x> <q2@x>")])
        .unwrap();
    // The same message copied into a second folder counts once.
    store
        .set_folder_role(a, Folder::Archive, "Archive")
        .unwrap();
    store
        .upsert_messages(&[mail(9, 300, "Archive", "<q3@x>", "<q1@x> <q2@x>")])
        .unwrap();

    let inbox = store
        .conversations_page(Folder::Inbox, None, Section::All, 0, 10)
        .unwrap();
    let rows: Vec<_> = inbox.iter().map(|c| (c.latest.uid, c.messages)).collect();
    assert_eq!(rows, [(3, 4), (4, 1)]);
    assert_eq!(
        store
            .conversation_count(Folder::Inbox, None, Section::All)
            .unwrap(),
        2
    );
    assert_eq!(
        store
            .conversation_count_between(Folder::Inbox, None, Section::All, 0, 350)
            .unwrap(),
        1
    );
    let sent = store
        .conversations_page(Folder::Sent, None, Section::All, 0, 10)
        .unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].thread, inbox[0].thread);

    let thread: Vec<_> = store
        .conversation(a, &inbox[0].thread)
        .unwrap()
        .into_iter()
        .map(|(m, folder)| (m.mailbox, m.uid, folder))
        .collect();
    assert_eq!(
        thread,
        [
            ("INBOX".to_owned(), 1, Some(Folder::Inbox)),
            ("Sent".to_owned(), 1, Some(Folder::Sent)),
            ("INBOX".to_owned(), 2, Some(Folder::Inbox)),
            ("INBOX".to_owned(), 3, Some(Folder::Inbox)),
        ]
    );
}

#[test]
fn the_reader_pages_from_where_it_stopped_and_counts_once() {
    let dir = std::env::temp_dir().join(format!("piuma-pages-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("piuma.db");
    let (mut store, _) = Store::open_file(&path).unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    let b = store
        .add_account(&imap_account("Home", "b@example.org", "#E0782F"))
        .unwrap();
    // Ties on the time, across accounts, to test the order fully.
    let mail: Vec<_> = (1..=500)
        .flat_map(|u| {
            [
                msg(a, u, (u / 3) as i64, false),
                msg(b, u, (u / 3) as i64, false),
            ]
        })
        .collect();
    store.upsert_messages(&mail).unwrap();
    let reader = Store::open_reader(&path).unwrap();
    let all = store
        .conversations_page(Folder::Inbox, None, Section::All, 0, 2_000)
        .unwrap();
    assert_eq!(all.len(), 1_000);
    let mut paged = Vec::new();
    for page in 0..10 {
        paged.extend(
            reader
                .conversations_page(Folder::Inbox, None, Section::All, page * 100, 100)
                .unwrap(),
        );
    }
    assert_eq!(paged, all);
    // Out of order, and again after a write: the same rows.
    let again = reader
        .conversations_page(Folder::Inbox, None, Section::All, 450, 30)
        .unwrap();
    assert_eq!(again, all[450..480]);
    assert_eq!(
        reader
            .conversation_count(Folder::Inbox, None, Section::All)
            .unwrap(),
        1_000
    );
    store.set_hidden(a, "INBOX", 500, true).unwrap();
    assert_eq!(
        reader
            .conversation_count(Folder::Inbox, None, Section::All)
            .unwrap(),
        999
    );
    let after = reader
        .conversations_page(Folder::Inbox, None, Section::All, 100, 100)
        .unwrap();
    let expected = store
        .conversations_page(Folder::Inbox, None, Section::All, 100, 100)
        .unwrap();
    assert_eq!(after, expected);
    drop((reader, store));
    let _ = std::fs::remove_dir_all(&dir);
}
