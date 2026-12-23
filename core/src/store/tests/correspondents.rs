//! Address books, and the people suggested.

use super::{imap_account, msg, plan, search_store};
use crate::model::{Folder, ListInfo, MessageSummary};
use crate::store::correspondents::{
    correspondent_is_person, CORRESPONDENTS_TYPED, CORRESPONDENT_LAST_FROM, CORRESPONDENT_NAME,
    CORRESPONDENT_TIMES,
};
use crate::store::schema::{CORRESPONDENTS, MIGRATIONS};
use crate::store::{Store, WaitingDraft};

#[test]
fn recipients_are_suggested_as_they_are_typed() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    store.add_alias(a, "fatture@studio.it").unwrap();
    store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
    let from = |uid, at, name: &str, email: &str| {
        let mut m = msg(a, uid, at, true);
        m.from_name = name.into();
        m.from_email = email.into();
        m
    };
    let sent = |uid, at, recipients: &str| {
        let mut m = msg(a, uid, at, true);
        m.mailbox = "Sent".into();
        m.from_email = "matteo@studio.it".into();
        m.reply.recipients = recipients.into();
        m
    };
    store
        .upsert_messages(&[
            from(1, 100, "Giulia Romano", "giulia@example.org"),
            from(2, 500, "Gianni Neri", "gianni@example.org"),
            from(3, 110, "Giorgio Bassi", "g.bassi@example.org"),
            from(4, 120, "Notifiche", "noreply@example.org"),
            from(5, 130, "Fatture", "fatture@studio.it"),
            sent(6, 200, "g.bassi@example.org gino@example.net"),
            sent(
                7,
                300,
                "giulia@example.org fatture@studio.it noreply@x.example",
            ),
        ])
        .unwrap();
    let found = |typed| -> Vec<(String, bool)> {
        store
            .suggest_recipients(typed, 6)
            .unwrap()
            .into_iter()
            .map(|p| (p.email, p.written_to))
            .collect()
    };
    let e = |s: &str, w| (s.to_owned(), w);
    // Written to first, the newest first; then who wrote. Machines and
    // own addresses never.
    assert_eq!(
        found("Gi"),
        [
            e("giulia@example.org", true),
            e("g.bassi@example.org", true),
            e("gino@example.net", true),
            e("gianni@example.org", false),
        ]
    );
    // Any word of the name.
    assert_eq!(found("rom"), [e("giulia@example.org", true)]);
    assert_eq!(found("bassi"), [e("g.bassi@example.org", true)]);
    assert!(found("no").is_empty());
    assert!(found("fat").is_empty());
    assert!(found(" ").is_empty());
    assert_eq!(
        store.suggest_recipients("giu", 6).unwrap()[0].name,
        "Giulia Romano"
    );
}

