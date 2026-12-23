//! Background jobs, accounts being removed, and the room taken.

use rusqlite::params;

use super::{imap_account, msg, plan, subjects};
use crate::model::{AccountId, Flags, Folder, Section};
use crate::pending::Change;
use crate::search::Query;
use crate::store::maintenance::REMOVAL_ROWS;
use crate::store::newsletters::list_mailto;
use crate::store::storage::free_space;
use crate::store::{
    Restored, Store, StoreError, WaitingDraft, KEEP_BODIES_DAYS, KEEP_SERVER_FOUND_DAYS,
};

#[test]
fn a_removed_account_leaves_at_once_and_goes_in_steps() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    let b = store
        .add_account(&imap_account("Home", "b@example.org", "#E0782F"))
        .unwrap();
    let mut mail: Vec<_> = (1..=(REMOVAL_ROWS as u32 * 2 + 10))
        .map(|u| msg(a, u, u as i64, false))
        .collect();
    mail.push(msg(b, 1, 5, false));
    store.upsert_messages(&mail).unwrap();
    store.set_body(a, "INBOX", 1, "the body").unwrap();
    assert_eq!(store.unsent(a).unwrap(), (0, 0));
    // What names it, synced or not.
    for key in [
        format!("account.{}.folders", a.0),
        format!("notify.loud.{}", a.0),
    ] {
        store.set_setting(&key, "x").unwrap();
    }

    store.start_removing_account(a).unwrap();
    // Gone from the lists, the search and the accounts at once.
    assert_eq!(store.accounts().unwrap().len(), 1);
    assert_eq!(
        store
            .conversation_count(Folder::Inbox, None, Section::All)
            .unwrap(),
        1
    );
    assert_eq!(store.search(&Query::parse("message"), 10).unwrap().total, 1);
    // With no words too, and among what a server search brought.
    assert_eq!(
        store.search(&Query::parse("is:unread"), 10).unwrap().total,
        1
    );
    assert!(store
        .search_hits_at(&[(a, "INBOX".into(), 1)])
        .unwrap()
        .is_empty());
    assert_eq!(
        store
            .search_hits_at(&[(b, "INBOX".into(), 1)])
            .unwrap()
            .len(),
        1
    );
    // Its address can be added again meanwhile.
    let again = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    assert_ne!(again, a);
    // The sync space no longer carries it (nor what names it): the
    // other devices see it removed, not renamed.
    let (rows, _) = store.space_rows(&[], false).unwrap();
    assert_eq!(rows["account"].len(), 2);
    assert!(rows["account"]
        .values()
        .all(|row| !row.v["email"].as_str().unwrap().contains("(removed")));

    // A step at a time, each a short write.
    let mut steps = 0;
    while store.maintain().unwrap() {
        steps += 1;
        assert!(steps < 100);
    }
    assert!(steps >= 3, "{steps}");
    let left: i64 = store
        .conn
        .query_row(
            "SELECT COUNT(*) FROM message WHERE account = ?1",
            [a.0],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
    let rows: i64 = store
        .conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM account WHERE id = ?1)
                      + (SELECT COUNT(*) FROM message_body WHERE account = ?1)
                      + (SELECT COUNT(*) FROM account_removal)",
            [a.0],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rows, 0);
    assert_eq!(store.uids(b, "INBOX").unwrap(), [1]);
    // Its last step took what named it too.
    assert_eq!(
        store.setting(&format!("account.{}.folders", a.0)).unwrap(),
        None
    );
    assert_eq!(
        store.setting(&format!("notify.loud.{}", a.0)).unwrap(),
        None
    );
}

