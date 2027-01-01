//! The store's tests, by area; here are the helpers they share and the
//! plans of the queries that must stay on an index.

use crate::model::{
    Account, AccountId, AccountKind, Flags, Folder, ListInfo, MessageSummary, ReplyInfo, Security,
    Server,
};
use crate::search::Query;
use crate::store::address_books::CONTACT_PHOTO;
use crate::store::conversations::NEWEST_IN_THREAD;
use crate::store::correspondents::{CONTACTS_TO_SUGGEST, NOTE_WRITTEN_TO_ONE};
use crate::store::labels::LABELLED;
use crate::store::senders::LAST_SENT_TO;
use crate::store::Store;

mod accounts;
mod bodies;
mod calendars;
mod conversations;
mod correspondents;
mod folders;
mod maintenance;
mod migrate;
mod outgoing;
mod paged_lists;
mod searches;
mod senders;
mod snoozes;
mod vault_cards;

fn imap_account(name: &str, email: &str, color: &str) -> Account {
    Account {
        id: AccountId(0),
        name: name.into(),
        email: email.into(),
        sender_name: "Matteo Neri".into(),
        color: color.into(),
        kind: AccountKind::Imap {
            imap: Server {
                host: "imap.example.org".into(),
                port: 993,
                security: Security::Tls,
            },
            smtp: Server {
                host: "smtp.example.org".into(),
                port: 587,
                security: Security::StartTls,
            },
            username: email.into(),
        },
    }
}

fn msg(account: AccountId, uid: u32, at: i64, seen: bool) -> MessageSummary {
    MessageSummary {
        account,
        mailbox: "INBOX".into(),
        uid,
        from_name: "Julia Reed".into(),
        from_email: "julia@example.org".into(),
        to: "Matteo".into(),
        subject: format!("Message {uid}"),
        preview: "Here is the updated version".into(),
        received_at: at,
        flags: Flags {
            seen,
            ..Flags::default()
        },
        reply: ReplyInfo::default(),
        list: ListInfo::default(),
    }
}

/// Rows as the space carries them.
fn space_rows_of(s: &Store) -> crate::space_merge::Tables {
    s.space_rows(&[], None).unwrap().0
}

/// One device's rows into another's, as a round of the space does.
fn carry(from: &mut Store, to: &mut Store) {
    use crate::space_merge;
    let digest = |g: &str, v: &str| format!("{g}:{v}");
    let now = space_merge::now_ms();
    let mut a = from.space_local().unwrap();
    from.space_scan(&mut a, &[], &digest, "from", now, None, None)
        .unwrap();
    a.started = true;
    from.set_space_local(&a).unwrap();
    let mut b = to.space_local().unwrap();
    let adopt = a.doc.clone();
    to.space_scan(&mut b, &[], &digest, "to", now, Some(&adopt), None)
        .unwrap();
    b.observe(&a.doc, now);
    let mut merged = b.doc.clone();
    let won = space_merge::merge(&mut merged, &a.doc);
    to.space_apply(&mut b, &merged, &won, None, &digest)
        .unwrap();
    b.doc = merged;
    b.started = true;
    to.set_space_local(&b).unwrap();
}

fn queued(store: &Store, account: AccountId, send_at: Option<i64>) -> i64 {
    use crate::outbox::Outgoing;
    use crate::smtp::{ready, Draft};
    let draft = Draft {
        from_email: "me@example.org".into(),
        to: vec!["luca@example.org".into()],
        subject: "Plans".into(),
        ..Draft::default()
    };
    let out = Outgoing {
        account,
        ready: ready(&draft).unwrap(),
        draft,
        saved: None,
        send_at,
        undo: false,
        redirect: false,
    };
    store.queue_outgoing(&out, 100).unwrap()
}

fn written(
    account: AccountId,
    uid: u32,
    at: i64,
    from: (&str, &str),
    subject: &str,
) -> MessageSummary {
    MessageSummary {
        from_name: from.0.into(),
        from_email: from.1.into(),
        subject: subject.into(),
        preview: String::new(),
        ..msg(account, uid, at, uid.is_multiple_of(2))
    }
}