#[test]
fn suggested_people_follow_the_mail() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
    let from = |uid, at, name: &str, email: &str| {
        let mut m = msg(a, uid, at, true);
        m.from_name = name.into();
        m.from_email = email.into();
        m
    };
    let mut sent = msg(a, 2, 200, true);
    sent.mailbox = "Sent".into();
    sent.from_email = "matteo@studio.it".into();
    sent.reply.recipients = "Gino@Example.net".into();
    store
        .upsert_messages(&[from(1, 100, "Giulia Romano", "Giulia@example.org"), sent])
        .unwrap();
    let found = |store: &Store, typed| -> Vec<(String, String, bool)> {
        store
            .suggest_recipients(typed, 6)
            .unwrap()
            .into_iter()
            .map(|p| (p.email, p.name, p.written_to))
            .collect()
    };
    let e = |s: &str, n: &str, w| (s.to_owned(), n.to_owned(), w);
    let both = [
        e("gino@example.net", "", true),
        e("giulia@example.org", "Giulia Romano", false),
    ];
    assert_eq!(found(&store, "gi"), both);
    // Hidden while an action can be undone, then back.
    store.set_hidden(a, "INBOX", 1, true).unwrap();
    assert_eq!(found(&store, "gi"), [e("gino@example.net", "", true)]);
    store.set_hidden(a, "INBOX", 1, false).unwrap();
    assert_eq!(found(&store, "gi"), both);
    // A newer message with another name: found by it, until it goes.
    store
        .upsert_messages(&[from(3, 300, "Giulia Bianchi", "giulia@example.org")])
        .unwrap();
    assert_eq!(
        found(&store, "bian"),
        [e("giulia@example.org", "Giulia Bianchi", false)]
    );
    store.remove_messages(a, "INBOX", &[3]).unwrap();
    assert!(found(&store, "bian").is_empty());
    assert_eq!(found(&store, "rom")[0].1, "Giulia Romano");
    // The Sent message gone: no longer written to.
    store.remove_messages(a, "Sent", &[2]).unwrap();
    assert_eq!(
        found(&store, "gi"),
        [e("giulia@example.org", "Giulia Romano", false)]
    );
    let count = |store: &Store, table: &str| -> i64 {
        store
            .conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(count(&store, "correspondent"), 1);
    // Moved to People by hand, then to Notifications: only a person
    // who wrote is suggested.
    store
        .set_sender_side("giulia@example.org", Some(false))
        .unwrap();
    assert!(found(&store, "gi").is_empty());
    store.set_sender_side("giulia@example.org", None).unwrap();
    // An account being removed: none of its people, at once, and
    // nothing left of them once it is gone.
    store.start_removing_account(a).unwrap();
    assert!(found(&store, "gi").is_empty());
    store.maintain_all().unwrap();
    for table in ["correspondent", "correspondent_key", "correspondent_change"] {
        assert_eq!(count(&store, table), 0, "{table}");
    }
}

#[test]
fn suggestions_read_the_people_not_the_mailbox() {
    use rusqlite::StatementStatus;
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
    // 2,000 people who wrote 20,000 messages; every other one of the
    // first thousand was written to.
    const MESSAGES: u32 = 20_000;
    const PERSONS: u32 = 2_000;
    let mut mail: Vec<MessageSummary> = (1..=MESSAGES)
        .map(|uid| {
            let person = uid % PERSONS;
            let mut m = msg(a, uid, i64::from(uid), true);
            m.from_name = format!("Person {person}");
            m.from_email = format!("person{person}@example.org");
            m
        })
        .collect();
    mail.extend((0..1_000).step_by(2).map(|person| {
        let mut m = msg(a, person + 1, i64::from(MESSAGES + person), true);
        m.mailbox = "Sent".into();
        m.from_email = "matteo@studio.it".into();
        m.reply.recipients = format!("person{person}@example.org");
        m
    }));
    for chunk in mail.chunks(2_000) {
        store.upsert_messages(chunk).unwrap();
    }
    let found = |typed, limit| -> Vec<(String, bool)> {
        store
            .suggest_recipients(typed, limit)
            .unwrap()
            .into_iter()
            .map(|p| (p.email, p.written_to))
            .collect()
    };
    let e = |n: u32, w| (format!("person{n}@example.org"), w);
    // Those written to, the newest first.
    assert_eq!(
        found("person12", 6),
        [
            e(128, true),
            e(126, true),
            e(124, true),
            e(122, true),
            e(120, true),
            e(12, true)
        ]
    );
    // A walk of the mailbox takes a step a message at least: this one
    // read the people that match, on their keys.
    let is_person = correspondent_is_person();
    let steps = |sql: &str| {
        let stmt = store.conn.prepare_cached(sql).unwrap();
        (
            stmt.get_status(StatementStatus::FullscanStep),
            stmt.get_status(StatementStatus::VmStep),
        )
    };
    let (walked, read) = steps(CORRESPONDENTS_TYPED);
    assert_eq!(walked, 0);
    assert!(read < MESSAGES as i32 / 2, "{read} steps");
    // Then who only wrote, the newest first, once checked to be a
    // person on their own mail.
    assert_eq!(
        found("person 15", 8),
        [
            e(158, true),
            e(156, true),
            e(154, true),
            e(152, true),
            e(150, true),
            e(1599, false),
            e(1598, false),
            e(1597, false)
        ]
    );
    for sql in [
        CORRESPONDENTS_TYPED,
        is_person.as_str(),
        CORRESPONDENT_NAME,
        CORRESPONDENT_TIMES,
        CORRESPONDENT_LAST_FROM,
    ] {
        assert_eq!(steps(sql).0, 0, "{sql}");
    }
    let (_, read) = steps(&is_person);
    assert!(read > 0 && read < MESSAGES as i32 / 2, "{read} steps");
    // And the plans say so.
    let typed: &dyn rusqlite::ToSql = &"person12";
    let n: &dyn rusqlite::ToSql = &64;
    let email: &dyn rusqlite::ToSql = &"person12@example.org";
    let account: &dyn rusqlite::ToSql = &a.0;
    for (sql, args, index) in [
        (CORRESPONDENTS_TYPED, vec![typed, typed], "SEARCH k USING"),
        (is_person.as_str(), vec![email], "INDEX message_by_sender"),
        (
            CORRESPONDENT_NAME,
            vec![email],
            "SEARCH correspondent USING",
        ),
        (
            CORRESPONDENT_TIMES,
            vec![email],
            "SEARCH correspondent USING",
        ),
        (
            CORRESPONDENT_LAST_FROM,
            vec![email, account, n],
            "INDEX message_by_sender",
        ),
    ] {
        let steps = plan(&store, sql, &args);
        let walks = steps.lines().any(|l| {
            l.starts_with("SCAN")
                && !l.contains("INDEX")
                && !l.contains("CONSTANT ROW")
                // The few accounts, and those being removed.
                && !l.contains("account")
                // The addresses whose keys matched, read on the keys.
                && l != "SCAN m"
        });
        assert!(!walks, "{sql}: {steps}");
        assert!(steps.contains(index), "{sql}: {steps}");
    }
}

