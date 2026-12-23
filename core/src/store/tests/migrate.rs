//! Opening a database, bringing an old one up to date, and the copy kept
//! from before.

use std::path::Path;

use rusqlite::{params, Connection};

use super::{imap_account, msg, queued, space_rows_of};
use crate::model::{Folder, MessageSummary};
use crate::store::migrate::{backup_of, BACKUP_UPDATED_TO};
use crate::store::schema::{
    MIGRATIONS, OUTBOX_STATES, RECEIPTS_TO_INBOX, THUMBS_BY_PART, WRITTEN_TO,
};
use crate::store::{Opened, Store, StoreError, UPDATE_BACKUP_DAYS, VAULT_SPAN};

#[test]
fn attachment_id_migration_preserves_cached_and_uncached_forwards() {
    let raw = include_bytes!("../../../tests/fixtures/forward-before-pdf.eml");
    let mut store = Store::open_in_memory().unwrap();
    let account = store
        .add_account(&imap_account("Work", "me@example.org", "#2F8F83"))
        .unwrap();
    for uid in [1, 2] {
        store
            .upsert_messages(&[msg(account, uid, 100, true)])
            .unwrap();
        if uid == 1 {
            // Existing rendered body remains available offline.
            store
                .set_full_body(account, "INBOX", uid, &crate::imap::parse_body(raw))
                .unwrap();
            store
                .conn
                .execute(
                    "UPDATE attachment SET part = 3 WHERE name = 'report.pdf'",
                    [],
                )
                .unwrap();
        } else {
            store.conn.execute("INSERT INTO attachment (account, mailbox, uid, part, name, mime, size) VALUES (?1, 'INBOX', ?2, 3, 'report.pdf', 'application/pdf', 10)", params![account.0, uid]).unwrap();
        }
    }
    store.conn.execute("INSERT INTO vault_card (account, mailbox, uid, key, data) VALUES (?1, 'INBOX', 1, 'invoice', '{\"file\":4,\"file_name\":\"invoice.pdf\"}')", params![account.0]).unwrap();
    // Back to just before the attachment ids changed.
    let at = MIGRATIONS
        .iter()
        .position(|m| m.contains("attachment_unavailable"))
        .unwrap();
    store
        .conn
        .pragma_update(None, "user_version", at as i64)
        .unwrap();
    store.migrate().unwrap();
    store.migrate().unwrap();
    let card: String = store
        .conn
        .query_row("SELECT data FROM vault_card WHERE uid = 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    let card: serde_json::Value = serde_json::from_str(&card).unwrap();
    assert_eq!(card["file"], crate::imap::LEGACY_PART_ID | 4);
    assert_eq!(card["file_name"], "invoice.pdf");
    // Two forwarded messages make old local ID 4 point at the second
    // .eml in the global namespace. Vault must keep the legacy tag.
    let raw_two = b"Content-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\nBody\r\n--x\r\nContent-Type: message/rfc822\r\n\r\nSubject: First\r\n\r\nFirst\r\n--x\r\nContent-Type: message/rfc822\r\n\r\nSubject: Second\r\n\r\nSecond\r\n--x\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=invoice.pdf\r\n\r\n%PDF-INVOICE\r\n--x--\r\n";
    assert_eq!(
        crate::imap::attachment_data(raw_two, card["file"].as_u64().unwrap() as u32).unwrap(),
        b"%PDF-INVOICE"
    );
    assert!(
        String::from_utf8_lossy(&crate::imap::attachment_data(raw_two, 4).unwrap())
            .contains("Subject: Second")
    );

    for uid in [1, 2] {
        let attachments = store.attachments(account, "INBOX", uid).unwrap();
        let pdf = attachments.iter().find(|a| a.name == "report.pdf").unwrap();
        assert_eq!(pdf.part, crate::imap::LEGACY_PART_ID | 3);
        // The normal raw-body retrieval path resolves the historical ID.
        assert_eq!(
            crate::imap::attachment_data(raw, pdf.part).unwrap(),
            b"%PDF-OUTER"
        );
        store
            .set_full_body(account, "INBOX", uid, &crate::imap::parse_body(raw))
            .unwrap();
        let pdf = store
            .attachments(account, "INBOX", uid)
            .unwrap()
            .into_iter()
            .find(|a| a.name == "report.pdf")
            .unwrap();
        assert_eq!(pdf.part & crate::imap::LEGACY_PART_ID, 0);
        assert_eq!(
            crate::imap::attachment_data(raw, pdf.part).unwrap(),
            b"%PDF-OUTER"
        );
    }
}

#[test]
fn vat_migration_rechecks_only_existing_cards_and_is_repeatable() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    let now = 1_792_060_200;
    let mut invoice = msg(a, 1, now, false);
    invoice.subject = "Your invoice".into();
    store
        .upsert_messages(&[invoice, msg(a, 2, now, false)])
        .unwrap();
    store
        .set_body(a, "INBOX", 1, "Invoice total: EUR 12.00")
        .unwrap();
    store.skip_vault(a, "INBOX", &[2]).unwrap();
    assert_eq!(store.vault_cards(None, now - VAULT_SPAN).unwrap().len(), 1);
    for _ in 0..2 {
        store
            .conn
            .execute_batch(
                MIGRATIONS
                    .iter()
                    .find(|sql| sql.contains("-- Re-read existing Vault cards"))
                    .unwrap(),
            )
            .unwrap();
        let checked: Vec<(u32, bool)> = store
            .conn
            .prepare("SELECT uid, vault_checked FROM message ORDER BY uid")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(checked, [(1, false), (2, true)]);
    }
    // Cached bodies can be read again without fetching any mail.
    assert!(store
        .vault_unchecked(a, "INBOX", now, 100)
        .unwrap()
        .is_empty());
    assert_eq!(store.vault_cards(None, now - VAULT_SPAN).unwrap().len(), 1);
}