fn search_store() -> (Store, AccountId, AccountId) {
    let mut store = Store::open_in_memory().unwrap();
    let p = store
        .add_account(&imap_account("Personal", "p@example.org", "#E0782F"))
        .unwrap();
    let w = store
        .add_account(&imap_account("Work", "w@example.org", "#2F8F83"))
        .unwrap();
    let sara = ("Sara Conti", "sara@tipografialume.it");
    store
        .upsert_messages(&[
            written(w, 1, 100, sara, "Autumn catalog print quote"),
            written(w, 2, 300, sara, "Re: Print quote"),
            written(
                p,
                3,
                200,
                ("Davide Russo", "davide@officina.it"),
                "Service quote",
            ),
            written(
                p,
                4,
                400,
                ("Giulia Romano", "giulia@posta.it"),
                "Dinner on Friday?",
            ),
            written(w, 5, 500, ("Città Più", "avvisi@citta.it"), "Perché così"),
        ])
        .unwrap();
    store
        .set_body(
            p,
            "INBOX",
            4,
            "I booked Osteria del Ponte, bring the quotes.",
        )
        .unwrap();
    (store, p, w)
}

fn subjects(store: &Store, q: &str) -> Vec<String> {
    store
        .search(&Query::parse(q), 10)
        .unwrap()
        .hits
        .into_iter()
        .map(|h| h.message.subject)
        .collect()
}

/// The query plan of `sql` (with `args`), one line per step.
fn plan(store: &Store, sql: &str, args: &[&dyn rusqlite::ToSql]) -> String {
    let mut stmt = store
        .conn
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .unwrap();
    let rows = stmt.query_map(args, |r| r.get::<_, String>(3)).unwrap();
    rows.map(|r| r.unwrap()).collect::<Vec<_>>().join("\n")
}

#[test]
fn hot_lookups_use_an_index() {
    let store = Store::open_in_memory().unwrap();
    let a: &dyn rusqlite::ToSql = &1;
    let email: &dyn rusqlite::ToSql = &"julia@example.org";
    let mailbox: &dyn rusqlite::ToSql = &"INBOX";
    let n: &dyn rusqlite::ToSql = &10;
    // Each of these walked the whole table (`SCAN message`) before.
    let checks: Vec<(&str, String, Vec<&dyn rusqlite::ToSql>)> = vec![
        (
            "sender",
            "SELECT uid FROM message WHERE lower(from_email) = lower(?1) AND hidden = 0
                 ORDER BY received_at DESC LIMIT 20"
                .into(),
            vec![email],
        ),
        (
            "list address",
            "SELECT EXISTS (SELECT 1 FROM message WHERE lower(from_email) = ?1
                     AND (newsletter = 1 OR unsubscribe != ''))
                 OR EXISTS (SELECT 1 FROM list_mailto WHERE email = ?1)"
                .into(),
            vec![email],
        ),
        (
            "written to",
            NOTE_WRITTEN_TO_ONE.into(),
            vec![a, mailbox, n],
        ),
        (
            "replies without references",
            "SELECT thread FROM message
                 WHERE account = ?1 AND received_at BETWEEN ?2 - ?3 AND ?2
                 ORDER BY received_at DESC LIMIT 20"
                .into(),
            vec![a, n, n],
        ),
        (
            "lists to read",
            "SELECT uid FROM message WHERE account = ?1 AND mailbox = ?2 AND list_checked = 0
                 ORDER BY uid DESC LIMIT ?3"
                .into(),
            vec![a, mailbox, n],
        ),
        (
            "files to list",
            "SELECT uid FROM message
                 WHERE account = ?1 AND mailbox = ?2 AND files_checked = 0
                 ORDER BY received_at DESC LIMIT ?3"
                .into(),
            vec![a, mailbox, n],
        ),
        (
            "hidden",
            "SELECT uid FROM message WHERE hidden = 1".into(),
            vec![],
        ),
        (
            "verified domain",
            "SELECT 1 FROM message_body b JOIN message m USING (account, mailbox, uid)
                 WHERE b.verified = 1 LIMIT 1"
                .into(),
            vec![],
        ),
        // Read on every key typed in an address field.
        ("contacts to suggest", CONTACTS_TO_SUGGEST.into(), vec![]),
        ("contact photo", CONTACT_PHOTO.into(), vec![email]),
        (
            "contact etags",
            "SELECT href, etag FROM contact_card WHERE book = ?1".into(),
            vec![a],
        ),
    ];
    for (what, sql, args) in checks {
        let plan = plan(&store, &sql, &args);
        // A walk of a whole table, not of a small partial index.
        let walks = plan.lines().any(|l| {
            l.starts_with("SCAN")
                && !l.contains("INDEX")
                && !l.contains("CONSTANT ROW")
                // The recursive split of one message's recipients.
                && !l.contains("split")
        });
        assert!(!walks, "{what}: {plan}");
        assert!(!plan.contains("TEMP B-TREE"), "{what}: {plan}");
    }
    // Counting conversations reads the indexes alone.
    let count = format!(
        "SELECT COUNT(*) FROM message m WHERE m.folder = ?1 AND m.hidden = 0
               AND (?2 IS NULL OR m.account = ?2) AND {NEWEST_IN_THREAD}"
    );
    let folder: &dyn rusqlite::ToSql = &"inbox";
    let none: &dyn rusqlite::ToSql = &None::<i64>;
    let plan = plan(&store, &count, &[folder, none]);
    assert!(plan.contains("COVERING INDEX message_by_folder"), "{plan}");
    assert!(plan.contains("COVERING INDEX message_by_thread"), "{plan}");
}