/// Mail a server search brought from outside the sync is the first to
/// go when room is made, before any body of synced mail, and with its
/// row: searching again finds it. What the person kept stays.
#[test]
fn mail_found_on_the_server_goes_first_when_room_is_made() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    let b = store
        .add_account(&imap_account("Home", "b@example.org", "#E0782F"))
        .unwrap();
    let day = 86_400;
    let now = crate::pending::now();
    // 1 synced, recent; 2..=6 found by a server search, years old.
    let mut rows = vec![msg(a, 1, now - day, true)];
    for uid in 2..=6 {
        rows.push(msg(a, uid, now - 900 * day, true));
    }
    rows.push(msg(b, 7, now - 900 * day, true));
    store.upsert_messages(&rows).unwrap();
    for uid in 1..=6 {
        store.set_body(a, "INBOX", uid, "kept body").unwrap();
    }
    store.set_body(b, "INBOX", 7, "kept body").unwrap();
    store
        .note_server_found(a, "INBOX", &[2, 3, 4, 5, 6], 7)
        .unwrap();
    store.note_server_found(b, "INBOX", &[7], 7).unwrap();
    store
        .conn
        .execute(
            "INSERT INTO inline_image (account, mailbox, uid, cid, mime, data)
                 VALUES (?1, 'INBOX', 2, 'logo', 'image/png', x'00')",
            [a.0],
        )
        .unwrap();
    store
        .set_thumb(a, "INBOX", 2, (1, "photo.jpg"), b"jpg")
        .unwrap();
    // Snoozed on another device: in Snoozed, with no keyword here.
    store
        .upsert_messages(&[msg(a, 8, now - 900 * day, true)])
        .unwrap();
    store.note_server_found(a, "INBOX", &[8], 7).unwrap();
    store
        .conn
        .execute(
            "UPDATE message SET folder = 'snoozed' WHERE account = ?1 AND uid = 8",
            [a.0],
        )
        .unwrap();
    // Kept by the person: 3 starred, 4 labelled, 5 being moved.
    store
        .set_flags(
            a,
            "INBOX",
            3,
            Flags {
                seen: true,
                flagged: true,
                answered: false,
            },
        )
        .unwrap();
    store
        .conn
        .execute(
            "INSERT INTO message_labels (account, mailbox, uid, labels)
                 VALUES (?1, 'INBOX', 4, '$label_travel')",
            [a.0],
        )
        .unwrap();
    store
        .queue_change(a, "INBOX", 5, Change::MoveTo("Clients".into()))
        .unwrap();
    let there = |store: &Store, account: AccountId, uid: u32| -> bool {
        store
            .conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM message
                      WHERE account = ?1 AND mailbox = 'INBOX' AND uid = ?2)",
                params![account.0, uid],
                |r| r.get(0),
            )
            .unwrap()
    };

    // Found just now: the daily clean-up leaves it for a few days.
    store.queue_body_clean_up(now).unwrap();
    store.maintain_all().unwrap();
    assert!((2..=6).all(|uid| there(&store, a, uid)));

    // Found long ago: it goes, whole, before the synced mail's bodies,
    // which are inside the days kept and stay.
    store
        .conn
        .execute(
            "UPDATE server_found SET found_at = ?1",
            [now - (i64::from(KEEP_SERVER_FOUND_DAYS) + 1) * day],
        )
        .unwrap();
    store.queue_body_clean_up(now).unwrap();
    store.maintain_all().unwrap();
    assert!(!there(&store, a, 2) && !there(&store, a, 6));
    assert!(!there(&store, b, 7));
    assert_eq!(store.body(a, "INBOX", 2).unwrap(), None);
    assert!(store.inline_image(a, "INBOX", 2, "logo").unwrap().is_none());
    assert!(store
        .thumb(a, "INBOX", 2, (1, "photo.jpg"))
        .unwrap()
        .is_none());
    assert!(subjects(&store, "\"Message 2\"").is_empty());
    assert_eq!(
        store.server_found_uids(a, "INBOX").unwrap(),
        [3, 4, 5, 8].into()
    );
    // Kept ones stay in the lists of found mail; their bodies follow
    // the days kept, like synced mail (these are years old).
    for uid in [3, 4, 5] {
        assert!(there(&store, a, uid));
        assert_eq!(store.body(a, "INBOX", uid).unwrap(), None);
    }
    assert_eq!(
        store.body(a, "INBOX", 1).unwrap().as_deref(),
        Some("kept body")
    );

    // Kept for good still lets go of what a search brought.
    store.set_keep_bodies_days(None).unwrap();
    store
        .upsert_messages(&[msg(a, 6, now - 900 * day, true)])
        .unwrap();
    store.note_server_found(a, "INBOX", &[6], 7).unwrap();
    store
        .conn
        .execute("UPDATE server_found SET found_at = 0 WHERE uid = 6", [])
        .unwrap();
    store.queue_body_clean_up(now).unwrap();
    store.maintain_all().unwrap();
    assert!(!there(&store, a, 6));
    assert!(there(&store, a, 1));

    // "Clear cached mail" lets go of found mail at once, whenever it
    // was found, of that account only, and keeps what was kept.
    store
        .upsert_messages(&[msg(a, 6, now - 900 * day, true)])
        .unwrap();
    store.note_server_found(a, "INBOX", &[6], 7).unwrap();
    store
        .upsert_messages(&[msg(b, 7, now - 900 * day, true)])
        .unwrap();
    store.note_server_found(b, "INBOX", &[7], 7).unwrap();
    store.queue_clear_cached(a).unwrap();
    store.maintain_all().unwrap();
    assert!(!there(&store, a, 6));
    assert!(there(&store, b, 7));
    assert!([3, 4, 5].into_iter().all(|uid| there(&store, a, uid)));
    assert_eq!(store.body(a, "INBOX", 1).unwrap(), None);
    assert_eq!(store.body(a, "INBOX", 3).unwrap(), None);
}