#[test]
fn migrations_run_once() {
    let store = Store::open_in_memory().unwrap();
    assert_eq!(store.schema_version().unwrap(), MIGRATIONS.len());
}

#[test]
fn file_connections_wait_for_brief_write_contention() {
    let dir = std::env::temp_dir().join(format!("piuma-contention-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("piuma.db");
    let first = Store::open(&path).unwrap();
    let second = Store::open(&path).unwrap();
    let reader = Store::open_reader(&path).unwrap();
    for store in [&first, &second, &reader] {
        let timeout: i64 = store
            .conn
            .pragma_query_value(None, "busy_timeout", |r| r.get(0))
            .unwrap();
        assert_eq!(timeout, 2000);
    }
    first.conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    let (started, waiting) = std::sync::mpsc::channel();
    let writer = std::thread::spawn(move || {
        started.send(()).unwrap();
        second.add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
    });
    waiting.recv().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));
    first.conn.execute_batch("COMMIT").unwrap();
    writer.join().unwrap().unwrap();
    assert_eq!(reader.accounts().unwrap().len(), 1);
    drop((first, reader));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn migrations_are_idempotent_on_reopen() {
    let dir = std::env::temp_dir().join(format!("piuma-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("piuma.db");
    {
        let store = Store::open(&path).unwrap();
        store
            .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
            .unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.accounts().unwrap().len(), 1);
    // Windows won't remove a database that is still open.
    drop(store);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_reader_reads_while_a_write_is_open() {
    let dir = std::env::temp_dir().join(format!("piuma-reader-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("piuma.db");
    let mut store = Store::open(&path).unwrap();
    store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    let reader = Store::open_reader(&path).unwrap();
    // A sync's batch in the middle of being written.
    let tx = store.conn.transaction().unwrap();
    tx.execute("DELETE FROM account", []).unwrap();
    let start = std::time::Instant::now();
    assert_eq!(reader.accounts().unwrap().len(), 1);
    assert!(start.elapsed() < std::time::Duration::from_millis(500));
    tx.commit().unwrap();
    assert!(reader.accounts().unwrap().is_empty());
    // It can't write.
    assert!(reader
        .add_account(&imap_account("Home", "b@example.org", "#2F8F83"))
        .is_err());
    drop((reader, store));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn receipts_kept_apart_go_back_to_the_inbox() {
    assert!(MIGRATIONS[RECEIPTS_TO_INBOX - 1].contains("DROP TABLE IF EXISTS pec_receipt"));
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("PEC", "matteo@pec.example", "#E0782F"))
        .unwrap();
    let receipt = |uid, from: &str| MessageSummary {
        from_email: from.into(),
        subject: "CONSEGNA: Lease renewal".into(),
        ..msg(a, uid, 100 + i64::from(uid), false)
    };
    store
        .upsert_messages(&[
            msg(a, 1, 100, false),
            receipt(2, "posta-certificata@pec.example"),
            receipt(3, "moved@pec.example"),
        ])
        .unwrap();
    // As the version before left them, receipts table included (without
    // the clean-up that came with it, which fetched them again).
    let made = MIGRATIONS
        .iter()
        .find(|sql| sql.contains("CREATE TABLE pec_receipt"))
        .and_then(|sql| sql.split("DELETE FROM message").next())
        .unwrap();
    store.conn.execute_batch(made).unwrap();
    store
        .conn
        .execute_batch(&format!(
            "ALTER TABLE pec_receipt ADD COLUMN verified INTEGER NOT NULL DEFAULT 0;
                 INSERT INTO pec_receipt
                     SELECT account, mailbox, uid, 'delivered', '<lease@pec.example>', '[]', '', 1
                     FROM message WHERE uid > 1;
                 UPDATE message SET folder = 'receipts' WHERE uid > 1;
                 INSERT INTO sender_zone (email, zone) VALUES ('moved@pec.example', 'newsletters');
                 PRAGMA user_version = {};",
            RECEIPTS_TO_INBOX - 1
        ))
        .unwrap();
    assert_eq!(store.count(Folder::Inbox).unwrap(), 1);
    for _ in 0..2 {
        store.migrate().unwrap();
        assert_eq!(store.schema_version().unwrap(), MIGRATIONS.len());
        assert_eq!(store.count(Folder::Inbox).unwrap(), 2);
        // Where the person had moved the sender still counts.
        assert_eq!(store.count(Folder::Newsletters).unwrap(), 1);
        let tables: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name LIKE 'pec_receipt%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 0);
    }
}

#[test]
fn the_outbox_states_migration_is_where_its_number_says() {
    assert!(MIGRATIONS[OUTBOX_STATES - 1].contains("OUTBOX_STATES"));
    assert!(MIGRATIONS[OUTBOX_STATES - 2].contains("attachment_unavailable"));
}

#[test]
fn a_newer_database_is_refused_with_a_reason() {
    let dir = std::env::temp_dir().join(format!(
        "piuma-newer-{}-{}",
        std::process::id(),
        crate::pending::now()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("piuma.db");
    drop(Store::open(&path).unwrap());
    {
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "user_version", (MIGRATIONS.len() + 3) as i64)
            .unwrap();
    }
    let err = Store::open(&path).err().unwrap();
    assert!(
        matches!(err, StoreError::TooNew { found, known } if found == MIGRATIONS.len() + 3 && known == MIGRATIONS.len()),
        "{err}"
    );
    assert!(err.to_string().contains("newer version of Piuma"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn mail_waiting_before_the_outbox_kept_states_migrates_to_queued() {
    let store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "me@example.org", "#2F8F83"))
        .unwrap();
    let waiting = queued(&store, a, None);
    let refused = queued(&store, a, None);
    // As the previous version left them: no state, refusals by error.
    store
        .conn
        .execute_batch(&format!(
            "DROP INDEX outbox_state;
                 ALTER TABLE outbox DROP COLUMN state;
                 ALTER TABLE outbox DROP COLUMN claim;
                 ALTER TABLE outbox DROP COLUMN claimed_at;
                 ALTER TABLE outbox DROP COLUMN undo;
                 UPDATE outbox SET error = '550 no' WHERE id = {refused};
                 PRAGMA user_version = {};",
            // Just before the outbox states, whatever comes after.
            OUTBOX_STATES - 1
        ))
        .unwrap();
    let mut store = store;
    store.migrate().unwrap();
    assert_eq!(
        store.outgoing_state(waiting).unwrap().as_deref(),
        Some("queued")
    );
    assert_eq!(
        store.outgoing_state(refused).unwrap().as_deref(),
        Some("refused")
    );
    assert_eq!(store.due_outgoing(a, 1_000).unwrap(), [waiting]);
}

#[test]
fn written_to_is_filled_from_sent_mail_kept_before() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
    let mut sent = msg(a, 1, 100, true);
    sent.mailbox = "Sent".into();
    store.upsert_messages(&[sent]).unwrap();
    // Read again later, as for mail kept before the recipients were.
    store
        .set_recipients(
            a,
            "Sent",
            &[(1, "anna@school.example  luca@example.org".into())],
        )
        .unwrap();
    store.conn.execute("DELETE FROM written_to", []).unwrap();
    // As a database from before `written_to` is brought up to date: the
    // Sent mail kept is read in the background, a step at a time.
    store
        .conn
        .pragma_update(None, "user_version", (WRITTEN_TO - 1) as i64)
        .unwrap();
    store.migrate().unwrap();
    assert!(store.maintenance_pending().unwrap());
    store.maintain_all().unwrap();
    assert!(!store.maintenance_pending().unwrap());
    let mut written: Vec<String> = store
        .conn
        .prepare("SELECT email FROM written_to ORDER BY email")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    written.dedup();
    assert_eq!(written, ["anna@school.example", "luca@example.org"]);
}

/// A database an older version kept rules in opens as before: the rules
/// stay in their table, unused, and what suggested new ones goes.
#[test]
fn a_database_with_rules_still_opens() {
    let dir = std::env::temp_dir().join(format!("piuma-old-rules-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("piuma.db");
    let (store, _) = Store::open_file(&path).unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    store
        .add_legacy_rule("@acme.it", "move", "Clients")
        .unwrap();
    store
        .set_setting("rules.not_now", "1 a@b.c Travel")
        .unwrap();
    store
        .conn
        .execute(
            "INSERT INTO move_log (account, sender, target, at) VALUES (?1, 'a@b.c', 'X', 1)",
            [a.0],
        )
        .unwrap();
    drop(store);
    let (store, opened) = Store::open_file(&path).unwrap();
    assert!(!opened.migrated);
    assert_eq!(store.accounts().unwrap().len(), 1);
    let count = |table: &str| -> i64 {
        store
            .conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!((count("rule"), count("move_log")), (1, 0));
    assert_eq!(store.setting("rules.not_now").unwrap(), None);
    // They don't travel, and neither does how far the inbox was looked at.
    store
        .set_setting(&format!("rules.sorted.{}", a.0), "500")
        .unwrap();
    let tables = space_rows_of(&store);
    assert!(!tables.contains_key("rule"));
    assert!(tables
        .get("setting")
        .into_iter()
        .flatten()
        .all(|(_, r)| !r.v["key"].as_str().unwrap().starts_with("rules.")));
    // Removing the account still works with a rule of its own.
    store
        .conn
        .execute("UPDATE rule SET account = ?1", [a.0])
        .unwrap();
    store.remove_account(a).unwrap();
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_update_keeps_a_copy_and_goes_on_where_it_stopped() {
    let dir = std::env::temp_dir().join(format!("piuma-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("piuma.db");
    let (mut store, opened) = Store::open_file(&path).unwrap();
    assert!(opened.migrated && !opened.backed_up);
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    store.upsert_messages(&[msg(a, 1, 1, false)]).unwrap();
    // As if the last migration hadn't run yet.
    store
        .conn
        .pragma_update(None, "user_version", (MIGRATIONS.len() - 1) as i64)
        .unwrap();
    drop(store);
    let (store, opened) = Store::open_file(&path).unwrap();
    assert!(opened.migrated && opened.backed_up);
    assert_eq!(store.schema_version().unwrap(), MIGRATIONS.len());
    let mut copy = path.as_os_str().to_owned();
    copy.push(".before-update");
    let old = Store::open_reader(std::path::Path::new(&copy)).unwrap();
    assert_eq!(old.uids(a, "INBOX").unwrap(), [1]);
    // Counted on the Storage page while it is there.
    assert!(store.storage().unwrap().backup > 0);
    drop((old, store));
    // The start after: up to date, nothing to do, and the copy (which
    // still holds mail deleted since) is let go of.
    let (store, opened) = Store::open_file(&path).unwrap();
    assert_eq!(opened, Opened::default());
    assert!(!std::path::Path::new(&copy).exists());
    assert_eq!(store.storage().unwrap().backup, 0);
    // Clearing cached mail and removing an account let go of it too,
    // and so does its age.
    let keep_copy = || std::fs::write(&copy, b"copy").unwrap();
    keep_copy();
    assert_eq!(store.storage().unwrap().backup, 4);
    store.drop_old_update_backup(UPDATE_BACKUP_DAYS);
    assert!(std::path::Path::new(&copy).exists());
    store.drop_old_update_backup(0);
    assert!(!std::path::Path::new(&copy).exists());
    keep_copy();
    store.queue_clear_cached(a).unwrap();
    assert!(!std::path::Path::new(&copy).exists());
    keep_copy();
    store.start_removing_account(a).unwrap();
    assert!(!std::path::Path::new(&copy).exists());
    // A database a newer Piuma wrote is refused before any copy is
    // made, so the copy of an earlier update isn't replaced by it.
    keep_copy();
    store
        .conn
        .pragma_update(None, "user_version", (MIGRATIONS.len() + 1) as i64)
        .unwrap();
    drop(store);
    assert!(matches!(
        Store::open_file(&path).err(),
        Some(StoreError::TooNew { .. })
    ));
    assert_eq!(std::fs::read(&copy).unwrap(), b"copy");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_update_cut_short_keeps_the_copy_from_before_it() {
    let dir = std::env::temp_dir().join(format!("piuma-cut-short-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("piuma.db");
    let copy = backup_of(&path);
    let (store, _) = Store::open_file(&path).unwrap();
    let back = |store: &Store, at: usize| {
        store
            .conn
            .pragma_update(None, "user_version", at as i64)
            .unwrap()
    };
    // Before the update: the copy is made from here.
    store.set_setting("mark", "before").unwrap();
    back(&store, MIGRATIONS.len() - 2);
    drop(store);
    let (store, opened) = Store::open_file(&path).unwrap();
    assert!(opened.backed_up);
    let marked = |p: &Path| {
        Store::open_reader(p)
            .unwrap()
            .setting("mark")
            .unwrap()
            .unwrap()
    };
    assert_eq!(marked(&copy), "before");
    // The update stopped half way, after the database changed: the
    // next start keeps the copy from before it.
    store.set_setting("mark", "half updated").unwrap();
    store
        .set_setting(BACKUP_UPDATED_TO, &(MIGRATIONS.len() - 2).to_string())
        .unwrap();
    back(&store, MIGRATIONS.len() - 1);
    drop(store);
    let (store, opened) = Store::open_file(&path).unwrap();
    assert!(opened.migrated && opened.backed_up);
    assert_eq!(marked(&copy), "before");
    assert_eq!(
        store.setting(BACKUP_UPDATED_TO).unwrap(),
        Some(MIGRATIONS.len().to_string())
    );
    // An update that went through (here, to the version before the
    // last): the next one copies the database as it is then.
    store.set_setting("mark", "updated").unwrap();
    store
        .set_setting(BACKUP_UPDATED_TO, &(MIGRATIONS.len() - 1).to_string())
        .unwrap();
    back(&store, MIGRATIONS.len() - 1);
    drop(store);
    let (store, opened) = Store::open_file(&path).unwrap();
    assert!(opened.backed_up);
    assert_eq!(marked(&copy), "updated");
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Drafts and mail that waited in a database from before copies named
/// their account: kept, numbered on from where they were, and their copies
/// on the server left alone.
#[test]
fn drafts_waiting_before_copies_named_their_account_still_wait() {
    let dir = std::env::temp_dir().join(format!("piuma-old-drafts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("piuma.db");
    let (store, _) = Store::open_file(&path).unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    let id = queued(&store, a, None);
    store
        .execute_for_tests(&format!(
            "DROP TRIGGER draft_copy_account_gone;
             DROP TABLE draft_place;
             DROP TABLE outbox_number;
             ALTER TABLE outbox DROP COLUMN saved_account;
             ALTER TABLE outbox DROP COLUMN saved_validity;
             ALTER TABLE draft_waiting DROP COLUMN earlier_validity;
             ALTER TABLE draft_waiting DROP COLUMN version;
             ALTER TABLE draft_waiting DROP COLUMN claim;
             ALTER TABLE draft_waiting DROP COLUMN claimed_at;
             UPDATE outbox SET saved_mailbox = 'Drafts', saved_uid = 7;
             INSERT INTO draft_waiting (id, account, raw, message_id, earlier_account,
                                        earlier_mailbox, earlier_uid, saved_at)
             VALUES (41, {0}, x'41', '<old@example.org>', {0}, 'Drafts', 8, 100);",
            a.0
        ))
        .unwrap();
    drop(store);
    let (store, _) = Store::open_file(&path).unwrap();
    assert_eq!(store.outgoing(id).unwrap().unwrap().saved, None);
    let old = store.waiting_draft(41).unwrap().unwrap();
    assert_eq!((old.account, old.version), (a, 1));
    let earlier = old.earlier.clone().unwrap();
    assert_eq!(earlier.uid, 8);
    assert!(!store.draft_copy_holds(&earlier).unwrap());
    let next = store.keep_waiting_draft(&old, None, 200).unwrap();
    assert!(next > 41);
    store.take_outgoing(id).unwrap().unwrap();
    assert!(queued(&store, a, None) > id);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn previews_kept_by_name_are_kept_by_part() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    store.upsert_messages(&[msg(a, 1, 100, false)]).unwrap();
    // As the version before kept them: by name, `document.pdf` for two
    // files at once.
    store
        .conn
        .execute_batch(&format!(
            "DROP TABLE attachment_thumb;
             CREATE TABLE attachment_thumb (
                 account INTEGER NOT NULL,
                 mailbox TEXT NOT NULL,
                 uid     INTEGER NOT NULL,
                 name    TEXT NOT NULL,
                 data    BLOB NOT NULL,
                 PRIMARY KEY (account, mailbox, uid, name),
                 FOREIGN KEY (account, mailbox, uid)
                     REFERENCES message(account, mailbox, uid) ON DELETE CASCADE);
             INSERT INTO attachment (account, mailbox, uid, part, name, mime, size) VALUES
                 ({0}, 'INBOX', 1, 2, 'lake.jpg', 'image/jpeg', 10),
                 ({0}, 'INBOX', 1, 3, 'document.pdf', 'application/pdf', 10),
                 ({0}, 'INBOX', 1, 4, 'document.pdf', 'application/pdf', 20);
             INSERT INTO attachment_thumb VALUES
                 ({0}, 'INBOX', 1, 'lake.jpg', x'01'),
                 ({0}, 'INBOX', 1, 'document.pdf', x'02'),
                 ({0}, 'INBOX', 1, 'gone.pdf', x'03');
             PRAGMA user_version = {1};",
            a.0,
            THUMBS_BY_PART - 1
        ))
        .unwrap();
    // Twice: a migration run again over what it made changes nothing.
    for _ in 0..2 {
        store.migrate().unwrap();
        assert_eq!(
            store.thumb(a, "INBOX", 1, (2, "lake.jpg")).unwrap(),
            Some(vec![1])
        );
        let kept: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM attachment_thumb", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, 1, "only the preview whose file is certain");
        store
            .conn
            .pragma_update(None, "user_version", (THUMBS_BY_PART - 1) as i64)
            .unwrap();
    }
    // They still go with their message.
    store.remove_messages(a, "INBOX", &[1]).unwrap();
    assert_eq!(store.thumb(a, "INBOX", 1, (2, "lake.jpg")).unwrap(), None);
}
