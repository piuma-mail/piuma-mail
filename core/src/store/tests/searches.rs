//! Searches, labels and what a server's search finds.

use super::{carry, imap_account, msg, search_store, space_rows_of, subjects, written};
use crate::model::{Flags, Folder, Section};
use crate::pending::Change;
use crate::search::Query;
use crate::store::searches::without_quote_marks;
use crate::store::{AccountFolder, Attachment, Person, Store};

#[test]
fn snippets_drop_quote_marks() {
    assert_eq!(
        without_quote_marks("Thank \u{2}you\u{3}! > > >> See you"),
        "Thank \u{2}you\u{3}! See you"
    );
}

#[test]
fn labels_are_found_kept_and_sent() {
    let (mut store, p, w) = search_store();
    let worksite = store.add_label("Worksite", "amber").unwrap();
    assert_eq!(worksite.keyword, "worksite");
    // The same name finds it; a new one takes the next free color.
    assert_eq!(store.add_label("worksite", "teal").unwrap(), worksite);
    let read = store.add_label("To read", "").unwrap();
    assert_eq!(
        (read.color.as_str(), read.keyword.as_str()),
        ("teal", "to_read")
    );
    // Another name with the same keyword gets one of its own.
    assert_eq!(store.add_label("To_read", "").unwrap().keyword, "to_read_2");
    store.update_label(read.id, "Later", "nope").unwrap();
    let later = store.labels().unwrap().remove(1);
    assert_eq!(
        (later.name.as_str(), later.color.as_str()),
        ("Later", "teal")
    );
    assert_eq!(later.keyword, "to_read");

    store
        .label_message(w, "INBOX", 1, &worksite.keyword, true)
        .unwrap();
    store
        .label_message(p, "INBOX", 3, &worksite.keyword, true)
        .unwrap();
    assert_eq!(
        subjects(&store, "label:WORKSITE"),
        ["Service quote", "Autumn catalog print quote"]
    );
    assert_eq!(
        subjects(&store, "label:Worksite quote account:work"),
        ["Autumn catalog print quote"]
    );
    assert!(subjects(&store, "label:\"Later\"").is_empty());
    assert_eq!(store.label_counts().unwrap()[0], (worksite.id, 2));
    let labelled: Vec<String> = store
        .labelled_messages("worksite")
        .unwrap()
        .into_iter()
        .map(|m| m.subject)
        .collect();
    assert_eq!(labelled, ["Service quote", "Autumn catalog print quote"]);
    assert_eq!(
        store.pending_changes(w).unwrap()[0].change,
        Change::Label {
            keyword: "worksite".into(),
            add: true
        }
    );

    // The server hasn't got it yet: what waits wins, other words stay.
    store
        .set_server_labels(
            w,
            "INBOX",
            &[(1, vec!["$Forwarded".into(), "Invoices".into()])],
        )
        .unwrap();
    assert_eq!(
        store.message_labels(w, "INBOX", 1).unwrap(),
        ["invoices", "worksite"]
    );
    let sent: Vec<i64> = store
        .pending_changes(w)
        .unwrap()
        .iter()
        .map(|c| c.id)
        .collect();
    store.drop_changes(&sent).unwrap();
    store.set_server_labels(w, "INBOX", &[(1, vec![])]).unwrap();
    assert!(store.message_labels(w, "INBOX", 1).unwrap().is_empty());

    // A server that keeps no keywords: labels stay here.
    store.set_labels_local(p).unwrap();
    assert!(store.pending_changes(p).unwrap().is_empty());
    store.set_server_labels(p, "INBOX", &[(3, vec![])]).unwrap();
    assert_eq!(store.message_labels(p, "INBOX", 3).unwrap(), ["worksite"]);
    store
        .label_message(p, "INBOX", 4, &worksite.keyword, true)
        .unwrap();
    assert!(store.pending_changes(p).unwrap().is_empty());

    // Deleted: off every message, and the servers are told.
    store
        .label_message(w, "INBOX", 2, &worksite.keyword, true)
        .unwrap();
    store.remove_label(worksite.id).unwrap();
    assert!(subjects(&store, "label:worksite").is_empty());
    assert_eq!(
        store.pending_changes(w).unwrap()[0].change,
        Change::Label {
            keyword: "worksite".into(),
            add: false
        }
    );

    // The list travels in the sync space; which server keeps no
    // keywords doesn't.
    let tables = space_rows_of(&store);
    assert_eq!(tables["label"].len(), 2);
    assert!(!tables
        .get("setting")
        .into_iter()
        .flatten()
        .any(|(_, r)| r.v["key"].as_str().unwrap().starts_with("labels.local.")));
    let mut other = Store::open_in_memory().unwrap();
    other.add_label("Mine", "coral").unwrap();
    carry(&mut store, &mut other);
    let mut names: Vec<String> = other
        .labels()
        .unwrap()
        .into_iter()
        .map(|l| l.name)
        .collect();
    names.sort();
    // Merged: the other device's own label stays.
    assert_eq!(names, ["Later", "Mine", "To_read"]);
}