#[test]
fn found_again_by_a_search_its_days_kept_start_over() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F6FE0"))
        .unwrap();
    let day = 86_400;
    let now = crate::pending::now();
    let keep = i64::from(KEEP_SERVER_FOUND_DAYS);
    // 1 synced; 2 and 3 found by a server search, years old.
    store
        .upsert_messages(&[
            msg(a, 1, now - day, true),
            msg(a, 2, now - 900 * day, true),
            msg(a, 3, now - 900 * day, true),
        ])
        .unwrap();
    store.note_server_found(a, "INBOX", &[2, 3], 7).unwrap();
    // Found most of the window ago; 2 found again now.
    store
        .execute_for_tests(&format!(
            "UPDATE server_found SET found_at = {}",
            now - (keep - 1) * day
        ))
        .unwrap();
    assert_eq!(store.refresh_server_found(a, "INBOX", &[1, 2]).unwrap(), 1);
    // Synced mail doesn't become found mail.
    assert_eq!(store.server_found_uids(a, "INBOX").unwrap(), [2, 3].into());
    // Two days later: 3's window is over, 2's started again.
    store
        .execute_for_tests(&format!(
            "UPDATE server_found SET found_at = found_at - {}",
            2 * day
        ))
        .unwrap();
    store.queue_body_clean_up(now).unwrap();
    store.maintain_all().unwrap();
    let left: std::collections::HashSet<u32> =
        store.uids(a, "INBOX").unwrap().into_iter().collect();
    assert_eq!(left, [1, 2].into());
    assert_eq!(store.server_found_uids(a, "INBOX").unwrap(), [2].into());
}

