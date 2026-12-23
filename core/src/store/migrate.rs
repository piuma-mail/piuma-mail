//! Bringing a database up to the schema this version knows, and the copy
//! kept from before an update.

use std::path::Path;

use rusqlite::{params, Connection};

use super::schema::{
    CLEAN_PREVIEWS, COMPOSE_OPTIONS, DRAFT_PLACES, MIGRATIONS, OUTBOX_STATES, RECEIPTS_TO_INBOX,
    SEARCH_TABLES, WRITTEN_TO,
};
use super::senders::inbox_zone;
use super::{Result, Store, StoreError};

/// Adds the columns a table doesn't have yet.
fn add_columns(tx: &rusqlite::Transaction, table: &str, columns: &[(&str, &str)]) -> Result<()> {
    for (name, kind) in columns {
        let there: bool = tx.query_row(
            &format!("SELECT EXISTS (SELECT 1 FROM pragma_table_info('{table}') WHERE name = ?1)"),
            params![name],
            |r| r.get(0),
        )?;
        if !there {
            tx.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {name} {kind}"))?;
        }
    }
    Ok(())
}

/// Keeps a copy of the database at `path` as it is now, before an update,
/// as `<path>.before-update` (replacing the copy of an earlier update).
/// False when it couldn't be made, most often because the disk is too
/// full: the half-written copy is let go and the update goes on.
pub(super) fn back_up(conn: &Connection, path: &Path) -> bool {
    let (part, copy) = (beside(path, ".before-update.part"), backup_of(path));
    // What an earlier attempt left; VACUUM INTO never writes over a file.
    let _ = std::fs::remove_file(&part);
    let Some(target) = part.to_str() else {
        return false;
    };
    let made =
        conn.execute("VACUUM INTO ?1", [target]).is_ok() && std::fs::rename(&part, &copy).is_ok();
    if made {
        crate::private_files::database(path);
    } else {
        let _ = std::fs::remove_file(&part);
    }
    made
}

/// Where the database notes the version that the update the copy from
/// before it (see [`back_up`]) was kept for went through to.
pub(super) const BACKUP_UPDATED_TO: &str = "storage.update_backup_to";

/// Whether the copy kept next to `path` is from before an update that
/// didn't go through: the database at `version` is half updated. A copy
/// from before an update that went through (the version noted then) is
/// old, and the next update makes its own.
pub(super) fn update_cut_short(conn: &Connection, path: &Path, version: i64) -> bool {
    if !backup_of(path).exists() {
        return false;
    }
    let updated_to: Option<String> = conn
        .query_row(
            "SELECT value FROM setting WHERE key = ?1",
            [BACKUP_UPDATED_TO],
            |r| r.get(0),
        )
        .ok();
    updated_to.and_then(|v| v.parse::<i64>().ok()) != Some(version)
}

/// `path` with `suffix` added to its name.
pub(super) fn beside(path: &Path, suffix: &str) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    std::path::PathBuf::from(name)
}

/// The copy [`back_up`] keeps of the database at `path`.
pub(super) fn backup_of(path: &Path) -> std::path::PathBuf {
    beside(path, ".before-update")
}

/// How long the copy made before an update is kept at most, when the app
/// isn't started again meanwhile (it is let go of at the next start).
pub const UPDATE_BACKUP_DAYS: u64 = 7;

impl Store {
    /// The copy of the database kept before the last update, when there
    /// is one (see [`Self::open_file`]).
    fn update_backup(&self) -> Option<std::path::PathBuf> {
        let path = self.conn.path().filter(|p| !p.is_empty())?;
        Some(backup_of(Path::new(path)))
    }

    /// Lets go of the copy of the database kept before the last update. It
    /// holds the mail as it was then, mail deleted since included: gone at
    /// the start after the update's, after [`UPDATE_BACKUP_DAYS`], when an
    /// account is removed and when cached mail is cleared.
    pub fn drop_update_backup(&self) {
        if let Some(copy) = self.update_backup() {
            let _ = std::fs::remove_file(&copy);
            let _ = std::fs::remove_file(beside(&copy, ".part"));
        }
    }