#[test]
fn search_finds_words_anywhere_newest_first() {
    let (store, _, _) = search_store();
    assert_eq!(
        subjects(&store, "quot"),
        [
            "Dinner on Friday?",
            "Re: Print quote",
            "Service quote",
            "Autumn catalog print quote"
        ]
    );
    assert_eq!(
        subjects(&store, "print QUOTE"),
        ["Re: Print quote", "Autumn catalog print quote"]
    );
    assert_eq!(subjects(&store, "osteria"), ["Dinner on Friday?"]);
    assert_eq!(
        subjects(&store, "tipografialume"),
        ["Re: Print quote", "Autumn catalog print quote"]
    );
    // Accents don't matter, either way.
    assert_eq!(subjects(&store, "perche citta"), ["Perché così"]);
    assert_eq!(subjects(&store, "così"), ["Perché così"]);
    assert!(subjects(&store, "nothing-like-this").is_empty());
    assert!(subjects(&store, "").is_empty());

    let found = store.search(&Query::parse("quote"), 2).unwrap();
    assert_eq!(found.total, 4);
    assert_eq!(found.hits.len(), 2);
    assert_eq!(
        found.hits[0].snippet,
        "I booked Osteria del Ponte, bring the \u{2}quotes\u{3}."
    );
    assert_eq!(found.hits[1].snippet, "");
}

#[test]
fn kinds_of_mail_and_who_writes_most() {
    let (store, p, w) = search_store();
    store
        .set_listed_files(
            w,
            "INBOX",
            &[(
                2,
                vec![Attachment {
                    part: 2,
                    name: "quote.pdf".into(),
                    mime: "application/pdf".into(),
                    size: 10,
                    ..Attachment::default()
                }],
            )],
        )
        .unwrap();
    assert_eq!(subjects(&store, "has:attachment"), ["Re: Print quote"]);
    // The files of what a search finds, and which hits have some.
    let found = store.search(&Query::parse("print"), 10).unwrap();
    assert!(found.hits.iter().any(|h| h.files));
    assert!(found.hits.iter().all(|h| h.files == (h.message.uid == 2)));
    let files = store.search_files(&Query::parse("quote"), 10).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].0.subject, "Re: Print quote");
    assert_eq!(files[0].1.name, "quote.pdf");
    assert!(store
        .search_files(&Query::parse("dinner"), 10)
        .unwrap()
        .is_empty());
    assert_eq!(
        subjects(&store, "has:attachment dinner"),
        Vec::<String>::new()
    );
    // avvisi@ (notices) is a machine.
    assert_eq!(
        subjects(&store, "from:people"),
        [
            "Dinner on Friday?",
            "Re: Print quote",
            "Service quote",
            "Autumn catalog print quote"
        ]
    );
    assert!(subjects(&store, "in:vault").is_empty());
    assert!(subjects(&store, "in:newsletter").is_empty());

    let frequent = store.frequent_people(0, 5).unwrap();
    let names: Vec<_> = frequent.iter().map(|(f, _)| f.name.as_str()).collect();
    assert_eq!(names, ["Sara Conti", "Giulia Romano", "Davide Russo"]);
    assert_eq!(frequent[0].1, w);
    assert_eq!(frequent[1].1, p);
    assert!(store.frequent_people(450, 5).unwrap().is_empty());

    // Recent searches: newest first, no repeats, five at most.
    for q in ["quote", "from:sara  invoice", "a", "b", "c", "quote"] {
        store.note_search(q, false).unwrap();
    }
    assert_eq!(
        store.recent_searches().unwrap(),
        ["quote", "c", "b", "a", "from:sara invoice"]
    );
    store.note_search("b", true).unwrap();
    assert_eq!(store.recent_searches().unwrap().len(), 4);
    store.clear_searches().unwrap();
    assert!(store.recent_searches().unwrap().is_empty());
}