#[test]
fn correspondents_are_filled_from_mail_kept_before() {
    let mut store = Store::open_in_memory().unwrap();
    assert!(MIGRATIONS[CORRESPONDENTS - 1].contains("CREATE TABLE IF NOT EXISTS correspondent ("));
    let a = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
    let mut from = msg(a, 1, 100, true);
    from.from_name = "Giulia Romano".into();
    from.from_email = "giulia@example.org".into();
    let mut sent = msg(a, 2, 200, true);
    sent.mailbox = "Sent".into();
    sent.from_email = "matteo@studio.it".into();
    sent.reply.recipients = "gino@example.net".into();
    store.upsert_messages(&[from, sent]).unwrap();
    // As a database from before `correspondent`: the mail kept is read
    // in the background, a step at a time.
    store
        .conn
        .execute_batch(
            "DROP TRIGGER correspondent_came; DROP TRIGGER correspondent_went;
                 DROP TRIGGER correspondent_changed; DROP TABLE correspondent_key;
                 DROP TABLE correspondent; DROP TABLE correspondent_change;",
        )
        .unwrap();
    store
        .conn
        .pragma_update(None, "user_version", (CORRESPONDENTS - 1) as i64)
        .unwrap();
    store.migrate().unwrap();
    assert!(store.maintenance_pending().unwrap());
    store.maintain_all().unwrap();
    assert!(!store.maintenance_pending().unwrap());
    let found: Vec<(String, String, bool)> = store
        .suggest_recipients("gi", 6)
        .unwrap()
        .into_iter()
        .map(|p| (p.email, p.name, p.written_to))
        .collect();
    assert_eq!(
        found,
        [
            ("gino@example.net".into(), String::new(), true),
            ("giulia@example.org".into(), "Giulia Romano".into(), false),
        ]
    );
}