    /// [`Self::drop_update_backup`] when the copy is older than `days`.
    pub fn drop_old_update_backup(&self, days: u64) {
        let old = self
            .update_backup()
            .and_then(|copy| std::fs::metadata(copy).ok())
            .and_then(|m| m.modified().ok())
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age >= std::time::Duration::from_secs(days * 86_400));
        if old {
            self.drop_update_backup();
        }
    }

    /// Bytes of the copy kept before the last update; 0 when there is none.
    pub fn update_backup_bytes(&self) -> u64 {
        self.update_backup()
            .and_then(|copy| std::fs::metadata(copy).ok())
            .map_or(0, |m| m.len())
    }

    pub(super) fn migrate(&mut self) -> Result<()> {
        // SQLite keeps it as a 32-bit integer; rusqlite no longer reads a
        // usize directly.
        let current = self
            .conn
            .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?
            as usize;
        if current > MIGRATIONS.len() {
            return Err(StoreError::TooNew {
                found: current,
                known: MIGRATIONS.len(),
            });
        }
        // One transaction per migration: an update cut short (the app
        // killed, the phone off) keeps the migrations done and goes on from
        // the next one at the next start. Work on many rows is not done
        // here but queued in `maintenance` (see `Store::maintain`).
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(current) {
            let tx = self.conn.transaction()?;
            // Its columns are added in the same transaction, so a
            // migration cut short leaves neither behind.
            if i + 1 == OUTBOX_STATES {
                add_columns(
                    &tx,
                    "outbox",
                    &[
                        ("state", "TEXT NOT NULL DEFAULT 'queued'"),
                        ("claim", "TEXT"),
                        ("claimed_at", "INTEGER"),
                        ("undo", "INTEGER NOT NULL DEFAULT 0"),
                    ],
                )?;
            }
            if i + 1 == COMPOSE_OPTIONS {
                add_columns(
                    &tx,
                    "outbox",
                    &[
                        ("plain_text", "INTEGER NOT NULL DEFAULT 0"),
                        ("read_receipt", "INTEGER NOT NULL DEFAULT 0"),
                        ("high_priority", "INTEGER NOT NULL DEFAULT 0"),
                    ],
                )?;
            }
            if i + 1 == RECEIPTS_TO_INBOX {
                // Found by index, and only certified mailboxes have any.
                tx.execute(
                    &format!(
                        "UPDATE message SET folder = {} WHERE folder = 'receipts'",
                        inbox_zone("from_email", "newsletter = 1")
                    ),
                    [],
                )?;
            }
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", (i + 1) as i64)?;
            tx.commit()?;
        }
        let tx = self.conn.transaction()?;
        // Bulk or automatic mail by Precedence and Auto-Submitted, which
        // goes to Notifications.
        let bulk: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('message') WHERE name = 'bulk')",
            [],
            |r| r.get(0),
        )?;
        if !bulk {
            tx.execute_batch("ALTER TABLE message ADD COLUMN bulk INTEGER NOT NULL DEFAULT 0")?;
        }
        // What a kept body proves.
        for (table, column) in [
            ("sender_check", "dmarc_pass"),
            ("sender_check", "list_signed"),
        ] {
            let has: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
                params![table, column],
                |r| r.get(0),
            )?;
            if !has {
                tx.execute_batch(&format!(
                    "ALTER TABLE {table} ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0"
                ))?;
            }
        }
        // Bold, italic and links of mail sent later, kept to edit it again.
        let marks: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('outbox') WHERE name = 'marks')",
            [],
            |r| r.get(0),
        )?;
        if !marks {
            tx.execute_batch("ALTER TABLE outbox ADD COLUMN marks TEXT NOT NULL DEFAULT ''")?;
        }
        // Search's own tables, made here rather than as a numbered
        // migration so branches adding migrations meanwhile don't clash.
        tx.execute_batch(SEARCH_TABLES)?;
        // To, Cc, every Reply-To, Mail-Followup-To and List-Post, as JSON
        // (`envelope::Envelope`), for Reply all and the reader; NULL until
        // the headers are read, for mail kept before.
        let envelope: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('message') WHERE name = 'envelope')",
            [],
            |r| r.get(0),
        )?;
        if !envelope {
            tx.execute_batch("ALTER TABLE message ADD COLUMN envelope TEXT")?;
        }
        // A Redirect waiting in the outbox: the message as it came, with no
        // body or files of its own to edit, so it is never reopened.
        let redirect: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('outbox') WHERE name = 'redirect')",
            [],
            |r| r.get(0),
        )?;
        if !redirect {
            tx.execute_batch("ALTER TABLE outbox ADD COLUMN redirect INTEGER NOT NULL DEFAULT 0")?;
        }
        // A change the server refused waits before it is tried again, and
        // is given up only after failing for a day (pending.rs). Added
        // here rather than in MIGRATIONS, like those above, so it holds
        // when migrations run again over a newer database.
        let retries: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('pending_change')
                             WHERE name = 'next_try_at')",
            [],
            |r| r.get(0),
        )?;
        if !retries {
            tx.execute_batch(
                "ALTER TABLE pending_change ADD COLUMN next_try_at INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE pending_change ADD COLUMN failing_since INTEGER;",
            )?;
        }
        // Whether each of an account's folders is subscribed, and what
        // separates its name from its parent's, to rename it (mailbox.rs).
        // Here rather than in MIGRATIONS, like the ones above.
        let subscribed: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('account_folder')
                             WHERE name = 'subscribed')",
            [],
            |r| r.get(0),
        )?;
        if !subscribed {
            tx.execute_batch(
                "ALTER TABLE account_folder ADD COLUMN subscribed INTEGER NOT NULL DEFAULT 1;
                 ALTER TABLE account_folder ADD COLUMN delimiter TEXT NOT NULL DEFAULT '';",
            )?;
        }
        // The account a draft's copy is in, and the folder's UIDVALIDITY
        // when it was noted: a (mailbox, uid) alone could name another
        // account's message. Mail queued before this has neither, and its
        // copy is left in Drafts. Drafts waiting here count their edits
        // (`version`) and say who is uploading them (`claim`).
        add_columns(
            &tx,
            "outbox",
            &[("saved_account", "INTEGER"), ("saved_validity", "INTEGER")],
        )?;
        add_columns(
            &tx,
            "draft_waiting",
            &[
                ("earlier_validity", "INTEGER"),
                ("version", "INTEGER NOT NULL DEFAULT 1"),
                ("claim", "TEXT"),
                ("claimed_at", "INTEGER"),
            ],
        )?;
        tx.execute_batch(DRAFT_PLACES)?;
        // What the rule suggestions of older versions noted: who was moved
        // where by hand, and the suggestions turned down.
        tx.execute_batch("DELETE FROM move_log; DELETE FROM setting WHERE key = 'rules.not_now';")?;
        // Both read every message: done in the background, a few
        // thousand rows at a time (`Store::maintain`).
        if current > 0 && current < CLEAN_PREVIEWS {
            tx.execute(
                "INSERT OR IGNORE INTO maintenance (job) VALUES ('clean_previews')",
                [],
            )?;
        }
        if current > 0 && current < WRITTEN_TO {
            tx.execute(
                "INSERT OR IGNORE INTO maintenance (job) VALUES ('written_to')",
                [],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Schema version, useful for diagnostics.
    pub fn schema_version(&self) -> Result<usize> {
        let version: i64 = self
            .conn
            .pragma_query_value(None, "user_version", |row| row.get(0))?;
        Ok(version as usize)
    }

    /// Makes `message`'s row number a column of its own (`id INTEGER
    /// PRIMARY KEY`), keeping every number: the search index keys on it,
    /// and VACUUM renumbers the rows of a table without one. (account,
    /// mailbox, uid) stays unique, so every lookup and foreign key is as
    /// before. Done once, before the first [`Self::compact`].
    pub(super) fn give_messages_an_id(&mut self) -> Result<()> {
        let has_id: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('message')
                             WHERE name = 'id' AND pk = 1)",
            [],
            |r| r.get(0),
        )?;
        if has_id {
            return Ok(());
        }
        let create: String = self.conn.query_row(
            "SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = 'message'",
            [],
            |r| r.get(0),
        )?;
        const KEY: &str = "PRIMARY KEY (account, mailbox, uid)";
        if !create.starts_with("CREATE TABLE message (") || create.matches(KEY).count() != 1 {
            // Not the table the migrations made: left as it is.
            return Err(StoreError::Sqlite(rusqlite::Error::InvalidQuery));
        }
        let create = create
            .replacen(
                "CREATE TABLE message (",
                "CREATE TABLE message_new (
        id INTEGER PRIMARY KEY,",
                1,
            )
            .replacen(KEY, "UNIQUE (account, mailbox, uid)", 1);
        let columns: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare("SELECT name FROM pragma_table_info('message') ORDER BY cid")?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let columns = columns.join(", ");
        // Its indexes and triggers go with the old table; made again.
        let schema: Vec<String> = {
            let mut stmt = self.conn.prepare(
                "SELECT sql FROM sqlite_schema
                 WHERE tbl_name = 'message' AND type IN ('index', 'trigger') AND sql IS NOT NULL
                 ORDER BY type, name",
            )?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        // SQLite's own recipe for changing a table: foreign keys off, and
        // the old way of renaming, which leaves the other tables' triggers
        // and references to "message" as they are.
        self.conn.pragma_update(None, "foreign_keys", "OFF")?;
        self.conn.pragma_update(None, "legacy_alter_table", "ON")?;
        let rebuilt = (|| -> Result<()> {
            let tx = self.conn.transaction()?;
            tx.execute_batch(&create)?;
            tx.execute_batch(&format!(
                "INSERT INTO message_new (id, {columns}) SELECT rowid, {columns} FROM message;
                 DROP TABLE message;
                 ALTER TABLE message_new RENAME TO message;"
            ))?;
            for sql in &schema {
                tx.execute_batch(sql)?;
            }
            let broken: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM pragma_foreign_key_check)",
                [],
                |r| r.get(0),
            )?;
            if broken {
                // Rolled back: the table stays as it was.
                return Err(StoreError::Sqlite(rusqlite::Error::InvalidQuery));
            }
            tx.commit()?;
            Ok(())
        })();
        self.conn.pragma_update(None, "legacy_alter_table", "OFF")?;
        self.conn.pragma_update(None, "foreign_keys", "ON")?;
        rebuilt
    }

    /// Builds the search index again from the messages. The words of a
    /// body let go of (format -1) are kept from the index as it was.
    pub fn rebuild_search_index(&self) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute_batch(
            "CREATE TEMP TABLE kept_words (id INTEGER PRIMARY KEY, body TEXT);
             INSERT INTO kept_words (id, body)
                 SELECT f.rowid, f.body FROM message_fts f
                 JOIN message m ON m.rowid = f.rowid
                 JOIN message_body b USING (account, mailbox, uid)
                 WHERE b.format < 0;
             DELETE FROM message_fts;
             INSERT INTO message_fts (rowid, subject, sender, preview, body)
             SELECT m.rowid, m.subject, m.from_name || ' ' || m.from_email, m.preview,
                    COALESCE((SELECT k.body FROM kept_words k WHERE k.id = m.rowid),
                             b.text, '')
             FROM message m LEFT JOIN message_body b USING (account, mailbox, uid);
             DROP TABLE kept_words;",
        )?;
        tx.commit()?;
        Ok(())
    }
}