#[test]
fn search_operators_narrow() {
    let (mut store, p, _) = search_store();
    assert_eq!(
        subjects(&store, "quote from:sara"),
        ["Re: Print quote", "Autumn catalog print quote"]
    );
    assert_eq!(subjects(&store, "from:davide@officina"), ["Service quote"]);
    assert_eq!(
        subjects(&store, "quote account:personal"),
        ["Dinner on Friday?", "Service quote"]
    );
    assert_eq!(
        subjects(&store, "account:w@example.org quote"),
        ["Re: Print quote", "Autumn catalog print quote"]
    );
    assert_eq!(
        subjects(&store, "is:unread quote"),
        ["Service quote", "Autumn catalog print quote"]
    );
    assert_eq!(
        subjects(&store, "is:unread"),
        ["Perché così", "Service quote", "Autumn catalog print quote"]
    );
    assert_eq!(
        subjects(&store, "quote after:1970-01-01 before:1970-01-02"),
        [
            "Dinner on Friday?",
            "Re: Print quote",
            "Service quote",
            "Autumn catalog print quote"
        ]
    );
    assert!(subjects(&store, "quote after:1970-01-02").is_empty());

    // Hidden while an action can be undone, then back.
    store.set_hidden(p, "INBOX", 3, true).unwrap();
    assert_eq!(subjects(&store, "service"), Vec::<String>::new());
    store.set_hidden(p, "INBOX", 3, false).unwrap();
    // Changes and removals reach the index.
    let mut changed = written(p, 3, 200, ("Davide Russo", "davide@officina.it"), "Tyres");
    changed.preview = "Winter set".into();
    store.upsert_messages(&[changed]).unwrap();
    assert!(subjects(&store, "service").is_empty());
    assert_eq!(subjects(&store, "winter"), ["Tyres"]);
    store.remove_messages(p, "INBOX", &[3]).unwrap();
    assert!(subjects(&store, "tyres").is_empty());
    assert_eq!(store.indexed(&Query::default()).unwrap(), 4);
    assert_eq!(store.indexed(&Query::parse("account:work")).unwrap(), 3);
}