#[test]
fn old_whole_messages_are_let_go_and_fetched_again() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    let day = 86_400;
    let now = 1_000 * day;
    store.set_folder_role(a, Folder::Drafts, "Drafts").unwrap();
    let mut draft = msg(a, 3, now - 400 * day, true);
    draft.mailbox = "Drafts".into();
    store
        .upsert_messages(&[
            msg(a, 1, now - 400 * day, true),
            msg(a, 2, now - day, true),
            draft,
        ])
        .unwrap();
    // The word far down the message, past its preview.
    let long = |word: &str| format!("{}{word}", "Lorem ipsum dolor sit amet. ".repeat(20));
    store.set_body(a, "INBOX", 1, &long("osteria")).unwrap();
    store.set_body(a, "INBOX", 2, &long("trattoria")).unwrap();
    store.set_body(a, "Drafts", 3, &long("pizzeria")).unwrap();
    store
        .conn
        .execute(
            "INSERT INTO inline_image (account, mailbox, uid, cid, mime, data)
                 VALUES (?1, 'INBOX', 1, 'logo', 'image/png', x'00')",
            [a.0],
        )
        .unwrap();
    assert_eq!(store.keep_bodies_days().unwrap(), Some(KEEP_BODIES_DAYS));
    let before = store.storage().unwrap().accounts[0].bodies;

    store.queue_body_clean_up(now).unwrap();
    store.maintain_all().unwrap();
    // The old one is fetched again when opened; the list row stays,
    // and search still finds it by its subject and by its words.
    assert_eq!(store.body(a, "INBOX", 1).unwrap(), None);
    assert!(store.full_body(a, "INBOX", 1).unwrap().is_none());
    assert!(store.inline_image(a, "INBOX", 1, "logo").unwrap().is_none());
    store
        .conn
        .execute(
            "INSERT INTO message_fts (message_fts) VALUES ('integrity-check')",
            [],
        )
        .unwrap();
    assert_eq!(subjects(&store, "osteria"), ["Message 1"]);
    assert_eq!(subjects(&store, "\"Message 1\""), ["Message 1"]);
    // Its sender check waits for the body, rather than reading an
    // empty one.
    assert_eq!(store.sender_warning(a, "INBOX", 1).unwrap(), None);
    // A search index built again keeps the words of a body let go of.
    store.rebuild_search_index().unwrap();
    assert_eq!(subjects(&store, "osteria"), ["Message 1"]);
    // Not refetched ahead of time either.
    assert!(!store
        .inbox_without_body(a, "INBOX", 10)
        .unwrap()
        .contains(&1));
    // The new one and the draft stay.
    assert_eq!(subjects(&store, "trattoria"), ["Message 2"]);
    assert_eq!(subjects(&store, "pizzeria"), ["Message 3"]);
    assert!(store.storage().unwrap().accounts[0].bodies < before);
    // Fetched again, it is whole and found again.
    store.set_body(a, "INBOX", 1, &long("osteria")).unwrap();
    assert_eq!(subjects(&store, "osteria"), ["Message 1"]);

    // "Clear cached mail" lets go of the rest, drafts aside.
    store.queue_clear_cached(a).unwrap();
    store.maintain_all().unwrap();
    assert_eq!(store.body(a, "INBOX", 2).unwrap(), None);
    assert_eq!(store.body(a, "Drafts", 3).unwrap(), Some(long("pizzeria")));
    // Kept for good, nothing goes.
    store.set_keep_bodies_days(None).unwrap();
    assert_eq!(store.keep_bodies_days().unwrap(), None);
    store.set_body(a, "INBOX", 2, &long("trattoria")).unwrap();
    store.queue_body_clean_up(now + 1_000 * day).unwrap();
    store.maintain_all().unwrap();
    assert_eq!(subjects(&store, "trattoria"), ["Message 2"]);
}