#[test]
fn suggested_people_are_one_across_the_accounts() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    let b = store
        .add_account(&imap_account("Home", "matteo@casa.it", "#E0782F"))
        .unwrap();
    store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
    store.set_folder_role(b, Folder::Sent, "Sent").unwrap();
    // Written to from Work, with no name; she wrote to Home, with it.
    // Five people named alike wrote to Home since.
    let mut sent = msg(a, 1, 200, true);
    sent.mailbox = "Sent".into();
    sent.from_email = "matteo@studio.it".into();
    sent.reply.recipients = "giulia@example.org".into();
    let from = |uid, at, name: &str, email: &str| {
        let mut m = msg(b, uid, at, true);
        m.from_name = name.into();
        m.from_email = email.into();
        m
    };
    let mut mail = vec![from(1, 100, "Giulia Romano", "Giulia@example.org")];
    mail.extend((0..5).map(|n| {
        from(
            10 + n,
            300 + i64::from(n),
            &format!("Romeo {n}"),
            &format!("romeo{n}@example.org"),
        )
    }));
    store.upsert_messages(&[sent]).unwrap();
    store.upsert_messages(&mail).unwrap();
    let found = |store: &Store, typed, limit| -> Vec<(String, String, bool)> {
        store
            .suggest_recipients(typed, limit)
            .unwrap()
            .into_iter()
            .map(|p| (p.email, p.name, p.written_to))
            .collect()
    };
    let giulia = (
        "giulia@example.org".to_owned(),
        "Giulia Romano".to_owned(),
        true,
    );
    // By her name (known in Home) she is written to (from Work), and
    // first of only three.
    let by_name = found(&store, "rom", 3);
    assert_eq!(by_name.len(), 3);
    assert_eq!(by_name[0], giulia);
    assert_eq!(by_name[1].0, "romeo4@example.org");
    // By her address, with the name Home knows.
    assert_eq!(found(&store, "giulia", 1), std::slice::from_ref(&giulia));
    // Her Home mail moved to Notifications by hand: written to from
    // Work, she is still suggested.
    store
        .set_sender_side("giulia@example.org", Some(false))
        .unwrap();
    assert_eq!(found(&store, "romano", 6), std::slice::from_ref(&giulia));
    store.set_sender_side("giulia@example.org", None).unwrap();
    // A contact found only by its organization, with no name on the
    // card: the name in mail, and written to.
    let book = store
        .add_address_book(
            Some(a),
            "carddav",
            "",
            "https://dav.example.com/c/",
            "Contacts",
            "",
        )
        .unwrap();
    store
        .write_contacts(
            book,
            &crate::contacts::ContactWrite::Cards(&[contact(
                "1.vcf",
                "",
                "Lumen Studio",
                &[("giulia@example.org", "", false)],
            )]),
            1,
        )
        .unwrap();
    assert_eq!(found(&store, "lumen", 6), [giulia]);
}

#[test]
fn suggested_people_come_back_with_an_account_whose_removal_stops() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    let mut m = msg(a, 1, 100, true);
    m.from_name = "Giulia Romano".into();
    m.from_email = "giulia@example.org".into();
    store.upsert_messages(&[m]).unwrap();
    assert_eq!(store.suggest_recipients("giulia", 6).unwrap().len(), 1);
    store.start_removing_account(a).unwrap();
    assert!(store.suggest_recipients("giulia", 6).unwrap().is_empty());
    // A draft that went on waiting meanwhile: the account comes back
    // at the next step, and so do the people its mail knows.
    store
        .keep_waiting_draft(
            &WaitingDraft {
                id: 0,
                account: a,
                raw: b"Subject: Hi\r\n\r\nHi".to_vec(),
                message_id: "<d1@studio.it>".into(),
                earlier: None,
                signature: None,
                version: 0,
            },
            None,
            100,
        )
        .unwrap();
    store.maintain_all().unwrap();
    let found = store.suggest_recipients("rom", 6).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(
        (found[0].email.as_str(), found[0].name.as_str()),
        ("giulia@example.org", "Giulia Romano")
    );
}