#[test]
fn search_finds_by_every_operator() {
    let (mut store, p, w) = search_store();
    // Recipients: To names, every address.
    store
        .set_recipients(
            w,
            "INBOX",
            &[(1, "lume@tipografia.it w@example.org".into())],
        )
        .unwrap();
    assert_eq!(subjects(&store, "to:lume"), ["Autumn catalog print quote"]);
    assert_eq!(
        subjects(&store, "cc:LUME@tipo"),
        ["Autumn catalog print quote"]
    );
    assert_eq!(subjects(&store, "to:matteo").len(), 5);
    assert!(subjects(&store, "cc:matteo").is_empty());
    assert!(subjects(&store, "to:100%_").is_empty());
    // Bcc is the server's to answer.
    assert!(subjects(&store, "bcc:lume").is_empty());
    // Subject only, and words left out.
    assert_eq!(
        subjects(&store, "subject:quote"),
        [
            "Re: Print quote",
            "Service quote",
            "Autumn catalog print quote"
        ]
    );
    assert_eq!(
        subjects(&store, "quote -subject:print"),
        ["Dinner on Friday?", "Service quote"]
    );
    assert_eq!(subjects(&store, "-quote"), ["Perché così"]);
    // OR, also across kinds of terms.
    assert_eq!(
        subjects(&store, "from:sara OR from:davide"),
        [
            "Re: Print quote",
            "Service quote",
            "Autumn catalog print quote"
        ]
    );
    assert_eq!(
        subjects(&store, "subject:dinner OR is:unread -print"),
        ["Perché così", "Dinner on Friday?", "Service quote"]
    );
    // Read, unread, starred.
    assert_eq!(
        subjects(&store, "is:read"),
        ["Dinner on Friday?", "Re: Print quote"]
    );
    assert_eq!(subjects(&store, "-is:unread"), subjects(&store, "is:read"));
    store
        .update_flags(
            w,
            "INBOX",
            &[(
                2,
                Flags {
                    seen: true,
                    flagged: true,
                    answered: false,
                },
            )],
        )
        .unwrap();
    assert_eq!(subjects(&store, "is:starred"), ["Re: Print quote"]);
    assert_eq!(subjects(&store, "is:flagged"), ["Re: Print quote"]);
    assert_eq!(
        subjects(&store, "from:sara -is:starred"),
        ["Autumn catalog print quote"]
    );
    // Files: by name, and sizes.
    store
        .set_listed_files(
            w,
            "INBOX",
            &[(
                1,
                vec![Attachment {
                    part: 2,
                    name: "Quote-2026.PDF".into(),
                    mime: "application/pdf".into(),
                    size: 3 << 20,
                    section: Some("2".into()),
                    encoding: Some("base64".into()),
                }],
            )],
        )
        .unwrap();
    assert_eq!(
        subjects(&store, "filename:pdf"),
        ["Autumn catalog print quote"]
    );
    assert_eq!(
        subjects(&store, "filename:quote-2026"),
        ["Autumn catalog print quote"]
    );
    assert!(subjects(&store, "filename:%").is_empty());
    assert_eq!(
        subjects(&store, "larger:2M"),
        ["Autumn catalog print quote"]
    );
    assert!(subjects(&store, "larger:4M").is_empty());
    assert_eq!(subjects(&store, "smaller:1M").len(), 4);
    assert_eq!(subjects(&store, "has:attachment -filename:doc").len(), 1);
    // Labels, known or not.
    let read = store.add_label("To read", "amber").unwrap();
    store
        .label_message(w, "INBOX", 2, &read.keyword, true)
        .unwrap();
    assert_eq!(subjects(&store, r#"label:"to read""#), ["Re: Print quote"]);
    assert_eq!(
        subjects(&store, r#"from:sara -label:"To read""#),
        ["Autumn catalog print quote"]
    );
    assert!(subjects(&store, "label:nope").is_empty());
    assert_eq!(subjects(&store, "from:sara -label:nope").len(), 2);
    // Folders: jobs, names, paths, server names.
    let mut acme = written(w, 7, 50, ("Ada", "ada@acme.com"), "Acme brief");
    acme.mailbox = "INBOX.Clients.Acme".into();
    let mut sent = written(p, 8, 60, ("Me", "p@example.org"), "Sent brief");
    sent.mailbox = "Sent".into();
    store.set_folder_role(p, Folder::Sent, "Sent").unwrap();
    store.upsert_messages(&[acme, sent]).unwrap();
    store
        .set_account_folders(
            w,
            &[
                AccountFolder {
                    mailbox: "INBOX.Clients".into(),
                    name: "Clients".into(),
                    depth: 0,
                    selectable: false,
                    unread: 0,
                    total: 0,
                    subscribed: true,
                    delimiter: ".".into(),
                },
                AccountFolder {
                    mailbox: "INBOX.Clients.Acme".into(),
                    name: "Acme".into(),
                    depth: 1,
                    selectable: true,
                    unread: 0,
                    total: 0,
                    subscribed: true,
                    delimiter: ".".into(),
                },
            ],
        )
        .unwrap();
    for typed in [
        "in:acme",
        "in:Clients/Acme",
        "in:CLIENTS/ACME/",
        "in:INBOX/Clients/Acme",
        "in:inbox.clients.acme",
        "brief -in:inbox -in:sent",
    ] {
        assert_eq!(subjects(&store, typed), ["Acme brief"], "{typed}");
    }
    assert!(subjects(&store, "in:clients").is_empty());
    assert!(subjects(&store, "in:nowhere").is_empty());
    assert_eq!(subjects(&store, "in:sent"), ["Sent brief"]);
    assert_eq!(subjects(&store, "brief in:sent OR in:acme").len(), 2);
    assert_eq!(subjects(&store, "in:inbox").len(), 5);
    assert_eq!(
        store.folders_named("Acme").unwrap(),
        [(w, "INBOX.Clients.Acme".to_owned())]
    );
    // Unicode words and senders.
    assert_eq!(subjects(&store, "perche"), ["Perché così"]);
    assert_eq!(subjects(&store, "from:città"), ["Perché così"]);
}

#[test]
fn saved_searches_and_server_finds() {
    let (store, p, w) = search_store();
    let a = store.save_search("Quotes", "  quote   from:sara ").unwrap();
    let b = store.save_search("Unread", "is:unread").unwrap();
    // The same name, in any case, keeps one search with the new query.
    assert_eq!(store.save_search("quotes", "quote").unwrap(), a);
    let saved = store.saved_searches().unwrap();
    assert_eq!(
        saved
            .iter()
            .map(|s| (s.id, s.name.as_str(), s.query.as_str()))
            .collect::<Vec<_>>(),
        [(a, "Quotes", "quote"), (b, "Unread", "is:unread")]
    );
    assert_eq!(saved[0].uuid.len(), 32);
    assert_ne!(saved[0].uuid, saved[1].uuid);
    assert!(!store.rename_saved_search(b, "QUOTES").unwrap());
    assert!(store.rename_saved_search(b, " New mail ").unwrap());
    assert_eq!(store.saved_searches().unwrap()[1].name, "New mail");
    store.delete_saved_search(a).unwrap();
    assert_eq!(store.saved_searches().unwrap().len(), 1);

    // Server finds: shown newest first, gone ones left out, forgotten
    // when their folder is renumbered.
    let hits = store
        .search_hits_at(&[
            (w, "INBOX".into(), 1),
            (p, "INBOX".into(), 4),
            (p, "INBOX".into(), 99),
            (w, "INBOX".into(), 1),
        ])
        .unwrap();
    assert_eq!(
        hits.iter()
            .map(|h| h.message.subject.as_str())
            .collect::<Vec<_>>(),
        ["Dinner on Friday?", "Autumn catalog print quote"]
    );
    store.note_server_found(w, "INBOX", &[1], 7).unwrap();
    assert_eq!(store.forget_renumbered_found(w, "INBOX", 7).unwrap(), 0);
    assert_eq!(store.forget_renumbered_found(w, "INBOX", 8).unwrap(), 1);
    assert!(subjects(&store, "autumn").is_empty());
    let left: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM server_found", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0);
}

/// What search keeps on this device (saved searches, mail found on
/// the server) never travels in the sync space.
#[test]
fn search_rows_stay_off_the_space() {
    let (store, _, w) = search_store();
    let before = store.space_rows(&[], false).unwrap().0;
    store.save_search("Quotes", "quote").unwrap();
    store.note_server_found(w, "INBOX", &[1], 7).unwrap();
    let after = store.space_rows(&[], false).unwrap().0;
    assert_eq!(
        serde_json::to_string(&before).unwrap(),
        serde_json::to_string(&after).unwrap()
    );
    assert!(!after.contains_key("saved_search"));
    assert!(!after.contains_key("server_found"));
}

/// What a server search brings from outside the sync stays out of
/// the folder's list and counts, but is found and opens; the sync
/// coming down to it makes it ordinary mail. It never counts as the
/// newest synced message (review of #88, findings 2 and 6).
#[test]
fn mail_found_on_the_server_stays_out_of_lists_until_synced() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    let mut old = msg(a, 2, 100, false);
    old.subject = "Old invoice".into();
    let mut newer = msg(a, 8, 900, false);
    newer.subject = "Older than the sync, newer number".into();
    store
        .upsert_messages(&[msg(a, 5, 500, true), msg(a, 6, 600, true), old, newer])
        .unwrap();
    store.note_server_found(a, "INBOX", &[2, 8], 7).unwrap();
    // The sync's newest and oldest leave the found ones out.
    assert_eq!(store.newest_synced(a, "INBOX").unwrap(), Some((6, 600)));
    assert_eq!(store.lowest_synced(a, "INBOX").unwrap(), Some(5));
    assert_eq!(store.server_found_uids(a, "INBOX").unwrap(), [2, 8].into());
    let listed = |store: &Store| -> Vec<u32> {
        store
            .unified(Folder::Inbox, None, 50)
            .unwrap()
            .iter()
            .map(|m| m.uid)
            .collect()
    };
    assert_eq!(listed(&store), [6, 5]);
    assert_eq!(
        store
            .unread_count(Folder::Inbox, None, Section::All)
            .unwrap(),
        0
    );
    // Found, and its conversation opens.
    assert_eq!(subjects(&store, "invoice"), ["Old invoice"]);
    assert_eq!(
        store
            .search_hits_at(&[(a, "INBOX".into(), 2)])
            .unwrap()
            .len(),
        1
    );
    // An undo on it puts it back out of the list, not in it.
    store.set_hidden(a, "INBOX", 2, true).unwrap();
    assert!(subjects(&store, "invoice").is_empty());
    store.set_hidden(a, "INBOX", 2, false).unwrap();
    assert_eq!(listed(&store), [6, 5]);
    // The sync came down to 5: 8 is inside what it covers now.
    assert_eq!(store.adopt_server_found(a, "INBOX", 5).unwrap(), 1);
    assert_eq!(listed(&store), [8, 6, 5]);
    // The whole folder synced: the rest too.
    assert_eq!(store.adopt_server_found(a, "INBOX", 0).unwrap(), 1);
    assert_eq!(listed(&store), [8, 6, 5, 2]);
    assert!(store.server_found_uids(a, "INBOX").unwrap().is_empty());
}

/// Gmail keeps one message in the inbox and All Mail: a server search
/// that finds both shows it once, from the inbox.
#[test]
fn one_message_in_two_folders_is_one_server_hit() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Gmail", "a@gmail.com", "#E0782F"))
        .unwrap();
    let mut inbox = msg(a, 3, 100, false);
    inbox.reply.message_id = "<same@example.org>".into();
    let mut all = inbox.clone();
    all.mailbox = "[Gmail]/All Mail".into();
    all.uid = 40;
    store.upsert_messages(&[inbox, all]).unwrap();
    let hits = store
        .search_hits_at(&[(a, "INBOX".into(), 3), (a, "[Gmail]/All Mail".into(), 40)])
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].message.mailbox, "INBOX");
}