#[test]
fn compacting_keeps_every_message_and_its_search() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    let mail: Vec<_> = (1..=300).map(|u| msg(a, u, u as i64, false)).collect();
    store.upsert_messages(&mail).unwrap();
    for uid in [5, 150, 299] {
        store
            .set_body(a, "INBOX", uid, &format!("word{uid} and more"))
            .unwrap();
    }
    // Gaps in the row numbers, the case VACUUM numbers again.
    store
        .remove_messages(a, "INBOX", &(1..=100).collect::<Vec<_>>())
        .unwrap();
    store.compact().unwrap();
    let id: bool = store
        .conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('message')
                                 WHERE name = 'id' AND pk = 1)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(id);
    let mode: i64 = store
        .conn
        .pragma_query_value(None, "auto_vacuum", |r| r.get(0))
        .unwrap();
    assert_eq!(mode, 2);
    assert_eq!(subjects(&store, "word150"), ["Message 150"]);
    assert_eq!(subjects(&store, "word299"), ["Message 299"]);
    assert!(subjects(&store, "word5").is_empty());
    assert_eq!(store.uids(a, "INBOX").unwrap().len(), 200);
    // Everything works as before on the new table: triggers, keys,
    // indexes, the cascade to bodies.
    store.upsert_messages(&[msg(a, 400, 400, false)]).unwrap();
    store.set_body(a, "INBOX", 400, "fresh word400").unwrap();
    assert_eq!(subjects(&store, "word400"), ["Message 400"]);
    store.remove_messages(a, "INBOX", &[150]).unwrap();
    assert!(subjects(&store, "word150").is_empty());
    let orphans: i64 = store
        .conn
        .query_row(
            "SELECT COUNT(*) FROM message_body b WHERE NOT EXISTS (
                     SELECT 1 FROM message m WHERE m.account = b.account
                       AND m.mailbox = b.mailbox AND m.uid = b.uid)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(orphans, 0);
    let plan = plan(
        &store,
        "SELECT uid FROM message WHERE lower(from_email) = 'x' ORDER BY received_at DESC",
        &[],
    );
    assert!(plan.contains("message_by_sender"), "{plan}");
    // A second time, nothing more to change: from now on room is
    // given back a few pages at a time.
    assert!(!store.needs_compacting().unwrap());
    store.compact().unwrap();
    assert_eq!(subjects(&store, "word299"), ["Message 299"]);
    let mail: Vec<_> = (500..=700).map(|u| msg(a, u, u as i64, false)).collect();
    store.upsert_messages(&mail).unwrap();
    for uid in 500..=700 {
        store
            .set_body(a, "INBOX", uid, &"filler ".repeat(400))
            .unwrap();
    }
    store
        .remove_messages(a, "INBOX", &(500..=700).collect::<Vec<_>>())
        .unwrap();
    let free = |s: &Store| -> i64 {
        s.conn
            .pragma_query_value(None, "freelist_count", |r| r.get(0))
            .unwrap()
    };
    assert!(free(&store) > 2);
    let mut steps = 0;
    while store.give_back_room(2).unwrap() {
        steps += 1;
        assert!(steps < 10_000);
    }
    assert!(steps > 0);
    assert_eq!(free(&store), 0);
    store.checkpoint().unwrap();
}