#[test]
fn suggested_people_follow_folders_lists_and_recipients() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    let mut out = msg(a, 1, 200, true);
    out.mailbox = "Archive/Out".into();
    out.from_email = "matteo@studio.it".into();
    out.reply.recipients = "gino@example.net".into();
    let mut news = msg(a, 2, 100, true);
    news.from_name = "Giada News".into();
    news.from_email = "giada@example.org".into();
    store.upsert_messages(&[out, news]).unwrap();
    let found = |store: &Store, typed| -> Vec<(String, bool)> {
        store
            .suggest_recipients(typed, 6)
            .unwrap()
            .into_iter()
            .map(|p| (p.email, p.written_to))
            .collect()
    };
    assert!(found(&store, "gino").is_empty());
    // Its folder found to be Sent: written to.
    store
        .set_folder_role(a, Folder::Sent, "Archive/Out")
        .unwrap();
    assert_eq!(found(&store, "gino"), [("gino@example.net".into(), true)]);
    // Read again with other recipients: those instead.
    store
        .set_recipients(a, "Archive/Out", &[(1, "nina@example.net".into())])
        .unwrap();
    assert!(found(&store, "gino").is_empty());
    assert_eq!(found(&store, "nina"), [("nina@example.net".into(), true)]);
    // Mail found to be a newsletter: its sender no longer wrote.
    assert_eq!(
        found(&store, "giada"),
        [("giada@example.org".into(), false)]
    );
    store
        .set_list_info(
            a,
            "INBOX",
            &[(
                2,
                ListInfo {
                    newsletter: true,
                    unsubscribe: "https://example.org/u".into(),
                    ..ListInfo::default()
                },
            )],
        )
        .unwrap();
    assert!(found(&store, "giada").is_empty());
    let count: i64 = store
        .conn
        .query_row(
            "SELECT COUNT(*) FROM correspondent WHERE email = 'giada@example.org'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn suggested_people_are_found_by_unicode_and_undated_mail() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
    // No date: counts as the oldest there is, not as never.
    let mut sent = msg(a, 1, 0, true);
    sent.mailbox = "Sent".into();
    sent.from_email = "matteo@studio.it".into();
    sent.reply.recipients = "Ünal@example.org".into();
    store.upsert_messages(&[sent]).unwrap();
    let found: Vec<(String, bool)> = store
        .suggest_recipients("ün", 6)
        .unwrap()
        .into_iter()
        .map(|p| (p.email, p.written_to))
        .collect();
    assert_eq!(found, [("Ünal@example.org".into(), true)]);
}