#[test]
fn search_people_by_name_or_address() {
    let (store, _, _) = search_store();
    let people = store.search_people(&Query::parse("sa"), 5).unwrap();
    assert_eq!(
        people,
        [Person {
            name: "Sara Conti".into(),
            email: "sara@tipografialume.it".into(),
            messages: 2
        }]
    );
    assert_eq!(store.search_people(&Query::parse("quote"), 5).unwrap(), []);
    assert_eq!(
        store.search_people(&Query::parse("from:sara"), 5).unwrap(),
        []
    );
}

#[test]
fn search_index_rebuilds() {
    let (store, _, _) = search_store();
    store.rebuild_search_index().unwrap();
    assert_eq!(subjects(&store, "osteria"), ["Dinner on Friday?"]);
}

#[test]
fn search_of_a_big_inbox_is_fast() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    let msgs: Vec<_> = (1..=50_000)
        .map(|u| msg(a, u, (u % 9_000) as i64, false))
        .collect();
    let start = std::time::Instant::now();
    store.upsert_messages(&msgs).unwrap();
    eprintln!("indexed 50,000 in {:?}", start.elapsed());
    let start = std::time::Instant::now();
    let found = store.search(&Query::parse("message 4999"), 50).unwrap();
    assert_eq!(found.total, 11);
    let found = store.search(&Query::parse("updated"), 50).unwrap();
    assert_eq!(found.total, 50_000);
    eprintln!("searched in {:?}", start.elapsed());
}