#[test]
fn compacting_a_file_needs_room_on_the_disk() {
    let dir = std::env::temp_dir().join(format!("piuma-compact-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("piuma.db");
    let (mut store, _) = Store::open_file(&path).unwrap();
    assert!(store.needs_compacting().unwrap());
    // The disk the database is on says how much is free.
    #[cfg(any(unix, windows))]
    assert!(free_space(&dir).is_some_and(|f| f > 0));
    store.compact().unwrap();
    assert!(!store.needs_compacting().unwrap());
    assert!(!store.give_back_room(100).unwrap());
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_account_with_unsent_mail_is_never_removed() {
    use crate::outbox::Outgoing;
    use crate::smtp::{ready, Draft};
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    store.upsert_messages(&[msg(a, 1, 1, false)]).unwrap();
    let draft = Draft {
        from_email: "a@example.org".into(),
        to: vec!["Luca <luca@example.org>".into()],
        subject: "Quote".into(),
        body: "Here it is.".into(),
        ..Draft::default()
    };
    let out = Outgoing {
        account: a,
        ready: ready(&draft).unwrap(),
        draft,
        saved: None,
        send_at: None,
        undo: false,
        redirect: false,
    };
    let queued = store.queue_outgoing(&out, 100).unwrap();
    let refused = store.queue_outgoing(&out, 110).unwrap();
    assert!(store.claim_outgoing(refused, "me", 120).unwrap());
    store.refused_outgoing(refused, "me", "550 no").unwrap();
    // Sent already (its copy for Sent still to file), or maybe sent:
    // not counted.
    for state in ["unfiled", "filing", "unknown"] {
        let id = store.queue_outgoing(&out, 130).unwrap();
        store
            .conn
            .execute(
                "UPDATE outbox SET state = ?2 WHERE id = ?1",
                params![id, state],
            )
            .unwrap();
    }
    let waiting = store
        .keep_waiting_draft(
            &WaitingDraft {
                id: 0,
                account: a,
                raw: b"To: sara@example.org\r\nSubject: Plans\r\n\r\nSoon".to_vec(),
                message_id: "<d1@example.org>".into(),
                earlier: None,
                signature: None,
                version: 0,
            },
            None,
            140,
        )
        .unwrap();
    assert_eq!(store.unsent(a).unwrap(), (2, 1));
    let list = store.unsent_mail(a).unwrap();
    assert_eq!(
        list.iter()
            .map(|u| (u.id, u.draft, u.subject.as_str(), u.state))
            .collect::<Vec<_>>(),
        [
            (queued, false, "Quote", Some(crate::outbox::State::Waiting)),
            (refused, false, "Quote", Some(crate::outbox::State::Refused)),
            (waiting, true, "Plans", None),
        ]
    );
    assert_eq!(list[2].to, ["sara@example.org"]);

    // Refused while any of it is left, and nothing changes.
    assert!(matches!(
        store.start_removing_account(a),
        Err(StoreError::Unsent {
            outbox: 2,
            drafts: 1
        })
    ));
    assert_eq!(store.accounts().unwrap().len(), 1);
    store.take_outgoing(queued).unwrap();
    store.take_outgoing(refused).unwrap();
    assert!(store.start_removing_account(a).is_err());
    store.drop_waiting_draft(waiting).unwrap();
    assert_eq!(store.unsent(a).unwrap(), (0, 0));
    store.start_removing_account(a).unwrap();
    store.maintain_all().unwrap();
    assert!(store.accounts().unwrap().is_empty());

    // A removal queued before (by an older version) with mail still
    // to go stops, and the account comes back as it was.
    let b = store
        .add_account(&imap_account("Home", "b@example.org", "#E0782F"))
        .unwrap();
    store
        .conn
        .execute(
            "UPDATE account SET email = email || ' (removed ' || id || ')' WHERE id = ?1",
            [b.0],
        )
        .unwrap();
    store
        .conn
        .execute("INSERT INTO account_removal (account) VALUES (?1)", [b.0])
        .unwrap();
    store
        .queue_outgoing(&Outgoing { account: b, ..out }, 200)
        .unwrap();
    store.maintain_all().unwrap();
    let back = store.accounts().unwrap();
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].email, "b@example.org");
    assert_eq!(store.unsent(b).unwrap(), (1, 0));
    // Told once, to ask to sign in to it again.
    assert_eq!(
        store.take_restored().unwrap(),
        [Restored {
            account: b,
            address_taken: false
        }]
    );
    assert!(store.take_restored().unwrap().is_empty());
}

#[test]
fn an_account_given_back_keeps_a_placeholder_when_its_address_was_added_again() {
    let mut store = Store::open_in_memory().unwrap();
    let old = store
        .add_account(&imap_account("Home", "b@example.org", "#E0782F"))
        .unwrap();
    store.start_removing_account(old).unwrap();
    // Added again before the removal went on (older versions queued
    // removals with unsent mail).
    let again = store
        .add_account(&imap_account("Home", "B@example.org", "#E0782F"))
        .unwrap();
    let draft = crate::smtp::Draft {
        from_email: "b@example.org".into(),
        to: vec!["sara@example.org".into()],
        subject: "Quote".into(),
        body: "Hi".into(),
        ..crate::smtp::Draft::default()
    };
    store
        .queue_outgoing(
            &crate::outbox::Outgoing {
                account: old,
                ready: crate::smtp::ready(&draft).unwrap(),
                draft,
                saved: None,
                send_at: None,
                undo: false,
                redirect: false,
            },
            100,
        )
        .unwrap();
    store.maintain_all().unwrap();
    let emails: Vec<(AccountId, String)> = store
        .accounts()
        .unwrap()
        .into_iter()
        .map(|a| (a.id, a.email))
        .collect();
    assert_eq!(
        emails,
        [
            (old, format!("b@example.org (removed {})", old.0)),
            (again, "B@example.org".into()),
        ]
    );
    assert_eq!(
        store.take_restored().unwrap(),
        [Restored {
            account: old,
            address_taken: true
        }]
    );
    assert!(!store.maintenance_pending().unwrap());
}

#[test]
fn a_failing_maintenance_step_holds_up_nothing_else() {
    let mut store = Store::open_in_memory().unwrap();
    store.maintain_all().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#3451D1"))
        .unwrap();
    store.upsert_messages(&[msg(a, 1, 1, false)]).unwrap();
    store.start_removing_account(a).unwrap();
    // Its messages can't be removed.
    store
        .conn
        .execute_batch(
            "CREATE TEMP TRIGGER stuck BEFORE DELETE ON message
                 BEGIN SELECT RAISE(ABORT, 'stuck'); END;",
        )
        .unwrap();
    store
        .conn
        .execute(
            "INSERT INTO maintenance (job, cursor) VALUES ('list_mailto', 0)",
            [],
        )
        .unwrap();
    // The job runs anyway, then nothing is left but the stuck removal.
    assert!(store.maintain().unwrap());
    let left: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM maintenance", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0);
    assert!(!store.maintain().unwrap());
    assert!(store.maintenance_pending().unwrap());
    // Once it can, it goes on.
    store.conn.execute_batch("DROP TRIGGER stuck").unwrap();
    store.maintain_all().unwrap();
    assert!(store.accounts().unwrap().is_empty());
}

#[test]
fn background_jobs_of_a_newer_version_wait_for_it() {
    let mut store = Store::open_in_memory().unwrap();
    store.maintain_all().unwrap();
    store
        .conn
        .execute(
            "INSERT INTO maintenance (job, cursor) VALUES ('from_the_future', 7)",
            [],
        )
        .unwrap();
    assert!(!store.maintenance_pending().unwrap());
    assert!(!store.maintain().unwrap());
    let cursor: i64 = store
        .conn
        .query_row(
            "SELECT cursor FROM maintenance WHERE job = 'from_the_future'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(cursor, 7);
}

#[test]
fn list_addresses_kept_before_are_found_in_the_background() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    store.upsert_messages(&[msg(a, 1, 1, false)]).unwrap();
    // As kept by a version before `list_mailto`.
    store
        .conn
        .execute(
            "UPDATE message SET unsubscribe = '<mailto:Leave%2D7@Lists.example?subject=x>'",
            [],
        )
        .unwrap();
    store
        .conn
        .execute(
            "INSERT OR REPLACE INTO maintenance (job, cursor) VALUES ('list_mailto', 0)",
            [],
        )
        .unwrap();
    assert!(!store.is_list("leave-7@lists.example").unwrap());
    store.maintain_all().unwrap();
    assert!(store.is_list("leave-7@lists.example").unwrap());
    assert!(!store.is_list("leave-7@lists.exampl").unwrap());
    assert_eq!(list_mailto("https://x.example/leave"), None);
    assert_eq!(
        list_mailto("mailto:a_b%25@x.example").as_deref(),
        Some("a_b%@x.example")
    );
}