#[test]
fn a_reader_suggests_without_writing() {
    let dir = std::env::temp_dir().join(format!("piuma-suggest-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("piuma.db");
    let mut store = Store::open(&path).unwrap();
    let a = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    let mut m = msg(a, 1, 100, true);
    m.from_name = "Giulia Romano".into();
    m.from_email = "giulia@example.org".into();
    store.upsert_messages(&[m]).unwrap();
    store.set_hidden(a, "INBOX", 1, true).unwrap();
    assert!(store.suggest_recipients("giulia", 6).unwrap().is_empty());
    // Shown again: the change waits for the writer to bring the people
    // up to date; the reader, which can't, reads them as they were.
    store.set_hidden(a, "INBOX", 1, false).unwrap();
    let reader = Store::open_reader(&path).unwrap();
    assert!(reader.suggest_recipients("giulia", 6).unwrap().is_empty());
    assert_eq!(store.suggest_recipients("giulia", 6).unwrap().len(), 1);
    assert_eq!(reader.suggest_recipients("giulia", 6).unwrap().len(), 1);
    drop((store, reader));
    let _ = std::fs::remove_dir_all(&dir);
}

fn contact(
    href: &str,
    name: &str,
    org: &str,
    emails: &[(&str, &str, bool)],
) -> crate::contacts::RemoteCard {
    crate::contacts::RemoteCard {
        href: href.into(),
        etag: format!("\"{href}\""),
        card: crate::contacts::Card {
            uid: Some(href.into()),
            name: name.into(),
            org: org.into(),
            emails: emails
                .iter()
                .map(|(email, label, pref)| crate::contacts::CardEmail {
                    email: (*email).into(),
                    label: (*label).into(),
                    pref: *pref,
                })
                .collect(),
            photo: None,
            group: false,
        },
    }
}

#[test]
fn address_books_keep_their_cards_until_turned_off_or_the_account_goes() {
    use crate::contacts::{BookState, ContactWrite};
    let store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "alex@example.com", "#2F8F83"))
        .unwrap();
    let book = store
        .add_address_book(
            Some(a),
            "carddav",
            "https://dav.example.com/alex/",
            "https://dav.example.com/alex/c/",
            "Contacts",
            "",
        )
        .unwrap();
    // Added again: the same book.
    assert_eq!(
        store
            .add_address_book(
                Some(a),
                "carddav",
                "https://dav.example.com/alex/",
                "https://dav.example.com/alex/c/",
                "People",
                ""
            )
            .unwrap(),
        book
    );
    let mut photo = contact(
        "2.vcf",
        "Gianni Ferraro",
        "",
        &[("gianni@example.net", "", false)],
    );
    photo.card.photo = Some(vec![1, 2, 3]);
    let mut group = contact("g.vcf", "Family", "", &[("family@example.net", "", false)]);
    group.card.group = true;
    let cards = [
        contact(
            "1.vcf",
            "Giulia Romano",
            "",
            &[("Giulia@example.org", "home", true)],
        ),
        photo,
        group,
    ];
    store
        .write_contacts(book, &ContactWrite::Cards(&cards), 10)
        .unwrap();
    let etags = store.contact_etags(book).unwrap();
    assert_eq!(etags.len(), 3);
    assert_eq!(etags["1.vcf"], "\"1.vcf\"");
    // Addresses are kept lowercase; a group's are not kept at all.
    assert_eq!(
        store.contact_photo("GIANNI@example.net").unwrap(),
        Some(vec![1, 2, 3])
    );
    assert_eq!(store.contact_photo("giulia@example.org").unwrap(), None);
    assert!(store.suggest_recipients("family", 6).unwrap().is_empty());
    // Not done yet: no state, no time.
    let b = &store.address_books(Some(a)).unwrap()[0];
    assert_eq!((b.name.as_str(), b.cards, b.synced), ("People", 3, None));
    assert_eq!(b.state, BookState::default());
    store
        .write_contacts(book, &ContactWrite::Removed(&["2.vcf".into()]), 11)
        .unwrap();
    store
        .set_address_book_error(book, "can't sign in", 12)
        .unwrap();
    let state = BookState {
        sync_token: Some("t1".into()),
        ctag: None,
    };
    let b = &store.address_books(None).unwrap()[0];
    assert_eq!(
        (b.cards, b.error.as_deref(), b.error_at),
        (2, Some("can't sign in"), Some(12))
    );
    store
        .write_contacts(book, &ContactWrite::Done(&state), 13)
        .unwrap();
    let b = &store.address_books(None).unwrap()[0];
    assert_eq!((b.synced, b.error.as_deref()), (Some(13), None));
    assert_eq!(b.state, state);
    // A changed card replaces its addresses.
    let changed = [contact(
        "1.vcf",
        "Giulia R.",
        "",
        &[("giulia.r@example.org", "", false)],
    )];
    store
        .write_contacts(book, &ContactWrite::Cards(&changed), 14)
        .unwrap();
    let found = store.suggest_recipients("giu", 6).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(
        (found[0].email.as_str(), found[0].name.as_str()),
        ("giulia.r@example.org", "Giulia R.")
    );
    // Turned off: every card goes.
    store.delete_address_books(a).unwrap();
    assert!(store.address_books(None).unwrap().is_empty());
    let count = |table: &str| -> i64 {
        store
            .conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!((count("contact_card"), count("contact_email")), (0, 0));
    // And with the account, at once, before its mail.
    let book = store
        .add_address_book(
            Some(a),
            "carddav",
            "",
            "https://dav.example.com/alex/c/",
            "Contacts",
            "",
        )
        .unwrap();
    store
        .write_contacts(book, &ContactWrite::Cards(&cards), 20)
        .unwrap();
    store.start_removing_account(a).unwrap();
    assert_eq!(
        (
            count("address_book"),
            count("contact_card"),
            count("contact_email")
        ),
        (0, 0, 0)
    );
    let b = store
        .add_account(&imap_account("Home", "alex@example.org", "#E0782F"))
        .unwrap();
    let book = store
        .add_address_book(
            Some(b),
            "carddav",
            "",
            "https://dav.example.org/c/",
            "Contacts",
            "",
        )
        .unwrap();
    store
        .write_contacts(book, &ContactWrite::Cards(&cards), 20)
        .unwrap();
    store.remove_account(b).unwrap();
    assert_eq!(
        (
            count("address_book"),
            count("contact_card"),
            count("contact_email")
        ),
        (0, 0, 0)
    );
}

#[test]
fn an_address_book_of_no_account_is_kept_once() {
    let store = Store::open_in_memory().unwrap();
    let add = |name: &str| {
        store
            .add_address_book(
                None,
                "carddav",
                "",
                "https://dav.example.com/c/",
                name,
                "alex",
            )
            .unwrap()
    };
    let first = add("Contacts");
    assert_eq!(add("People"), first);
    let books = store.address_books(None).unwrap();
    assert_eq!(books.len(), 1);
    assert_eq!(books[0].name, "People");
    // The same address under an account is another book.
    let a = store
        .add_account(&imap_account("Work", "alex@example.com", "#2F8F83"))
        .unwrap();
    let other = store
        .add_address_book(
            Some(a),
            "carddav",
            "",
            "https://dav.example.com/c/",
            "Contacts",
            "",
        )
        .unwrap();
    assert_ne!(other, first);
    assert_eq!(store.address_books(None).unwrap().len(), 2);
}

#[test]
fn contacts_are_suggested_after_those_written_to_and_before_those_who_wrote() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "alex@example.com", "#2F8F83"))
        .unwrap();
    store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
    let from = |uid, at, name: &str, email: &str| {
        let mut m = msg(a, uid, at, true);
        m.from_name = name.into();
        m.from_email = email.into();
        m
    };
    let mut sent = msg(a, 9, 200, true);
    sent.mailbox = "Sent".into();
    sent.from_email = "alex@example.com".into();
    sent.reply.recipients = "giulia.romano@example.org".into();
    store
        .upsert_messages(&[
            from(1, 100, "Giulia", "giulia.romano@example.org"),
            from(2, 300, "Giorgio Bassi", "g.bassi@example.com"),
            from(3, 150, "Gianni F", "gianni@ferraro.example"),
            sent,
        ])
        .unwrap();
    let book = store
        .add_address_book(
            Some(a),
            "carddav",
            "",
            "https://dav.example.com/c/",
            "Contacts",
            "",
        )
        .unwrap();
    store
        .write_contacts(
            book,
            &crate::contacts::ContactWrite::Cards(&[
                contact(
                    "1.vcf",
                    "Gianni Ferraro",
                    "",
                    &[
                        ("gianni@ferraro.example", "work", true),
                        ("gianni.ferraro@example.net", "home", false),
                    ],
                ),
                contact(
                    "2.vcf",
                    "Ada Rossi",
                    "Studio Lumen",
                    &[("ada@lumen.example", "", false)],
                ),
                contact(
                    "3.vcf",
                    "Giada Neri",
                    "",
                    &[("noreply@neri.example", "", false)],
                ),
                contact("4.vcf", "Alex", "", &[("alex@example.com", "", false)]),
                contact(
                    "5.vcf",
                    "Giulia Romano",
                    "",
                    &[("giulia.romano@example.org", "", false)],
                ),
            ]),
            1,
        )
        .unwrap();
    let found = |typed| -> Vec<(String, String, bool, bool, String)> {
        store
            .suggest_recipients(typed, 6)
            .unwrap()
            .into_iter()
            .map(|p| (p.email, p.name, p.written_to, p.from_contacts, p.label))
            .collect()
    };
    let e = |email: &str, name: &str, w, c, label: &str| {
        (email.to_owned(), name.to_owned(), w, c, label.to_owned())
    };
    // Written to (and a contact: the saved name wins), then contacts by
    // name, one row per address, a machine-like address a contact
    // saved included; then who only wrote. Never the person's own.
    assert_eq!(
        found("gi"),
        [
            e("giulia.romano@example.org", "Giulia Romano", true, true, ""),
            e("noreply@neri.example", "Giada Neri", false, true, ""),
            e(
                "gianni.ferraro@example.net",
                "Gianni Ferraro",
                false,
                true,
                "home"
            ),
            e(
                "gianni@ferraro.example",
                "Gianni Ferraro",
                false,
                true,
                "work"
            ),
            e("g.bassi@example.com", "Giorgio Bassi", false, false, ""),
        ]
    );
    // The organization's words find its people.
    assert_eq!(
        found("lumen"),
        [e("ada@lumen.example", "Ada Rossi", false, true, "")]
    );
    assert!(found("alex").is_empty());
    // Without address books, the list is as before.
    store.delete_address_books(a).unwrap();
    assert_eq!(
        found("gi"),
        [
            e("giulia.romano@example.org", "Giulia", true, false, ""),
            e("g.bassi@example.com", "Giorgio Bassi", false, false, ""),
            e("gianni@ferraro.example", "Gianni F", false, false, ""),
        ]
    );
}