/// Local search on 50,000 messages with bodies, timed (median of 9).
/// `cargo test --release -p piuma-core -- --ignored --nocapture
/// search_timings`.
#[test]
#[ignore]
fn search_timings() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    let words = [
        "quote", "dinner", "invoice", "meeting", "catalog", "print", "trip", "lunch",
    ];
    let msgs: Vec<_> = (1..=50_000u32)
        .map(|u| {
            let mut m = msg(a, u, i64::from(u) * 60, false);
            let w = words[u as usize % words.len()];
            m.subject = format!("About the {w} {u}");
            m.preview = format!("Here is the {w} we talked about, quickly");
            m
        })
        .collect();
    store.upsert_messages(&msgs).unwrap();
    for m in &msgs {
        let w = words[m.uid as usize % words.len()];
        let body = format!(
            "Hello, as promised here is the {w}. {} Let me know what you think \
             about the quote and the timing. Best, Julia",
            "Some longer text to make the body look like real mail. ".repeat(12)
        );
        store.set_body(a, "INBOX", m.uid, &body).unwrap();
    }
    for q in [
        "q",
        "quote",
        "quote OR dinner",
        "from:julia quote",
        "-quote is:unread",
    ] {
        let query = Query::parse(q);
        let mut times: Vec<std::time::Duration> = (0..9)
            .map(|_| {
                let start = std::time::Instant::now();
                let found = store.search(&query, 50).unwrap();
                assert!(found.hits.len() <= 50);
                start.elapsed()
            })
            .collect();
        times.sort();
        eprintln!("search {q:?}: {:?}", times[4]);
    }
}