#[test]
fn labels_and_the_last_message_sent_walk_only_what_they_need() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    // A mailbox of 50,000 messages, two labelled.
    let mail: Vec<_> = (1..=50_000).map(|u| msg(a, u, u as i64, false)).collect();
    store.upsert_messages(&mail).unwrap();
    store.set_labels_local(a).unwrap();
    for uid in [7, 40_000] {
        store
            .label_message(a, "INBOX", uid, "worksite", true)
            .unwrap();
    }
    store.conn.execute_batch("ANALYZE").unwrap();
    let label: &dyn rusqlite::ToSql = &"worksite";
    let n: &dyn rusqlite::ToSql = &50;
    let page = plan(
        &store,
        &format!(
            "SELECT m.uid {LABELLED} ORDER BY m.received_at DESC, m.uid DESC LIMIT ?2 OFFSET ?2"
        ),
        &[label, n],
    );
    let count = plan(&store, &format!("SELECT COUNT(*) {LABELLED}"), &[label]);
    for plan in [&page, &count] {
        // The labelled rows are walked, each message found by its key;
        // never the whole message table.
        assert!(plan.contains("SCAN ml"), "{plan}");
        assert!(
            plan.contains("SEARCH m USING INDEX sqlite_autoindex_message_1"),
            "{plan}"
        );
        assert!(
            !plan.contains("SCAN m\n") && !plan.ends_with("SCAN m"),
            "{plan}"
        );
    }
    assert_eq!(
        store
            .labelled_page("worksite", 0, 10)
            .unwrap()
            .iter()
            .map(|m| m.uid)
            .collect::<Vec<_>>(),
        [40_000, 7]
    );
    assert_eq!(store.labelled_count("worksite").unwrap(), 2);

    let email: &dyn rusqlite::ToSql = &"luca@example.org";
    let sent = plan(&store, LAST_SENT_TO, &[email]);
    assert!(sent.contains("message_by_folder (folder=?)"), "{sent}");
    assert!(!sent.contains("TEMP B-TREE"), "{sent}");
}

#[test]
fn the_last_message_sent_is_found_while_written_to_fills() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    let mut sent = msg(a, 1, 500, false);
    sent.mailbox = "Sent".into();
    store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
    store.upsert_messages(&[sent]).unwrap();
    store
        .conn
        .execute(
            "UPDATE message SET folder = 'sent', to_list = '[\"luca@example.org\"]',
                                    recipients = 'luca@example.org'",
            [],
        )
        .unwrap();
    // As kept before `written_to` knew this Sent mail.
    store.conn.execute("DELETE FROM written_to", []).unwrap();
    assert_eq!(store.last_sent_to("luca@example.org").unwrap(), None);
    store
        .conn
        .execute(
            "INSERT OR REPLACE INTO maintenance (job, cursor) VALUES ('written_to', 0)",
            [],
        )
        .unwrap();
    assert_eq!(store.last_sent_to("Luca@example.org").unwrap(), Some(500));
    store.maintain_all().unwrap();
    assert_eq!(store.last_sent_to("luca@example.org").unwrap(), Some(500));
    assert_eq!(store.last_sent_to("sara@example.org").unwrap(), None);
}