#[test]
fn reports_redact_the_address_books_people_too() {
    let store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "alex@example.com", "#2F8F83"))
        .unwrap();
    let book = store
        .add_address_book(
            Some(a),
            "carddav",
            "",
            "https://dav.example.com/c/",
            "Contacts",
            "",
        )
        .unwrap();
    store
        .write_contacts(
            book,
            &crate::contacts::ContactWrite::Cards(&[
                contact(
                    "1.vcf",
                    "Ada Rossi",
                    "",
                    &[
                        ("ada@lumen.example", "", false),
                        ("ada@home.example", "", false),
                    ],
                ),
                contact("2.vcf", "No Address", "", &[]),
            ]),
            1,
        )
        .unwrap();
    let (names, addresses) = store.known_people(100).unwrap();
    assert_eq!(names, ["Ada Rossi", "No Address"]);
    assert_eq!(addresses, ["ada@lumen.example", "ada@home.example"]);
}

#[test]
fn frequent_contacts_are_the_people_written_to() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
    let from = |uid, name: &str, email: &str| {
        let mut m = msg(a, uid, 100 + uid as i64, true);
        m.from_name = name.into();
        m.from_email = email.into();
        m
    };
    let mut shop: Vec<_> = (1..=6)
        .map(|uid| from(uid, "WordPress", "blog@blog.example"))
        .collect();
    shop.push(from(7, "Giulia Romano", "giulia@example.org"));
    shop.push(from(8, "Sara Conti", "sara@example.org"));
    shop.push(from(9, "Sara Conti", "sara@example.org"));
    store.upsert_messages(&shop).unwrap();
    // Nothing sent yet: who writes most.
    let names = |store: &Store| -> Vec<String> {
        store
            .frequent_people(0, 5)
            .unwrap()
            .into_iter()
            .map(|(p, _)| p.name)
            .collect()
    };
    assert_eq!(names(&store), ["WordPress", "Sara Conti", "Giulia Romano"]);
    let mut sent = msg(a, 20, 200, true);
    sent.mailbox = "Sent".into();
    sent.from_email = "matteo@studio.it".into();
    sent.reply.recipients = "giulia@example.org".into();
    store.upsert_messages(&[sent]).unwrap();
    // Then only the people written to, most first.
    assert_eq!(names(&store), ["Giulia Romano"]);
}

#[test]
fn known_people_names_whoever_wrote() {
    let (store, _, _) = search_store();
    let (names, addresses) = store.known_people(100).unwrap();
    assert!(names.contains(&"Sara Conti".to_string()), "{names:?}");
    assert!(addresses.contains(&"sara@tipografialume.it".to_string()));
    // Most messages first, and no more than asked.
    assert_eq!(addresses[0], "sara@tipografialume.it");
    assert_eq!(store.known_people(1).unwrap().1.len(), 1);
}
