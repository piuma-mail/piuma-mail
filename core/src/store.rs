//! Local database (SQLite): the cache the app opens from instantly.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};

use crate::automation::{machine_address, no_reply_address};
use crate::groups::{AddressGroup, GroupAddress, Within};
use crate::label::Label;
use crate::model::{
    Account, AccountId, AccountKind, Flags, Folder, ListFilter, ListInfo, ListOrder,
    MessageSummary, ReplyInfo, Section, Security, Server,
};
use crate::outbox::{Outgoing, Waiting};
use crate::pec;
use crate::pending::{
    Change, Pending, Refusal, GIVE_UP_AFTER, HIDING, MAX_ATTEMPTS, REFUSED_ATTEMPTS,
};
use crate::rules::{Action as RuleAction, Field as RuleField, Op as RuleOp, Rule};
use crate::search::Query;
use crate::signature::{Accent, Logo, Signature, Template};
use crate::smtp::{Draft, OutgoingFile, Ready};

mod mailbox;
pub use mailbox::{ListSettings, Quota, RoleChoice, SwipeAction};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("unknown account kind in database: {0}")]
    UnknownKind(String),
    /// The database was written by a newer Piuma: opening it here could
    /// lose what that version keeps.
    #[error("this data was written by a newer version of Piuma (schema {found}, this one knows {known}); update Piuma to open it")]
    TooNew { found: usize, known: usize },
    /// What this device keeps of the sync space can't be read: never taken
    /// for an empty state, which would trust whatever comes next.
    #[error("this device's sync state is damaged: {0}")]
    SpaceState(String),
    /// Not enough free room on the disk to write the database anew:
    /// [need] bytes, [free] free.
    #[error("not enough free room on the disk: {need} bytes needed, {free} free")]
    NoRoom { need: u64, free: u64 },
    /// An account can't be removed while mail written in it hasn't gone:
    /// [outbox] messages and [drafts] waiting on this device.
    #[error("the account still has unsent mail ({outbox} in the outbox, {drafts} drafts on this device)")]
    Unsent { outbox: u32, drafts: u32 },
    /// A thread asked for a database connection it already holds: waiting
    /// would hang it for good, so the app refuses instead.
    #[error("the database was asked for again by the thread that holds it")]
    HeldHere,
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// Migrations in order. Never edit one: add a new one instead.
/// SQL for a snoozed message `m` (its `snooze` row `s`) waiting for a
/// reply that came: a message in its thread from someone else, newer than
/// the snooze, outside Snoozed, Sent and Drafts.
const REPLIED: &str = "(s.unless_reply IS NOT NULL AND EXISTS (
    SELECT 1 FROM message r
    WHERE r.account = m.account AND r.thread = m.thread AND r.received_at > s.unless_reply
      AND r.folder NOT IN ('snoozed', 'sent', 'drafts')
      AND lower(r.from_email) NOT IN (SELECT lower(email) FROM account WHERE id = m.account)))";

/// Keeps a message's labels, for a message that is here.
const LABELS_KEEP: &str = "INSERT INTO message_labels (account, mailbox, uid, labels)
     SELECT ?1, ?2, ?3, ?4 FROM message WHERE account = ?1 AND mailbox = ?2 AND uid = ?3
     ON CONFLICT (account, mailbox, uid) DO UPDATE SET labels = excluded.labels";

/// A message without labels has no row.
const LABELS_DROP: &str =
    "DELETE FROM message_labels WHERE account = ?1 AND mailbox = ?2 AND uid = ?3";

/// The setting with the recent searches, one per line.
const RECENT_SEARCHES: &str = "search.recent";

/// How many recent searches are kept.
pub const RECENT_SEARCHES_KEPT: usize = 5;

/// SQL for a message `m` written by a person: not a newsletter, not sent
/// or a draft, not from the person, and either from someone they wrote to
/// or in a conversation they replied to (unless it is list mail or from a
/// no-reply or bounce address), or neither list, bulk nor automatic mail
/// nor from a machine-looking address ([`machine_address`]), with no Vault
/// card unless a person forwarded it. A sender the person moved to People or Notifications
/// stays where they put it.
pub(crate) const PEOPLE: &str = "(m.newsletter = 0 AND m.from_email != ''
    AND m.folder NOT IN ('sent', 'drafts', 'newsletters')
    AND lower(m.from_email) NOT IN (SELECT lower(email) FROM account)
    AND COALESCE((SELECT s.people FROM sender_side s WHERE s.email = lower(m.from_email)),
    NOT automatic_content(m.from_name, m.subject, EXISTS (SELECT 1 FROM attachment a
        WHERE a.account = m.account AND a.mailbox = m.mailbox AND a.uid = m.uid
          AND lower(a.mime) = 'message/rfc822')) AND (EXISTS (SELECT 1 FROM written_to w WHERE w.email = lower(m.from_email))
    OR (m.unsubscribe = '' AND m.thread <> '' AND NOT no_reply_address(m.from_email)
        AND EXISTS (SELECT 1 FROM message s
            WHERE s.account = m.account AND s.thread = m.thread AND s.folder = 'sent'))
    OR (m.unsubscribe = '' AND m.bulk = 0 AND NOT machine_address(m.from_email)
        AND (forwarded(m.subject) OR NOT EXISTS (SELECT 1 FROM vault_card v
            WHERE v.account = m.account AND v.mailbox = m.mailbox AND v.uid = m.uid))))))";

/// Leaves out the messages `m` of an account being removed: they go a
/// few thousand at a time (`Store::maintain`), and leave the lists at once.
pub(crate) const LIVE: &str = " AND m.account NOT IN (SELECT account FROM account_removal)";

/// The SQL that keeps what a [`ListFilter`] keeps of a list of messages `m`.
fn section_sql(filter: impl Into<ListFilter>) -> String {
    let filter = filter.into();
    let section = match filter.section {
        Section::All => LIVE.to_owned(),
        Section::People => format!("{LIVE} AND {PEOPLE}"),
        Section::Notifications => format!("{LIVE} AND NOT {PEOPLE}"),
    };
    match (filter.unread, filter.flat) {
        (true, false) => section + UNREAD_IN_THREAD,
        (true, true) => section + " AND (m.flags & 1) = 0",
        _ => section,
    }
}

/// Keeps one row per conversation, its newest message, or with `flat`
/// every message.
fn newest_sql(filter: &ListFilter) -> &'static str {
    if filter.flat {
        "1"
    } else {
        NEWEST_IN_THREAD
    }
}

/// Rows as the list shows them: with `flat`, each message on its own.
fn as_listed(filter: &ListFilter, mut rows: Vec<Conversation>) -> Vec<Conversation> {
    if filter.flat {
        for c in &mut rows {
            c.thread.clear();
            c.messages = 1;
        }
    }
    rows
}

/// Keeps conversations with an unread message in the folder of `m`.
const UNREAD_IN_THREAD: &str = " AND EXISTS (SELECT 1 FROM message u
    WHERE u.account = m.account AND u.thread = m.thread AND u.folder = m.folder
      AND u.hidden = 0 AND (u.flags & 1) = 0)";

/// An indexed anti-join before pagination; never merges copies within
/// one account. Candidate eligibility is identical to the outer list.
fn cross_account_sql(within: &Within, section: &str, filter: &ListFilter) -> String {
    if within.account().is_some() {
        return String::new();
    }
    let newest = newest_sql(filter).replace("m.", "d.");
    // Group/address SQL contains quoted user addresses; change only SQL
    // identifiers, never a substring of an address such as team.example.
    let section = section
        .split('\'')
        .enumerate()
        .map(|(i, part)| {
            if i % 2 == 0 {
                part.replace("m.", "d.")
            } else {
                part.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("'");
    format!(
        " AND (m.message_id = '' OR NOT EXISTS (
        SELECT 1 FROM message d WHERE d.message_id = m.message_id
          AND d.folder = m.folder AND d.hidden = 0 AND d.account < m.account
          AND {newest}{section}))"
    )
}

/// Keeps who the person wrote to, from the Sent message `?1`/`?2`/`?3` (an
/// account, a mailbox and a uid), found by its key: the senders the inbox
/// always counts as people. Run for each stored message, so it never walks
/// the whole Sent folder (the mail kept before is read by the `written_to`
/// job of `Store::maintain`).
/// The address books' addresses, to match what is typed against: each
/// card's preferred address first, read in index order.
const CONTACTS_TO_SUGGEST: &str = "SELECT e.email, c.name, c.org, e.label FROM contact_email e
     JOIN contact_card c ON c.id = e.card
     ORDER BY e.pref DESC, e.card";

/// The photo of the contact with an address, the preferred one first.
const CONTACT_PHOTO: &str =
    "SELECT c.photo FROM contact_email e JOIN contact_card c ON c.id = e.card
     WHERE e.email = lower(?1) AND c.photo IS NOT NULL
     ORDER BY e.pref DESC, e.card LIMIT 1";

const NOTE_WRITTEN_TO_ONE: &str = "WITH RECURSIVE split(account, rest, email) AS (
        SELECT account, recipients || ' ', '' FROM message
        WHERE account = ?1 AND mailbox = ?2 AND uid = ?3
          AND folder = 'sent' AND recipients <> ''
        UNION ALL
        SELECT account, substr(rest, instr(rest, ' ') + 1), substr(rest, 1, instr(rest, ' ') - 1)
        FROM split WHERE rest <> '')
    INSERT OR IGNORE INTO written_to (account, email)
    SELECT account, lower(email) FROM split WHERE email <> ''";

/// The correspondents whose address, whole name or a word of it starts
/// with `?1` (`?2` is `?1` followed by the last character there is) in any
/// account not being removed, each once with its times in all of those
/// accounts (the name may be known in one, the Sent mail in another):
/// those written to first, the newest first, then those who wrote, the
/// newest first. It reads the keys that match, never the mail; the caller
/// reads as many as it needs.
const CORRESPONDENTS_TYPED: &str = "WITH matched(email) AS (
         SELECT DISTINCT k.email FROM correspondent_key k
         WHERE k.key >= ?1 AND k.key < ?2
           AND k.account NOT IN (SELECT account FROM account_removal))
     SELECT c.email, MAX(c.last_to) AS newest_to, MAX(c.last_from) AS newest_from
     FROM matched m JOIN correspondent c ON c.email = m.email
     WHERE c.account NOT IN (SELECT account FROM account_removal)
     GROUP BY c.email
     ORDER BY newest_to DESC, newest_from DESC, c.email";

/// The name `?1`, an address in lower case, gave in their newest message
/// with one, in any account not being removed; empty when none.
const CORRESPONDENT_NAME: &str = "SELECT name FROM correspondent
     WHERE email = ?1 AND name <> '' AND account NOT IN (SELECT account FROM account_removal)
     ORDER BY last_from DESC LIMIT 1";

/// When `?1`, an address in lower case, was last written to and last wrote
/// in any account not being removed; 0 never.
const CORRESPONDENT_TIMES: &str =
    "SELECT COALESCE(MAX(last_to), 0), COALESCE(MAX(last_from), 0) FROM correspondent
     WHERE email = ?1 AND account NOT IN (SELECT account FROM account_removal)";

/// Whether `?1` wrote a message that counts as a person's ([`PEOPLE`]):
/// what a correspondent never written to must have to be suggested. It
/// reads that sender's mail alone, on its index.
fn correspondent_is_person() -> String {
    format!(
        "SELECT EXISTS (SELECT 1 FROM message m
            WHERE lower(m.from_email) = ?1 AND m.hidden = 0 AND {PEOPLE}{LIVE})"
    )
}

/// The newest message `?1` wrote in account `?2` that counts for
/// `correspondent.last_from` (see [`Seen::sender`]); with `?3` 1, the
/// newest with a name.
const CORRESPONDENT_LAST_FROM: &str =
    "SELECT from_name, max(received_at, 1) FROM message INDEXED BY message_by_sender
     WHERE lower(from_email) = ?1 AND account = ?2 AND hidden = 0 AND newsletter = 0
       AND folder NOT IN ('sent', 'drafts', 'newsletters') AND (?3 = 0 OR from_name <> '')
     ORDER BY received_at DESC LIMIT 1";

/// Rows of `correspondent_change` one call of [`note_correspondents`]
/// reads.
const CORRESPONDENT_CHANGES: i64 = 5_000;

/// A message as `correspondent` reads it: one that came (or changed) or,
/// with `gone`, one that went (as it was).
struct Seen {
    account: i64,
    folder: String,
    newsletter: bool,
    from_email: String,
    from_name: String,
    recipients: String,
    at: i64,
    gone: bool,
}

impl Seen {
    fn read(r: &rusqlite::Row<'_>, gone: bool) -> rusqlite::Result<Self> {
        Ok(Seen {
            account: r.get(0)?,
            folder: r.get(1)?,
            newsletter: r.get::<_, i64>(2)? != 0,
            from_email: r.get(3)?,
            from_name: r.get(4)?,
            recipients: r.get(5)?,
            // 0 is "never" in `correspondent`: mail with no date counts
            // as the oldest there is.
            at: r.get::<_, i64>(6)?.max(1),
            gone,
        })
    }

    /// Who wrote it, in lower case, when it counts as written to the
    /// person: not Sent mail, a draft or a newsletter. Whether the sender
    /// is a person is asked as a suggestion is made
    /// ([`correspondent_is_person`]), since it changes with what the person
    /// does.
    fn sender(&self) -> Option<String> {
        let counts = !self.newsletter
            && !self.from_email.is_empty()
            && !matches!(self.folder.as_str(), "sent" | "drafts" | "newsletters");
        counts.then(|| self.from_email.to_ascii_lowercase())
    }

    /// Who it was written to, in lower case: the recipients of Sent mail.
    fn written_to(&self) -> Vec<String> {
        if self.folder != "sent" {
            return Vec::new();
        }
        self.recipients
            .split_whitespace()
            .map(str::to_ascii_lowercase)
            .collect()
    }
}

/// What a correspondent is found by: the address, the whole name and each
/// word of it (split as [`Store::suggest_recipients`] splits), in lower
/// case. The address is kept in ASCII lower case, as SQL's `lower()` makes
/// it, and is also found by its Unicode lower case, which is how what is
/// typed is read.
fn correspondent_keys(email: &str, name: &str) -> Vec<String> {
    let mut keys = vec![email.to_owned(), email.to_lowercase()];
    let name = name.to_lowercase();
    if !name.trim().is_empty() {
        keys.extend(
            name.split(|c: char| c.is_whitespace() || c == '.' || c == '-')
                .filter(|w| !w.is_empty())
                .map(str::to_owned),
        );
        keys.push(name);
    }
    keys.sort();
    keys.dedup();
    keys
}

/// Brings `correspondent` up to date with messages that came or went:
/// those that came only move the times forward; for those that went, the
/// times are read again from the mail kept (the sender's on its index,
/// one pass over an account's Sent mail for its recipients).
fn note_seen(conn: &Connection, seen: &[Seen]) -> Result<()> {
    let mut wrote = conn.prepare_cached(
        "INSERT INTO correspondent (email, account, name, last_from) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (email, account) DO UPDATE SET
            name = CASE WHEN excluded.name <> ''
                         AND (excluded.last_from >= last_from OR name = '')
                        THEN excluded.name ELSE name END,
            last_from = max(last_from, excluded.last_from)",
    )?;
    let mut written = conn.prepare_cached(
        "INSERT INTO correspondent (email, account, last_to) VALUES (?1, ?2, ?3)
         ON CONFLICT (email, account) DO UPDATE SET last_to = max(last_to, excluded.last_to)",
    )?;
    let mut address_key = conn.prepare_cached(
        "INSERT OR IGNORE INTO correspondent_key (key, email, account) VALUES (?1, ?2, ?3)",
    )?;
    let mut address_keys = |email: &str, account: i64| -> Result<()> {
        for key in correspondent_keys(email, "") {
            address_key.execute(params![key, email, account])?;
        }
        Ok(())
    };
    // Whose name may have changed, and whose times are read again.
    let mut rekey: HashSet<(String, i64)> = HashSet::new();
    let mut from_gone: HashSet<(String, i64)> = HashSet::new();
    let mut to_gone: HashMap<i64, HashSet<String>> = HashMap::new();
    for s in seen {
        if s.gone {
            if let Some(email) = s.sender() {
                from_gone.insert((email, s.account));
            }
            for email in s.written_to() {
                to_gone.entry(s.account).or_default().insert(email);
            }
            continue;
        }
        if let Some(email) = s.sender() {
            wrote.execute(params![email, s.account, s.from_name, s.at])?;
            rekey.insert((email, s.account));
        }
        for email in s.written_to() {
            written.execute(params![email, s.account, s.at])?;
            address_keys(&email, s.account)?;
        }
    }
    let mut last_from = conn.prepare_cached(CORRESPONDENT_LAST_FROM)?;
    let mut set_from = conn.prepare_cached(
        "INSERT INTO correspondent (email, account, name, last_from) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (email, account) DO UPDATE SET
            name = excluded.name, last_from = excluded.last_from",
    )?;
    let mut set_to = conn.prepare_cached(
        "INSERT INTO correspondent (email, account, last_to) VALUES (?1, ?2, ?3)
         ON CONFLICT (email, account) DO UPDATE SET last_to = excluded.last_to",
    )?;
    let mut forget = conn.prepare_cached(
        "DELETE FROM correspondent
         WHERE email = ?1 AND account = ?2 AND last_to = 0 AND last_from = 0",
    )?;
    for (email, account) in &from_gone {
        let at: i64 = last_from
            .query_row(params![email, account, 0], |r| r.get(1))
            .optional()?
            .unwrap_or(0);
        let name: String = last_from
            .query_row(params![email, account, 1], |r| r.get(0))
            .optional()?
            .unwrap_or_default();
        set_from.execute(params![email, account, name, at])?;
        forget.execute(params![email, account])?;
        rekey.insert((email.clone(), *account));
    }
    for (account, emails) in &to_gone {
        let mut newest: HashMap<&str, i64> = HashMap::new();
        let mut stmt = conn.prepare_cached(
            "SELECT recipients, received_at FROM message
             WHERE folder = 'sent' AND account = ?1 AND hidden = 0",
        )?;
        let rows = stmt.query_map([account], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?;
        for row in rows {
            let (recipients, at) = row?;
            for email in recipients.split_whitespace() {
                if let Some(email) = emails.get(email.to_ascii_lowercase().as_str()) {
                    let to = newest.entry(email.as_str()).or_default();
                    *to = (*to).max(at.max(1));
                }
            }
        }
        for email in emails {
            let at = newest.get(email.as_str()).copied().unwrap_or(0);
            set_to.execute(params![email, account, at])?;
            address_keys(email, *account)?;
            forget.execute(params![email, account])?;
        }
    }
    let mut name_of =
        conn.prepare_cached("SELECT name FROM correspondent WHERE email = ?1 AND account = ?2")?;
    let mut unkey =
        conn.prepare_cached("DELETE FROM correspondent_key WHERE email = ?1 AND account = ?2")?;
    let mut key = conn.prepare_cached(
        "INSERT OR IGNORE INTO correspondent_key (key, email, account) VALUES (?1, ?2, ?3)",
    )?;
    for (email, account) in &rekey {
        let Some(name) = name_of
            .query_row(params![email, account], |r| r.get::<_, String>(0))
            .optional()?
        else {
            continue;
        };
        unkey.execute(params![email, account])?;
        for k in correspondent_keys(email, &name) {
            key.execute(params![k, email, account])?;
        }
    }
    Ok(())
}

/// Brings `correspondent` up to date with up to [`CORRESPONDENT_CHANGES`]
/// of the changes waiting; true when more are left. Changes of an account
/// gone or being removed are dropped.
fn note_correspondents(conn: &Connection) -> Result<bool> {
    let (seen, last, read) = {
        let live: HashSet<i64> = conn
            .prepare_cached(
                "SELECT id FROM account
                 WHERE id NOT IN (SELECT account FROM account_removal)",
            )?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut stmt = conn.prepare_cached(
            "SELECT account, folder, newsletter, from_email, from_name, recipients,
                    received_at, gone, id
             FROM correspondent_change ORDER BY id LIMIT ?1",
        )?;
        let mut rows = stmt.query([CORRESPONDENT_CHANGES])?;
        let (mut seen, mut last, mut read) = (Vec::new(), 0i64, 0i64);
        while let Some(r) = rows.next()? {
            let s = Seen::read(r, r.get::<_, i64>(7)? != 0)?;
            last = r.get(8)?;
            read += 1;
            if live.contains(&s.account) {
                seen.push(s);
            }
        }
        (seen, last, read)
    };
    if read == 0 {
        return Ok(false);
    }
    note_seen(conn, &seen)?;
    conn.execute("DELETE FROM correspondent_change WHERE id <= ?1", [last])?;
    Ok(read == CORRESPONDENT_CHANGES)
}

/// Keeps an address a list takes leave requests at.
const NOTE_LIST_MAILTO: &str = "INSERT OR IGNORE INTO list_mailto (email) VALUES (?1)";

/// The address of a `mailto:` unsubscribe link, in lower case; None for
/// any other link.
fn list_mailto(unsubscribe: &str) -> Option<String> {
    // Anywhere in the value, as kept by older versions too: `<mailto:…>`.
    let at = unsubscribe.to_ascii_lowercase().find("mailto:")?;
    let link: String = unsubscribe[at + "mailto:".len()..]
        .chars()
        .take_while(|c| !matches!(c, '<' | '>' | ',' | '"') && !c.is_whitespace())
        .collect();
    crate::newsletter::mailto(&format!("mailto:{link}")).map(|m| m.to.trim().to_lowercase())
}

const MIGRATIONS: &[&str] = &[
    r#"
    CREATE TABLE account (
        id          INTEGER PRIMARY KEY,
        name        TEXT NOT NULL,
        email       TEXT NOT NULL UNIQUE,
        color       TEXT NOT NULL,
        kind        TEXT NOT NULL,
        imap_host   TEXT,
        imap_port   INTEGER,
        smtp_host   TEXT,
        smtp_port   INTEGER,
        jmap_url    TEXT
    );
    CREATE TABLE message (
        account     INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        mailbox     TEXT NOT NULL,
        uid         INTEGER NOT NULL,
        from_name   TEXT NOT NULL,
        from_email  TEXT NOT NULL,
        subject     TEXT NOT NULL,
        preview     TEXT NOT NULL,
        received_at INTEGER NOT NULL,
        flags       INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (account, mailbox, uid)
    );
    CREATE INDEX message_by_date ON message(mailbox, received_at DESC);
"#,
    r#"
    CREATE TABLE mailbox (
        account        INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        name           TEXT NOT NULL,
        uid_validity   INTEGER NOT NULL,
        highest_modseq INTEGER,
        PRIMARY KEY (account, name)
    );
    CREATE TABLE message_body (
        account     INTEGER NOT NULL,
        mailbox     TEXT NOT NULL,
        uid         INTEGER NOT NULL,
        text        TEXT NOT NULL,
        PRIMARY KEY (account, mailbox, uid),
        FOREIGN KEY (account, mailbox, uid) REFERENCES message(account, mailbox, uid) ON DELETE CASCADE
    );
"#,
    r#"
    -- Covers the whole ORDER BY of the unified inbox, so paging needs no sort.
    DROP INDEX message_by_date;
    CREATE INDEX message_by_date ON message(mailbox, received_at DESC, account, uid DESC);
"#,
    r#"
    ALTER TABLE account ADD COLUMN imap_security TEXT;
    ALTER TABLE account ADD COLUMN smtp_security TEXT;
    ALTER TABLE account ADD COLUMN username TEXT;
"#,
    r#"
    ALTER TABLE account ADD COLUMN sender_name TEXT NOT NULL DEFAULT '';
"#,
    r#"
    -- Headers for replies, and rows hidden while an action can be undone.
    ALTER TABLE message ADD COLUMN message_id TEXT NOT NULL DEFAULT '';
    ALTER TABLE message ADD COLUMN refs TEXT NOT NULL DEFAULT '';
    ALTER TABLE message ADD COLUMN reply_to TEXT NOT NULL DEFAULT '';
    ALTER TABLE message ADD COLUMN hidden INTEGER NOT NULL DEFAULT 0;
    DROP INDEX message_by_date;
    CREATE INDEX message_by_date ON message(mailbox, hidden, received_at DESC, account, uid DESC);
"#,
    r#"
    -- Full-text search. One row per message, keyed by the message's rowid
    -- and kept in step by triggers. VACUUM can renumber rowids: run
    -- Store::rebuild_search_index after one.
    CREATE VIRTUAL TABLE message_fts USING fts5(
        subject, sender, preview, body,
        tokenize = 'unicode61 remove_diacritics 2',
        prefix = '2 3'
    );
    CREATE TRIGGER message_fts_insert AFTER INSERT ON message BEGIN
        INSERT INTO message_fts (rowid, subject, sender, preview, body)
        VALUES (new.rowid, new.subject, new.from_name || ' ' || new.from_email, new.preview,
                COALESCE((SELECT text FROM message_body
                          WHERE account = new.account AND mailbox = new.mailbox AND uid = new.uid), ''));
    END;
    CREATE TRIGGER message_fts_delete AFTER DELETE ON message BEGIN
        DELETE FROM message_fts WHERE rowid = old.rowid;
    END;
    CREATE TRIGGER message_fts_update AFTER UPDATE OF subject, from_name, from_email, preview ON message BEGIN
        UPDATE message_fts
        SET subject = new.subject, sender = new.from_name || ' ' || new.from_email, preview = new.preview
        WHERE rowid = new.rowid;
    END;
    CREATE TRIGGER message_fts_body AFTER INSERT ON message_body BEGIN
        UPDATE message_fts SET body = new.text
        WHERE rowid = (SELECT rowid FROM message
                       WHERE account = new.account AND mailbox = new.mailbox AND uid = new.uid);
    END;
    INSERT INTO message_fts (rowid, subject, sender, preview, body)
    SELECT m.rowid, m.subject, m.from_name || ' ' || m.from_email, m.preview, COALESCE(b.text, '')
    FROM message m LEFT JOIN message_body b USING (account, mailbox, uid);
"#,
    r#"
    -- Reading HTML safely. format: 0 = cached before HTML was kept (fetch
    -- again), 1 = plain text only, 2 = has HTML.
    ALTER TABLE message_body ADD COLUMN html TEXT;
    ALTER TABLE message_body ADD COLUMN format INTEGER NOT NULL DEFAULT 0;
    -- Senders whose remote images always load.
    CREATE TABLE trusted_sender (
        email    TEXT PRIMARY KEY COLLATE NOCASE,
        added_at INTEGER NOT NULL
    );
    CREATE TABLE setting (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );
    -- What was stopped in each message, the first time it was read. Kept
    -- when the message goes, so the 30-day totals stay true.
    CREATE TABLE privacy_log (
        account  INTEGER NOT NULL,
        mailbox  TEXT NOT NULL,
        uid      INTEGER NOT NULL,
        read_at  INTEGER NOT NULL,
        trackers INTEGER NOT NULL,
        links    INTEGER NOT NULL,
        PRIMARY KEY (account, mailbox, uid)
    );
"#,
    r#"
    -- The parts of what was stopped, for the 30-day totals.
    ALTER TABLE privacy_log ADD COLUMN pixels INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE privacy_log ADD COLUMN suspicious INTEGER NOT NULL DEFAULT 0;
"#,
    r#"
    -- Files attached to a message: what they are, not their content, which
    -- is fetched from the server when the person opens one.
    CREATE TABLE attachment (
        account  INTEGER NOT NULL,
        mailbox  TEXT NOT NULL,
        uid      INTEGER NOT NULL,
        part     INTEGER NOT NULL,
        name     TEXT NOT NULL,
        mime     TEXT NOT NULL,
        size     INTEGER NOT NULL,
        PRIMARY KEY (account, mailbox, uid, part),
        FOREIGN KEY (account, mailbox, uid) REFERENCES message(account, mailbox, uid) ON DELETE CASCADE
    );
    -- Bodies cached before attachments were listed: fetch them again.
    UPDATE message_body SET format = 0;
"#,
    r#"
    -- Which server folder of each account has which job, and the job of
    -- each message's folder, so a unified list reads one index.
    CREATE TABLE folder_role (
        account INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        role    TEXT NOT NULL,
        mailbox TEXT NOT NULL,
        PRIMARY KEY (account, role)
    );
    ALTER TABLE message ADD COLUMN folder TEXT NOT NULL DEFAULT '';
    ALTER TABLE message ADD COLUMN to_list TEXT NOT NULL DEFAULT '';
    UPDATE message SET folder = 'inbox' WHERE mailbox = 'INBOX';
    CREATE INDEX message_by_folder ON message(folder, received_at DESC, account, uid DESC);
"#,
    r#"
    -- Conversations: every message carries the Message-ID of the first
    -- message of its thread (the first References entry), so a thread is
    -- one index lookup, across folders.
    ALTER TABLE message ADD COLUMN thread TEXT NOT NULL DEFAULT '';
    UPDATE message SET thread = CASE
        WHEN refs <> '' THEN substr(refs, 1, instr(refs || ' ', ' ') - 1)
        WHEN message_id <> '' THEN message_id
        ELSE account || '/' || mailbox || '/' || uid END;
    CREATE INDEX message_by_id ON message(account, message_id);
    CREATE INDEX message_by_thread ON message(account, thread, folder, received_at DESC);
    -- A reply that only had In-Reply-To joins its parent's thread.
    UPDATE message SET thread = (
        SELECT p.thread FROM message p
        WHERE p.account = message.account AND p.message_id = message.thread
          AND p.thread <> message.thread LIMIT 1)
    WHERE EXISTS (
        SELECT 1 FROM message p
        WHERE p.account = message.account AND p.message_id = message.thread
          AND p.thread <> message.thread);
"#,
    r#"
    -- Signatures, each belonging to one account. At most one per account is
    -- for new emails and one for replies and forwards.
    CREATE TABLE signature (
        id          INTEGER PRIMARY KEY,
        account     INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        label       TEXT NOT NULL,
        template    TEXT NOT NULL,
        name        TEXT NOT NULL DEFAULT '',
        role        TEXT NOT NULL DEFAULT '',
        company     TEXT NOT NULL DEFAULT '',
        phone       TEXT NOT NULL DEFAULT '',
        website     TEXT NOT NULL DEFAULT '',
        accent      TEXT NOT NULL DEFAULT 'blue',
        logo_mime   TEXT,
        logo        BLOB,
        for_new     INTEGER NOT NULL DEFAULT 0,
        for_replies INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX signature_by_account ON signature(account);
"#,
    r#"
    -- JMAP names messages with strings, not numbers: each one gets a local
    -- number per folder, never reused, so the rest of the cache is the same
    -- for every kind of account.
    CREATE TABLE jmap_email (
        account  INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        mailbox  TEXT NOT NULL,
        uid      INTEGER NOT NULL,
        email_id TEXT NOT NULL,
        PRIMARY KEY (account, mailbox, uid),
        UNIQUE (account, mailbox, email_id)
    );
    CREATE TABLE jmap_mailbox (
        account  INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        mailbox  TEXT NOT NULL,
        next_uid INTEGER NOT NULL,
        PRIMARY KEY (account, mailbox)
    );
"#,
    r#"
    -- Changes made while the server could not be reached, sent when the
    -- connection is back.
    CREATE TABLE pending_change (
        id       INTEGER PRIMARY KEY,
        account  INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        mailbox  TEXT NOT NULL,
        uid      INTEGER NOT NULL,
        change   TEXT NOT NULL,
        attempts INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX pending_by_account ON pending_change(account, id);
"#,
    r#"
    -- Each account's own folders, in the server's tree order, and where a
    -- move while offline goes.
    CREATE TABLE account_folder (
        account    INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        mailbox    TEXT NOT NULL,
        name       TEXT NOT NULL,
        depth      INTEGER NOT NULL,
        position   INTEGER NOT NULL,
        selectable INTEGER NOT NULL,
        unread     INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (account, mailbox)
    );
    ALTER TABLE pending_change ADD COLUMN target TEXT NOT NULL DEFAULT '';
"#,
    r#"
    -- Mail sent while offline: what was written, to reopen it, and the
    -- message as built, to send it as it was.
    CREATE TABLE outbox (
        id          INTEGER PRIMARY KEY,
        account     INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        from_name   TEXT NOT NULL,
        from_email  TEXT NOT NULL,
        to_list     TEXT NOT NULL,
        cc_list     TEXT NOT NULL,
        bcc_list    TEXT NOT NULL,
        subject     TEXT NOT NULL,
        body        TEXT NOT NULL,
        in_reply_to TEXT,
        refs        TEXT NOT NULL,
        signature   INTEGER,
        message_id  TEXT NOT NULL,
        mail_from   TEXT NOT NULL,
        recipients  TEXT NOT NULL,
        raw         BLOB NOT NULL,
        saved_mailbox TEXT,
        saved_uid   INTEGER,
        queued_at   INTEGER NOT NULL,
        error       TEXT
    );
    CREATE TABLE outbox_file (
        outbox   INTEGER NOT NULL REFERENCES outbox(id) ON DELETE CASCADE,
        position INTEGER NOT NULL,
        name     TEXT NOT NULL,
        mime     TEXT NOT NULL,
        data     BLOB NOT NULL,
        PRIMARY KEY (outbox, position)
    );
"#,
    r#"
    -- Newsletters: what the list headers said, and whether they were read
    -- (mail cached before this had them left out). `words` is known once
    -- the body is, for the reading time.
    ALTER TABLE message ADD COLUMN newsletter INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE message ADD COLUMN unsubscribe TEXT NOT NULL DEFAULT '';
    ALTER TABLE message ADD COLUMN one_click INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE message ADD COLUMN list_checked INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE message ADD COLUMN words INTEGER NOT NULL DEFAULT 0;
    -- Senders whose inbox mail the person moved: 'inbox' or 'newsletters'.
    CREATE TABLE sender_zone (
        email TEXT PRIMARY KEY,
        zone  TEXT NOT NULL
    );
"#,
    r#"
    -- The Vault: the card a receipt, bill, parcel or booking makes, as
    -- JSON. `vault_checked`: the message was looked at (mail cached
    -- before this is looked at a round at a time).
    ALTER TABLE message ADD COLUMN vault_checked INTEGER NOT NULL DEFAULT 0;
    CREATE TABLE vault_card (
        account INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        mailbox TEXT NOT NULL,
        uid     INTEGER NOT NULL,
        key     TEXT NOT NULL,
        data    TEXT NOT NULL,
        PRIMARY KEY (account, mailbox, uid)
    );
    CREATE TRIGGER vault_card_gone AFTER DELETE ON message BEGIN
        DELETE FROM vault_card
        WHERE account = old.account AND mailbox = old.mailbox AND uid = old.uid;
    END;
    -- Bills the person marked paid, by card key, which outlives a move.
    CREATE TABLE vault_paid (
        key     TEXT PRIMARY KEY,
        paid_at INTEGER NOT NULL
    );
"#,
    r#"
    -- Files listed from the server's outline of a message (BODYSTRUCTURE),
    -- before its body is here: `section` is the part's number there and
    -- `encoding` how it travels, so it can be fetched alone.
    -- `files_checked`: the message's files are listed.
    ALTER TABLE attachment ADD COLUMN section TEXT;
    ALTER TABLE attachment ADD COLUMN encoding TEXT;
    ALTER TABLE message ADD COLUMN files_checked INTEGER NOT NULL DEFAULT 0;
    UPDATE message SET files_checked = 1 WHERE EXISTS (
        SELECT 1 FROM message_body b WHERE b.account = message.account
            AND b.mailbox = message.mailbox AND b.uid = message.uid AND b.format > 0);
    -- Small previews of attached pictures, by file name, which outlives
    -- the part numbers changing once the body is here.
    CREATE TABLE attachment_thumb (
        account INTEGER NOT NULL,
        mailbox TEXT NOT NULL,
        uid     INTEGER NOT NULL,
        name    TEXT NOT NULL,
        data    BLOB NOT NULL,
        PRIMARY KEY (account, mailbox, uid, name),
        FOREIGN KEY (account, mailbox, uid) REFERENCES message(account, mailbox, uid) ON DELETE CASCADE
    );
"#,
    r#"
    -- Snoozed mail: when it comes back, as the server's keyword says
    -- (`snooze_until`), and as this device asked, by Message-ID, for
    -- servers that keep no keywords and for JMAP.
    ALTER TABLE message ADD COLUMN snooze_until INTEGER;
    CREATE TABLE snooze (
        account    INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        message_id TEXT NOT NULL,
        until      INTEGER NOT NULL,
        PRIMARY KEY (account, message_id)
    );
"#,
    r#"
    -- Mail sent later: when it goes.
    ALTER TABLE outbox ADD COLUMN send_at INTEGER;
"#,
    r#"
    -- Senders whose new mail makes no notification.
    CREATE TABLE muted_sender (
        email TEXT PRIMARY KEY COLLATE NOCASE
    );
"#,
    r#"
    -- Rules that sort new inbox mail on this device.
    CREATE TABLE rule (
        id INTEGER PRIMARY KEY,
        account INTEGER REFERENCES account(id) ON DELETE CASCADE,
        field TEXT NOT NULL,
        op TEXT NOT NULL,
        value TEXT NOT NULL,
        action TEXT NOT NULL,
        target TEXT NOT NULL DEFAULT '',
        enabled INTEGER NOT NULL DEFAULT 1,
        created_at INTEGER NOT NULL,
        last_run INTEGER,
        matched INTEGER NOT NULL DEFAULT 0
    );
"#,
    r#"
    -- Invites: the calendar part a message carries, and how they were
    -- answered here. Bodies of the last 60 days are fetched again, so the
    -- invites among them show.
    ALTER TABLE message_body ADD COLUMN calendar TEXT;
    UPDATE message_body SET format = 0 WHERE EXISTS (
        SELECT 1 FROM message m WHERE m.account = message_body.account
            AND m.mailbox = message_body.mailbox AND m.uid = message_body.uid
            AND m.received_at > CAST(strftime('%s', 'now') AS INTEGER) - 60 * 86400);
    CREATE TABLE invite_answer (
        account  INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        event    TEXT NOT NULL,
        answer   TEXT NOT NULL,
        sequence INTEGER NOT NULL,
        at       INTEGER NOT NULL,
        PRIMARY KEY (account, event)
    );
"#,
    r#"
    -- Calendars connected in Settings: where they are, which calendars
    -- they hold, and their events for the weeks ahead, to tell when you
    -- are busy. Passwords are in the system keychain.
    CREATE TABLE calendar_source (
        id       INTEGER PRIMARY KEY,
        kind     TEXT NOT NULL,
        name     TEXT NOT NULL,
        url      TEXT NOT NULL,
        username TEXT NOT NULL DEFAULT '',
        account  INTEGER REFERENCES account(id) ON DELETE SET NULL,
        synced   INTEGER
    );
    CREATE TABLE calendar (
        id           INTEGER PRIMARY KEY,
        source       INTEGER NOT NULL REFERENCES calendar_source(id) ON DELETE CASCADE,
        url          TEXT NOT NULL,
        name         TEXT NOT NULL,
        color        TEXT,
        read_only    INTEGER NOT NULL DEFAULT 0,
        availability INTEGER NOT NULL DEFAULT 1,
        UNIQUE (source, url)
    );
    CREATE TABLE calendar_event (
        calendar INTEGER NOT NULL REFERENCES calendar(id) ON DELETE CASCADE,
        uid      TEXT NOT NULL,
        start    INTEGER NOT NULL,
        end      INTEGER NOT NULL,
        all_day  INTEGER NOT NULL,
        floating INTEGER NOT NULL,
        summary  TEXT NOT NULL
    );
    CREATE INDEX calendar_event_start ON calendar_event (start);
"#,
    r#"
    -- Days found in a message's words and put in a calendar, by event uid.
    CREATE TABLE found_date (
        uid      TEXT PRIMARY KEY,
        calendar TEXT NOT NULL,
        added    INTEGER NOT NULL
    );
"#,
    r#"
    -- Vault notices already given: one of each kind per card.
    CREATE TABLE vault_notice (
        key  TEXT NOT NULL,
        tag  TEXT NOT NULL,
        at   INTEGER NOT NULL,
        PRIMARY KEY (key, tag)
    );
"#,
    r#"
    -- "If nobody replies": a snoozed message also comes back as soon as
    -- someone else writes in its thread after this time.
    ALTER TABLE snooze ADD COLUMN unless_reply INTEGER;
"#,
    r#"
    -- Senders whose new mail goes straight to Trash.
    CREATE TABLE blocked_sender (
        email TEXT PRIMARY KEY COLLATE NOCASE
    );
"#,
    r#"
    -- Pictures inside messages (`cid:`), kept with their body. Bodies
    -- cached before, that show some, are fetched again.
    CREATE TABLE inline_image (
        account INTEGER NOT NULL,
        mailbox TEXT NOT NULL,
        uid     INTEGER NOT NULL,
        cid     TEXT NOT NULL,
        mime    TEXT NOT NULL,
        data    BLOB NOT NULL,
        PRIMARY KEY (account, mailbox, uid, cid),
        FOREIGN KEY (account, mailbox, uid) REFERENCES message(account, mailbox, uid) ON DELETE CASCADE
    );
    UPDATE message_body SET format = 0 WHERE html LIKE '%cid:%';
"#,
    r#"
    -- Certified-mail (PEC) receipts, kept out of the inbox and gathered on
    -- the message they are about. Receipts cached before are fetched again.
    CREATE TABLE pec_receipt (
        account    INTEGER NOT NULL,
        mailbox    TEXT NOT NULL,
        uid        INTEGER NOT NULL,
        kind       TEXT NOT NULL,
        refers     TEXT NOT NULL,
        recipients TEXT NOT NULL,
        reason     TEXT NOT NULL,
        PRIMARY KEY (account, mailbox, uid),
        FOREIGN KEY (account, mailbox, uid) REFERENCES message(account, mailbox, uid) ON DELETE CASCADE
    );
    CREATE INDEX pec_receipt_refers ON pec_receipt (account, refers);
    DELETE FROM message
     WHERE mailbox = 'INBOX' AND lower(from_email) LIKE 'posta-certificata@%'
       AND (upper(subject) LIKE 'ACCETTAZIONE:%' OR upper(subject) LIKE 'CONSEGNA:%'
            OR upper(subject) LIKE 'PRESA IN CARICO:%' OR upper(subject) LIKE 'AVVISO DI %');
"#,
    r#"
    -- Drafts saved while the server could not be reached: the message as
    -- built, and the copy on the server it replaces, uploaded once the
    -- connection is back.
    CREATE TABLE draft_waiting (
        id              INTEGER PRIMARY KEY,
        account         INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        raw             BLOB NOT NULL,
        message_id      TEXT NOT NULL,
        earlier_account INTEGER,
        earlier_mailbox TEXT,
        earlier_uid     INTEGER,
        signature       TEXT,
        saved_at        INTEGER NOT NULL
    );
"#,
    r#"
    -- Templates the "/" of compose puts in a message: on this device, for
    -- every account. `used_at` lists the ones used last first.
    CREATE TABLE message_template (
        id      INTEGER PRIMARY KEY,
        name    TEXT NOT NULL,
        subject TEXT NOT NULL DEFAULT '',
        body    TEXT NOT NULL DEFAULT '',
        used_at INTEGER NOT NULL DEFAULT 0
    );
"#,
    r#"
    -- The account's server vouched for the domain in From (DKIM, SPF,
    -- DMARC). Bodies kept before stay unmarked.
    ALTER TABLE message_body ADD COLUMN verified INTEGER NOT NULL DEFAULT 0;
"#,
    r#"
    -- How many emails a folder holds on the server, for Rules & folders.
    ALTER TABLE account_folder ADD COLUMN total INTEGER NOT NULL DEFAULT 0;
"#,
    r#"
    -- Every address a message went to, lowercase and space separated, so
    -- replies go from the one written to. Inbox mail kept before has its
    -- headers read again, with the list headers.
    ALTER TABLE message ADD COLUMN recipients TEXT NOT NULL DEFAULT '';
    UPDATE message SET list_checked = 0 WHERE mailbox = 'INBOX';
    -- Other addresses an account sends from.
    CREATE TABLE account_alias (
        account INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        email   TEXT NOT NULL COLLATE NOCASE,
        PRIMARY KEY (account, email)
    );
    -- Groups of addresses from different accounts and domains. An address
    -- is in one group at most.
    CREATE TABLE address_group (
        id             INTEGER PRIMARY KEY,
        name           TEXT NOT NULL,
        color          TEXT NOT NULL,
        signature      INTEGER REFERENCES signature(id) ON DELETE SET NULL,
        send_from      TEXT NOT NULL DEFAULT '',
        separate_inbox INTEGER NOT NULL DEFAULT 1,
        notify         INTEGER NOT NULL DEFAULT 1,
        position       INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE group_address (
        grp      INTEGER NOT NULL REFERENCES address_group(id) ON DELETE CASCADE,
        account  INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        email    TEXT NOT NULL COLLATE NOCASE UNIQUE,
        position INTEGER NOT NULL DEFAULT 0
    );
"#,
    r#"
    -- Previews made before style sheets, invisible padding and the
    -- parser's "..." were left out: Store::clean_previews redoes them.
"#,
    r#"
    -- Who the person moved to which folder, for the rule Rules & folders
    -- suggests. Kept for 60 days.
    CREATE TABLE IF NOT EXISTS move_log (
        account INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        sender  TEXT NOT NULL COLLATE NOCASE,
        name    TEXT NOT NULL DEFAULT '',
        target  TEXT NOT NULL,
        at      INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS move_log_at ON move_log (at);
"#,
    r#"
    -- Sent mail the person stopped waiting on: Waiting leaves it out.
    CREATE TABLE IF NOT EXISTS waiting_done (
        account    INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        message_id TEXT NOT NULL,
        PRIMARY KEY (account, message_id)
    );
"#,
    r#"
    -- The order the person dragged an account's folders into, among their
    -- siblings; folders without one keep the server's order, after them.
    CREATE TABLE IF NOT EXISTS folder_order (
        account INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        mailbox TEXT NOT NULL,
        rank    INTEGER NOT NULL,
        PRIMARY KEY (account, mailbox)
    );
"#,
    r#"
    -- How often an .ics feed asks to be read again, as it says itself.
    -- Each device reads its feeds, so this stays out of the sync space.
    CREATE TABLE IF NOT EXISTS calendar_refresh (
        source INTEGER PRIMARY KEY REFERENCES calendar_source(id) ON DELETE CASCADE,
        every  INTEGER NOT NULL
    );
"#,
    r#"
    -- Labels (`LabelsToApprove`): colored words shared across accounts,
    -- kept on the server as keywords.
    CREATE TABLE IF NOT EXISTS label (
        id      INTEGER PRIMARY KEY,
        name    TEXT NOT NULL UNIQUE COLLATE NOCASE,
        color   TEXT NOT NULL,
        keyword TEXT NOT NULL UNIQUE,
        rank    INTEGER NOT NULL DEFAULT 0
    );
    -- A message's label keywords, lower case, space separated; gone with
    -- the message.
    CREATE TABLE IF NOT EXISTS message_labels (
        account INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        mailbox TEXT NOT NULL,
        uid     INTEGER NOT NULL,
        labels  TEXT NOT NULL,
        PRIMARY KEY (account, mailbox, uid)
    );
    CREATE TRIGGER IF NOT EXISTS message_labels_gone AFTER DELETE ON message
    BEGIN
        DELETE FROM message_labels
         WHERE account = old.account AND mailbox = old.mailbox AND uid = old.uid;
    END;
"#,
    r#"
    -- The Vault reads its mail again: refunds are no bills any more, and
    -- reminders about one bill share a card.
    UPDATE message SET vault_checked = 0;
"#,
    r#"
    -- Sender pictures (`PicturesToApprove`): a company's verified logo or
    -- website icon, per mail domain, as a square PNG; kind 'none' when
    -- there was nothing, so it isn't asked again too soon.
    CREATE TABLE IF NOT EXISTS sender_picture (
        domain     TEXT PRIMARY KEY,
        kind       TEXT NOT NULL,
        png        BLOB NOT NULL,
        fetched_at INTEGER NOT NULL
    );
"#,
    r#"
    -- Previews made before they followed the reader: they ran blocks
    -- together or kept raw HTML. Mail listed from now on is right at once.
    CREATE TABLE IF NOT EXISTS preview_stale (
        account INTEGER NOT NULL,
        mailbox TEXT NOT NULL,
        uid     INTEGER NOT NULL,
        PRIMARY KEY (account, mailbox, uid)
    );
    INSERT OR IGNORE INTO preview_stale (account, mailbox, uid)
        SELECT account, mailbox, uid FROM message;
    CREATE TRIGGER IF NOT EXISTS preview_stale_gone AFTER DELETE ON message
    BEGIN
        DELETE FROM preview_stale
         WHERE account = old.account AND mailbox = old.mailbox AND uid = old.uid;
    END;
"#,
    r#"
    -- Mail a rule moved to the Vault, by its Message-ID, which it keeps
    -- in the folder it lands in: it always makes a card.
    CREATE TABLE IF NOT EXISTS vault_pin (
        message_id TEXT PRIMARY KEY,
        pinned_at  INTEGER NOT NULL
    );
"#,
    r#"
    -- Previews made from a text part that carried the pictures'
    -- descriptions ("Focusrite Logo"): made again from the HTML.
    INSERT OR IGNORE INTO preview_stale (account, mailbox, uid)
        SELECT account, mailbox, uid FROM message;
"#,
    r#"
    -- The Vault reads its mail again: a payment that went through
    -- ("Payment Successful", "payment to …") is no bill to pay.
    UPDATE message SET vault_checked = 0;
"#,
    r#"
    -- Previews that kept written-out links or lines of one sign.
    INSERT OR IGNORE INTO preview_stale (account, mailbox, uid)
        SELECT account, mailbox, uid FROM message
         WHERE preview LIKE '%http%' OR preview LIKE '%www.%'
            OR preview LIKE '%===%' OR preview LIKE '%---%' OR preview LIKE '%***%';
"#,
    r#"
    -- "Remind me if nobody replies": sent mail, by Message-ID, that comes
    -- back to the top of the inbox at `at` while it waits for a reply.
    -- `noticed`: its notification was given. Kept on this device.
    CREATE TABLE IF NOT EXISTS reply_reminder (
        account    INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        message_id TEXT NOT NULL,
        at         INTEGER NOT NULL,
        noticed    INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (account, message_id)
    );
"#,
    r#"
    -- The away message (`RemindAwayPrintToApprove`): what the person set
    -- per account, as days from 1970-01-01 in the zone `zone` minutes east
    -- of UTC. The reply itself lives on the mail server; `placed` says it
    -- is there now, `device_dates` that the server can't tell dates and
    -- this device starts and ends it. Kept on this device.
    CREATE TABLE IF NOT EXISTS away_message (
        account      INTEGER PRIMARY KEY REFERENCES account(id) ON DELETE CASCADE,
        enabled      INTEGER NOT NULL DEFAULT 0,
        start_day    INTEGER,
        end_day      INTEGER,
        subject      TEXT NOT NULL DEFAULT '',
        body         TEXT NOT NULL DEFAULT '',
        zone         INTEGER NOT NULL DEFAULT 0,
        placed       INTEGER NOT NULL DEFAULT 0,
        device_dates INTEGER NOT NULL DEFAULT 0
    );
"#,
    r#"
    -- The Vault reads its mail again, a year of it: failed charges with
    -- no sum, a train's coach and seat, the post's "la spedizione … è
    -- stata consegnata", and its new kinds (sales, stays, parking,
    -- ferries, car hire, events, deadlines, gift cards, documents).
    UPDATE message SET vault_checked = 0;
"#,
    r#"
    -- Who the person wrote to, from their Sent mail: those senders are
    -- people even through a list or from info@ (`FiltersToApprove`).
    CREATE TABLE IF NOT EXISTS written_to (
        account INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        email   TEXT NOT NULL,
        PRIMARY KEY (account, email)
    );
    CREATE INDEX IF NOT EXISTS written_to_email ON written_to (email);
    -- Senders the person moved by hand: 1 People, 0 Notifications.
    CREATE TABLE IF NOT EXISTS sender_side (
        email  TEXT PRIMARY KEY,
        people INTEGER NOT NULL
    );
"#,
    r#"
    -- Inbox mail kept before has its headers read again, for `bulk`
    -- (added by `Store::migrate`, so that this runs again safely).
    UPDATE message SET list_checked = 0 WHERE mailbox = 'INBOX';
"#,
    r#"
    -- And once more, for the marks mailing services leave (Feedback-ID…).
    UPDATE message SET list_checked = 0 WHERE mailbox = 'INBOX';
"#,
    r#"
    -- What the account's server found about the sender of a kept body,
    -- for the warning band of `ProtectionToApprove`: the domain in From
    -- failed its DMARC check, whose signature passed, and the server that
    -- sent it. Bodies kept before have none.
    CREATE TABLE IF NOT EXISTS sender_check (
        account      INTEGER NOT NULL,
        mailbox      TEXT NOT NULL,
        uid          INTEGER NOT NULL,
        dmarc_failed INTEGER NOT NULL DEFAULT 0,
        signed_by    TEXT NOT NULL DEFAULT '',
        sent_by      TEXT NOT NULL DEFAULT '',
        PRIMARY KEY (account, mailbox, uid),
        FOREIGN KEY (account, mailbox, uid) REFERENCES message(account, mailbox, uid) ON DELETE CASCADE
    );
"#,
    r#"
    -- Re-read existing Vault cards to include the merchant's VAT number.
    UPDATE message SET vault_checked = 0
     WHERE EXISTS (SELECT 1 FROM vault_card c
        WHERE c.account = message.account AND c.mailbox = message.mailbox AND c.uid = message.uid);
"#,
    r#"
    -- Read the small automation headers once for already cached inbox mail.
    UPDATE message SET list_checked = 0 WHERE mailbox = 'INBOX';
"#,
    "CREATE INDEX IF NOT EXISTS message_cross_account ON message(message_id, folder, account);",
    r#"
    -- Preserve the numbering namespace of pre-1.0 attachments. Raw MIME
    -- bodies are not stored in this database (only rendered text/HTML).
    -- Resolve these local ordinals against the root message on retrieval;
    -- the next full-body sync replaces them with untagged global IDs.
    UPDATE attachment SET part = part | 2147483648;
    UPDATE vault_card SET data = json_set(data, '$.file', json_extract(data, '$.file') | 2147483648)
     WHERE json_type(data, '$.file') = 'integer';
    CREATE TABLE IF NOT EXISTS attachment_unavailable (
        account INTEGER NOT NULL, mailbox TEXT NOT NULL, uid INTEGER NOT NULL, part INTEGER NOT NULL,
        PRIMARY KEY (account, mailbox, uid, part),
        FOREIGN KEY (account, mailbox, uid, part) REFERENCES attachment(account, mailbox, uid, part) ON DELETE CASCADE
    );
"#,
    r#"
    -- Every message sent goes through the outbox, and where it stands is
    -- kept (see outbox.rs): queued, sending (claimed by `claim` at
    -- `claimed_at`), unknown, unfiled, filing or refused. `undo` marks
    -- mail sent with Undo, whose send_at ends the Undo window.
    -- The columns are added by `migrate` first (OUTBOX_STATES): SQLite
    -- can't add a column only when it is missing, and this must be safe
    -- to run again.
    UPDATE outbox SET state = 'refused' WHERE error IS NOT NULL AND state = 'queued';
    CREATE INDEX IF NOT EXISTS outbox_state ON outbox(account, state);
"#,
    r#"
    -- What a kept body proves about itself: DMARC passed for the domain in
    -- From (a brand logo needs it), and a signature of that domain covers
    -- the list headers (one-click unsubscribe needs it). Bodies kept
    -- before prove neither.
    -- Their columns, and pec_receipt.verified (a receipt whose provider
    -- signature was checked; those kept before show as unverified until
    -- their body is read again), are added by `Store::migrate`, so that
    -- this runs again safely.
    -- Logos were kept per domain, whatever message asked: looked up again
    -- for verified messages only.
    DELETE FROM sender_picture WHERE kind = 'logo';
"#,
    r#"
    -- Muted conversations: new mail in them arrives read and silent.
    CREATE TABLE IF NOT EXISTS muted_thread (
        account INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        thread  TEXT NOT NULL,
        PRIMARY KEY (account, thread)
    );
"#,
    r#"
    -- What a kept message asks of its reader, read with its body: a read
    -- receipt (RFC 8098) and where it would go, and its priority.
    -- `receipt` is 0 while unanswered, 1 once sent, 2 once declined;
    -- `receipt_id` is the Message-ID of the receipt put in the outbox,
    -- so taking it out of there undoes the answer.
    CREATE TABLE IF NOT EXISTS message_asks (
        account            INTEGER NOT NULL,
        mailbox            TEXT NOT NULL,
        uid                INTEGER NOT NULL,
        receipt_to         TEXT,
        return_path        TEXT,
        original_recipient TEXT,
        high_priority      INTEGER NOT NULL DEFAULT 0,
        receipt            INTEGER NOT NULL DEFAULT 0,
        receipt_id         TEXT,
        PRIMARY KEY (account, mailbox, uid),
        FOREIGN KEY (account, mailbox, uid) REFERENCES message(account, mailbox, uid) ON DELETE CASCADE
    );
    -- Senders an account never sends read receipts to.
    CREATE TABLE IF NOT EXISTS receipt_never (
        account INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        email   TEXT NOT NULL COLLATE NOCASE,
        PRIMARY KEY (account, email)
    );
    -- Contact groups: a name for a list of addresses, typed in To, Cc or
    -- Bcc to add them all. A row is named by a random `uid` and carries
    -- `updated_at` and a `deleted` mark, so a per-row merge (the sync
    -- space's format 2) can carry it between devices later.
    CREATE TABLE IF NOT EXISTS contact_group (
        uid        TEXT PRIMARY KEY,
        name       TEXT NOT NULL,
        addresses  TEXT NOT NULL DEFAULT '[]',
        updated_at INTEGER NOT NULL,
        deleted    INTEGER NOT NULL DEFAULT 0
    );
    -- What a message in the outbox was written with besides its text,
    -- so it opens again the same: its pictures, and (columns added by
    -- `migrate` first, COMPOSE_OPTIONS, so this runs again safely) plain
    -- text, the read receipt asked for and its priority.
    CREATE TABLE IF NOT EXISTS outbox_image (
        outbox   INTEGER NOT NULL REFERENCES outbox(id) ON DELETE CASCADE,
        position INTEGER NOT NULL,
        cid      TEXT NOT NULL,
        name     TEXT NOT NULL,
        mime     TEXT NOT NULL,
        data     BLOB NOT NULL,
        PRIMARY KEY (outbox, position)
    );
"#,
    // 66. Indexes for the lookups that walked every message, and the
    // tables of the work done in the background (see `Store::maintain`).
    // Only CREATEs and one small INSERT: no row of `message` is rewritten
    // here, so it takes a moment on any mailbox.
    r#"
    -- A sender's mail, by address in any case: sender sheets, the
    -- impostor check, Waiting's list check, frequent contacts.
    CREATE INDEX IF NOT EXISTS message_by_sender ON message(lower(from_email), received_at);
    -- Other addresses that carry the same full name.
    CREATE INDEX IF NOT EXISTS message_by_name ON message(lower(trim(from_name)));
    -- Recent mail of an account, for replies without References.
    CREATE INDEX IF NOT EXISTS message_by_account_date ON message(account, received_at);
    -- What each sync round still has to look at: small, since they only
    -- hold the rows still waiting.
    CREATE INDEX IF NOT EXISTS message_list_unchecked ON message(account, mailbox, uid)
        WHERE list_checked = 0;
    CREATE INDEX IF NOT EXISTS message_vault_unchecked ON message(account, mailbox, received_at)
        WHERE vault_checked = 0;
    CREATE INDEX IF NOT EXISTS message_files_unchecked ON message(account, mailbox, received_at)
        WHERE files_checked = 0;
    CREATE INDEX IF NOT EXISTS message_hidden ON message(account, mailbox, uid) WHERE hidden = 1;
    -- Counting conversations, and unread mail, reads the indexes alone:
    -- the walk down a folder and the look for a newer message of each
    -- thread.
    DROP INDEX IF EXISTS message_by_folder;
    CREATE INDEX message_by_folder
        ON message(folder, received_at DESC, account, uid DESC, hidden, thread, flags);
    DROP INDEX IF EXISTS message_by_thread;
    CREATE INDEX message_by_thread
        ON message(account, thread, folder, hidden, received_at DESC, uid);
    -- Bodies whose sender a server vouched for.
    CREATE INDEX IF NOT EXISTS message_body_verified ON message_body(account, mailbox, uid)
        WHERE verified = 1;
    -- Bodies still here: the ones a clean-up of old mail looks at. A body
    -- let go keeps its row with format -1 (and whether its sender was
    -- verified), and is fetched again when opened.
    CREATE INDEX IF NOT EXISTS message_body_kept ON message_body(account, mailbox, uid)
        WHERE format >= 0;
    -- The addresses lists take requests to leave at (List-Unsubscribe
    -- mailto:), so Waiting knows them without reading every message.
    CREATE TABLE IF NOT EXISTS list_mailto (
        email TEXT PRIMARY KEY
    ) WITHOUT ROWID;
    -- Accounts whose mail is being removed, a few thousand rows at a time;
    -- they are no longer listed, and a removal cut short goes on.
    CREATE TABLE IF NOT EXISTS account_removal (
        account INTEGER PRIMARY KEY REFERENCES account(id) ON DELETE CASCADE
    );
    -- Work on many rows, done in small steps in the background and taken
    -- up again where it stopped: never inside a migration.
    CREATE TABLE IF NOT EXISTS maintenance (
        job    TEXT PRIMARY KEY,
        cursor INTEGER NOT NULL DEFAULT 0
    );
    INSERT OR IGNORE INTO maintenance (job) VALUES ('list_mailto');
    -- What a folder looked like at the end of its last complete sync, so
    -- an unchanged folder isn't listed again, and how far the look at old
    -- flags has come on servers without CONDSTORE.
    CREATE TABLE IF NOT EXISTS mailbox_scan (
        account      INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        mailbox      TEXT NOT NULL,
        uid_validity INTEGER NOT NULL,
        uid_next     INTEGER NOT NULL,
        messages     INTEGER NOT NULL,
        flags_below  INTEGER,
        PRIMARY KEY (account, mailbox)
    );
"#,
    r#"
    -- Per-row sync (space format 2). Account ids are never given again:
    -- the highest one ever used is kept as removals happen, and new
    -- accounts start above it. Settings left by removed accounts go.
    CREATE TABLE IF NOT EXISTS account_id_floor (next INTEGER NOT NULL);
    INSERT INTO account_id_floor (next)
        SELECT COALESCE(MAX(id), 0) FROM account
        WHERE NOT EXISTS (SELECT 1 FROM account_id_floor);
    CREATE TRIGGER IF NOT EXISTS account_id_floor_up AFTER DELETE ON account BEGIN
        UPDATE account_id_floor SET next = MAX(next, old.id);
    END;
    DELETE FROM setting WHERE
        (key GLOB 'account.[0-9]*.*'
            AND CAST(substr(key, 9, instr(substr(key, 9), '.') - 1) AS INTEGER)
                NOT IN (SELECT id FROM account))
     OR (key GLOB 'notify.loud.[0-9]*'
            AND CAST(substr(key, 13) AS INTEGER) NOT IN (SELECT id FROM account))
     OR (key GLOB 'rules.sorted.[0-9]*'
            AND CAST(substr(key, 14) AS INTEGER) NOT IN (SELECT id FROM account))
     OR (key GLOB 'labels.local.[0-9]*'
            AND CAST(substr(key, 14) AS INTEGER) NOT IN (SELECT id FROM account))
     OR (key GLOB 'nightly.unopened.[0-9]*'
            AND CAST(substr(key, 18) AS INTEGER) NOT IN (SELECT id FROM account))
     OR (key GLOB 'sign_in.told.[0-9]*'
            AND CAST(substr(key, 14) AS INTEGER) NOT IN (SELECT id FROM account))
     OR (key GLOB 'draft.signature.[0-9]*.*'
            AND CAST(substr(key, 17, instr(substr(key, 17), '.') - 1) AS INTEGER)
                NOT IN (SELECT id FROM account));
    -- The global id of each synced row that has no natural one, and what
    -- this device keeps of the space (space_merge::Local).
    CREATE TABLE IF NOT EXISTS space_map (
        tbl   TEXT NOT NULL,
        local TEXT NOT NULL,
        gid   TEXT NOT NULL,
        PRIMARY KEY (tbl, gid),
        UNIQUE (tbl, local)
    );
    CREATE TABLE IF NOT EXISTS space_state (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );
"#,
    r#"
    -- Address books read from the person's own server (CardDAV; later
    -- Microsoft Graph and JMAP), to suggest recipients. Read-only copies:
    -- passwords and tokens are in the system keychain. An account's
    -- contacts are on when it has a row here; turning them off deletes
    -- the rows, and the cards go with them.
    CREATE TABLE IF NOT EXISTS address_book (
        id          INTEGER PRIMARY KEY,
        account     INTEGER REFERENCES account(id) ON DELETE CASCADE,
        kind        TEXT NOT NULL,
        home        TEXT NOT NULL DEFAULT '',
        url         TEXT NOT NULL,
        name        TEXT NOT NULL,
        username    TEXT NOT NULL DEFAULT '',
        sync_token  TEXT,
        ctag        TEXT,
        synced      INTEGER,
        error       TEXT,
        error_at    INTEGER,
        -- The servers its discovery trusted with the sign-in
        -- (dav::Trusted::to_text), so syncs trust the same ones.
        trust       TEXT NOT NULL DEFAULT ''
    );
    -- One row per account and address: an address book of no account
    -- (NULL, which UNIQUE would count as always different) too.
    CREATE UNIQUE INDEX IF NOT EXISTS address_book_by_url
        ON address_book (ifnull(account, 0), url);
    CREATE TABLE IF NOT EXISTS contact_card (
        id      INTEGER PRIMARY KEY,
        book    INTEGER NOT NULL REFERENCES address_book(id) ON DELETE CASCADE,
        href    TEXT NOT NULL,
        etag    TEXT NOT NULL,
        uid     TEXT,
        name    TEXT NOT NULL,
        org     TEXT NOT NULL DEFAULT '',
        photo   BLOB,
        UNIQUE (book, href)
    );
    CREATE TABLE IF NOT EXISTS contact_email (
        card   INTEGER NOT NULL REFERENCES contact_card(id) ON DELETE CASCADE,
        email  TEXT NOT NULL,
        label  TEXT NOT NULL DEFAULT '',
        pref   INTEGER NOT NULL DEFAULT 0
    );
    -- A sender's photo, the preferred address first; and the addresses to
    -- suggest, read in that order without sorting them each time.
    CREATE INDEX IF NOT EXISTS contact_email_email ON contact_email (email, pref DESC, card);
    CREATE INDEX IF NOT EXISTS contact_email_pref ON contact_email (pref DESC, card);
    CREATE INDEX IF NOT EXISTS contact_email_card ON contact_email (card);
    -- The servers a CalDAV account's discovery trusted with the sign-in
    -- (dav::Trusted::to_text), so refreshes trust the same ones. Each
    -- device keeps its own, out of the sync space: a source without it
    -- trusts what its home and account give.
    CREATE TABLE IF NOT EXISTS calendar_trust (
        source INTEGER PRIMARY KEY REFERENCES calendar_source(id) ON DELETE CASCADE,
        trust  TEXT NOT NULL
    );
"#,
    r#"
    -- Why a calendar source could not be read the last time (a server
    -- not trusted with the sign-in, a wrong password, no answer), and
    -- when: what was read before stays. Each device reads its sources,
    -- so this stays out of the sync space.
    CREATE TABLE IF NOT EXISTS calendar_error (
        source INTEGER PRIMARY KEY REFERENCES calendar_source(id) ON DELETE CASCADE,
        error  TEXT NOT NULL,
        at     INTEGER NOT NULL
    );
"#,
    r#"
    -- The people the mail knows, to suggest as an address is typed
    -- (`Store::suggest_recipients`) without reading every message each
    -- time: per account, when they were last written to (a Sent message,
    -- 0 never) and when they last wrote (0 never), with the name of their
    -- newest message. Made from the mail, so each device keeps its own,
    -- out of the sync space; an account's rows go with it.
    CREATE TABLE IF NOT EXISTS correspondent (
        email     TEXT NOT NULL,
        account   INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        name      TEXT NOT NULL DEFAULT '',
        last_to   INTEGER NOT NULL DEFAULT 0,
        last_from INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (email, account)
    ) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS correspondent_account ON correspondent (account);
    -- What a correspondent is found by as it is typed: the address, the
    -- whole name and each word of it, in lower case.
    CREATE TABLE IF NOT EXISTS correspondent_key (
        key     TEXT NOT NULL,
        email   TEXT NOT NULL,
        account INTEGER NOT NULL,
        PRIMARY KEY (key, email, account),
        FOREIGN KEY (email, account) REFERENCES correspondent (email, account)
            ON DELETE CASCADE
    ) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS correspondent_key_of ON correspondent_key (email, account);
    -- The messages that came, went or changed since `correspondent` was
    -- last brought up to date (`gone` 1: as they were before), read by
    -- `note_correspondents`. An account being removed queues nothing.
    CREATE TABLE IF NOT EXISTS correspondent_change (
        id          INTEGER PRIMARY KEY,
        account     INTEGER NOT NULL,
        folder      TEXT NOT NULL,
        newsletter  INTEGER NOT NULL,
        from_email  TEXT NOT NULL,
        from_name   TEXT NOT NULL,
        recipients  TEXT NOT NULL,
        received_at INTEGER NOT NULL,
        gone        INTEGER NOT NULL
    );
    CREATE TRIGGER IF NOT EXISTS correspondent_came AFTER INSERT ON message
    WHEN new.hidden = 0 AND new.account NOT IN (SELECT account FROM account_removal)
    BEGIN
        INSERT INTO correspondent_change (account, folder, newsletter, from_email, from_name,
                                          recipients, received_at, gone)
        VALUES (new.account, new.folder, new.newsletter, new.from_email, new.from_name,
                new.recipients, new.received_at, 0);
    END;
    CREATE TRIGGER IF NOT EXISTS correspondent_went AFTER DELETE ON message
    WHEN old.hidden = 0 AND old.account NOT IN (SELECT account FROM account_removal)
    BEGIN
        INSERT INTO correspondent_change (account, folder, newsletter, from_email, from_name,
                                          recipients, received_at, gone)
        VALUES (old.account, old.folder, old.newsletter, old.from_email, old.from_name,
                old.recipients, old.received_at, 1);
    END;
    CREATE TRIGGER IF NOT EXISTS correspondent_changed
    AFTER UPDATE OF hidden, folder, newsletter, from_email, from_name, recipients, received_at
    ON message
    WHEN (old.hidden = 0 OR new.hidden = 0)
     AND (old.hidden IS NOT new.hidden OR old.folder IS NOT new.folder
          OR old.newsletter IS NOT new.newsletter OR old.from_email IS NOT new.from_email
          OR old.from_name IS NOT new.from_name OR old.recipients IS NOT new.recipients
          OR old.received_at IS NOT new.received_at)
     AND new.account NOT IN (SELECT account FROM account_removal)
    BEGIN
        INSERT INTO correspondent_change (account, folder, newsletter, from_email, from_name,
                                          recipients, received_at, gone)
        SELECT old.account, old.folder, old.newsletter, old.from_email, old.from_name,
               old.recipients, old.received_at, 1
        WHERE old.hidden = 0;
        INSERT INTO correspondent_change (account, folder, newsletter, from_email, from_name,
                                          recipients, received_at, gone)
        SELECT new.account, new.folder, new.newsletter, new.from_email, new.from_name,
               new.recipients, new.received_at, 0
        WHERE new.hidden = 0;
    END;
    -- The mail kept before is read in the background (`Store::maintain`),
    -- queued here so a migration cut short never leaves it unread.
    INSERT OR IGNORE INTO maintenance (job)
    SELECT 'correspondents' WHERE EXISTS (SELECT 1 FROM message);
"#,
];

/// `message.hidden` of a message a server search brought from outside
/// what the sync covers (older than the oldest synced message of its
/// folder, or past the folders and pages the sync reads): searches find
/// it and it opens with its conversation, but folder lists, counts and
/// suggestions leave it out, so old mail doesn't turn up in the Inbox.
/// Once the sync comes down to it, it is ordinary mail (hidden 0) and
/// leaves `server_found`. 1 is an action waiting to be undone.
pub const OUTSIDE_SYNC: u8 = 2;

/// What `hidden` goes back to when an action is undone or given up.
const SHOWN: &str = "CASE WHEN EXISTS (SELECT 1 FROM server_found f
    WHERE f.account = message.account AND f.mailbox = message.mailbox AND f.uid = message.uid)
    THEN 2 ELSE 0 END";

/// Saved searches (`saved_search`, kept on this device for now: the sync
/// space can carry it later by `uuid`, last change winning by
/// `updated_at`), and the messages a server search brought here
/// (`server_found`), which the database's growth rules may let go first.
const SEARCH_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS saved_search (
        id         INTEGER PRIMARY KEY,
        uuid       TEXT NOT NULL UNIQUE,
        name       TEXT NOT NULL UNIQUE COLLATE NOCASE,
        query      TEXT NOT NULL,
        position   INTEGER NOT NULL DEFAULT 0,
        updated_at INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS server_found (
        account      INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
        mailbox      TEXT NOT NULL,
        uid          INTEGER NOT NULL,
        uid_validity INTEGER NOT NULL,
        found_at     INTEGER NOT NULL,
        PRIMARY KEY (account, mailbox, uid)
    );
    CREATE TRIGGER IF NOT EXISTS server_found_gone AFTER DELETE ON message
    BEGIN
        DELETE FROM server_found
         WHERE account = old.account AND mailbox = old.mailbox AND uid = old.uid;
    END;
";

/// Number of the migration that made `written_to`, filled from the Sent
/// mail already kept.
const WRITTEN_TO: usize = 54;

/// Number of the migration that keeps where each outbox message stands;
/// its columns are added before it runs (see `migrate`).
const OUTBOX_STATES: usize = 62;

/// Number of the migration that keeps compose's options with outbox
/// mail; its outbox columns are added before it runs (see `migrate`).
const COMPOSE_OPTIONS: usize = OUTBOX_STATES + 3;

/// Number of the migration after which stored previews are cleaned again.
const CLEAN_PREVIEWS: usize = 38;

/// Number of the migration that made `correspondent`, filled from the mail
/// already kept by the `correspondents` job of `Store::maintain`, which the
/// migration queues itself.
#[cfg(test)]
const CORRESPONDENTS: usize = 70;

/// A column value as JSON; blobs as `{"blob": base64}`.
fn to_json(v: rusqlite::types::ValueRef<'_>) -> serde_json::Value {
    use base64::Engine as _;
    use rusqlite::types::ValueRef;
    match v {
        ValueRef::Null => serde_json::Value::Null,
        ValueRef::Integer(i) => i.into(),
        ValueRef::Real(f) => f.into(),
        ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned().into(),
        ValueRef::Blob(b) => serde_json::json!({
            "blob": base64::engine::general_purpose::STANDARD.encode(b)
        }),
    }
}

fn from_json(v: &serde_json::Value) -> rusqlite::types::Value {
    use base64::Engine as _;
    use rusqlite::types::Value;
    match v {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(b) => Value::Integer(i64::from(*b)),
        serde_json::Value::Number(n) => n
            .as_i64()
            .map(Value::Integer)
            .or_else(|| n.as_f64().map(Value::Real))
            .unwrap_or(Value::Null),
        serde_json::Value::String(s) => Value::Text(s.clone()),
        serde_json::Value::Object(o) => o
            .get("blob")
            .and_then(|b| b.as_str())
            .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
            .map_or(Value::Null, Value::Blob),
        serde_json::Value::Array(_) => Value::Null,
    }
}

/// A template for compose's "/": a name, and the subject and text it puts
/// in a message.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MessageTemplate {
    /// 0 for one not kept yet.
    pub id: i64,
    pub name: String,
    pub subject: String,
    pub body: String,
}

/// A draft saved on this device while its server could not be reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingDraft {
    pub id: i64,
    pub account: AccountId,
    /// The message as built, ready to append.
    pub raw: Vec<u8>,
    pub message_id: String,
    /// The copy on the server it replaces: (account, mailbox, uid).
    pub earlier: Option<(AccountId, String, u32)>,
    /// The signature picked by hand, as the draft setting keeps it.
    pub signature: Option<String>,
}

/// An address book whose cards are kept on this device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressBook {
    pub id: i64,
    /// The email account whose sign-in it uses.
    pub account: Option<AccountId>,
    /// "carddav" today; "graph" and "jmap" later.
    pub kind: String,
    /// Where the server keeps its address books, to look for new ones.
    pub home: String,
    pub url: String,
    pub name: String,
    /// Empty when it signs in as its account does.
    pub username: String,
    pub state: crate::contacts::BookState,
    /// When it was last read in full, Unix seconds.
    pub synced: Option<i64>,
    /// Why the last sync failed, and when; the cards already here stay.
    pub error: Option<String>,
    pub error_at: Option<i64>,
    pub cards: u32,
    /// The servers its discovery trusted with the sign-in, for
    /// `CardDav::trust_saved`; empty when not known.
    pub trust: String,
}

/// A connected calendar account or feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarSource {
    pub id: i64,
    /// "caldav" or "ics".
    pub kind: String,
    pub name: String,
    /// The calendar home (CalDAV) or the feed's address (.ics).
    pub url: String,
    pub username: String,
    /// The email account it came with, when it shares its password.
    pub account: Option<AccountId>,
    pub synced: Option<i64>,
    /// How often a feed asks to be read again, in seconds, when it says.
    pub refresh: Option<i64>,
    /// The servers a CalDAV discovery trusted with the sign-in on this
    /// device, for `CalDav::trust_saved`; empty when not known.
    pub trust: String,
    /// Why the last read failed, and when; None after one that worked.
    /// What was read before stays.
    pub error: Option<String>,
    pub error_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarRow {
    pub id: i64,
    pub source: i64,
    pub url: String,
    pub name: String,
    pub color: Option<String>,
    pub read_only: bool,
    /// Its events count when telling whether you are free.
    pub availability: bool,
}

/// An event that makes you busy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Busy {
    pub uid: String,
    pub summary: String,
    pub start: i64,
    pub end: i64,
    pub all_day: bool,
    pub floating: bool,
    /// The calendar's name and color.
    pub calendar: String,
    pub color: Option<String>,
}

/// How far back the Vault looks, in seconds: older mail makes no cards.
/// A year, so past trips and what is still under warranty stay.
pub const VAULT_SPAN: i64 = 366 * 86_400;

/// SQL for whether the message of the row is one a rule moved to the
/// Vault.
const PINNED: &str = "(message_id <> '' AND message_id IN (SELECT message_id FROM vault_pin))";

fn set_vault_checked(
    tx: &rusqlite::Transaction,
    account: AccountId,
    mailbox: &str,
    uid: u32,
) -> Result<()> {
    tx.execute(
        "UPDATE message SET vault_checked = 1 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
        params![account.0, mailbox, uid],
    )?;
    Ok(())
}

/// Reads the Vault card a message makes from its body, and keeps it (or
/// forgets the one it made before).
fn file_card(
    tx: &rusqlite::Transaction,
    account: AccountId,
    mailbox: &str,
    uid: u32,
    body: &Body,
) -> Result<()> {
    // Off, the message stays unchecked: turned on, the Vault reads it.
    if !crate::features::on(tx, crate::features::VAULT)? {
        return Ok(());
    }
    let Some((subject, from_name, message_id, received_at, folder, newsletter, pinned)) = tx
        .query_row(
            &format!(
                "SELECT subject, from_name, message_id, received_at, folder, newsletter, {PINNED}
                 FROM message WHERE account = ?1 AND mailbox = ?2 AND uid = ?3"
            ),
            params![account.0, mailbox, uid],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, bool>(5)?,
                    r.get::<_, bool>(6)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(());
    };
    let html = body.html.as_deref();
    let worth = !newsletter
        && !["sent", "drafts"].contains(&folder.as_str())
        && (crate::vault::candidate(&subject) || html.is_some_and(crate::vault::has_markup));
    // Without a Message-ID, the message's place is what names it.
    let id = if message_id.is_empty() {
        format!("{}/{mailbox}/{uid}", account.0)
    } else {
        message_id
    };
    let src = crate::vault::Source {
        subject: &subject,
        from_name: &from_name,
        message_id: &id,
        received_at,
        text: &body.text,
        html,
        attachments: &body.attachments,
    };
    // A message the Vault can't read gets no card, and is checked all the
    // same: it isn't read again at every sync.
    let card = crate::guard::shielded(
        "vault card",
        || None,
        || {
            if pinned && folder != "drafts" {
                Some(crate::vault::extract_kept(&src))
            } else if worth {
                crate::vault::extract(&src)
            } else {
                None
            }
        },
    );
    match card {
        Some(card) => {
            tx.execute(
                "INSERT OR REPLACE INTO vault_card (account, mailbox, uid, key, data)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    account.0,
                    mailbox,
                    uid,
                    card.key,
                    serde_json::to_string(&card).unwrap_or_default()
                ],
            )?;
        }
        None => {
            tx.execute(
                "DELETE FROM vault_card WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
            )?;
        }
    }
    set_vault_checked(tx, account, mailbox, uid)
}

/// SQL for the list an inbox message goes to: the one its sender was
/// moved to, else Newsletters for a newsletter. `email` and `newsletter`
/// are the SQL for its address and whether it is one.
/// With Newsletters turned off, everything stays in the inbox.
fn inbox_zone(email: &str, newsletter: &str) -> String {
    format!(
        "CASE WHEN {off} THEN 'inbox' ELSE
             COALESCE((SELECT zone FROM sender_zone WHERE email = lower({email})),
                      CASE WHEN {newsletter} THEN 'newsletters' ELSE 'inbox' END) END",
        off = crate::features::off_sql(crate::features::NEWSLETTERS),
    )
}

/// Files the inbox mail again after Newsletters was turned on or off.
fn refile_inbox(conn: &rusqlite::Connection) -> Result<()> {
    conn.execute(
        &format!(
            "UPDATE message SET folder = {}
             WHERE folder IN ('inbox', 'newsletters')",
            inbox_zone("from_email", "newsletter = 1")
        ),
        [],
    )?;
    Ok(())
}

/// A folder's name as people read it: Gmail keeps its own folders in
/// "[Gmail]" (or "[Google Mail]"), shown without the brackets.
fn shown_folder_name(name: String) -> String {
    match name.strip_prefix('[').and_then(|n| n.strip_suffix(']')) {
        Some(inner) if !inner.trim().is_empty() => inner.to_owned(),
        _ => name,
    }
}

/// A JSON list of strings, as the outbox keeps addresses.
fn list(json: &str) -> Vec<String> {
    serde_json::from_str(json).unwrap_or_default()
}

fn server_columns(s: &Server) -> (Option<&str>, Option<u16>, Option<&'static str>) {
    (Some(s.host.as_str()), Some(s.port), Some(s.security.tag()))
}

/// One of an account's own folders.
/// Days of hand moves kept for the rule Rules & folders suggests.
const MOVE_LOG_DAYS: i64 = 60;

/// A sender whose mail the person keeps moving to one folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrequentMove {
    pub account: AccountId,
    /// The address, lowercase.
    pub sender: String,
    pub name: String,
    /// The folder's server name.
    pub target: String,
    pub moves: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountFolder {
    /// What the server and the cache call it, e.g. "Clients/Acme".
    pub mailbox: String,
    /// What the person reads: the last part, e.g. "Acme".
    pub name: String,
    /// 0 at the top, 1 for a subfolder, and so on.
    pub depth: u32,
    /// False for a folder that only holds other folders.
    pub selectable: bool,
    pub unread: u32,
    /// How many emails it holds on the server.
    pub total: u32,
    /// Subscribed (IMAP LSUB, JMAP `isSubscribed`): shown in the lists.
    /// Hidden ones show on demand.
    pub subscribed: bool,
    /// What separates its name from its parent's ("/", "."), empty when
    /// the server names folders by id (JMAP).
    pub delimiter: String,
}

/// What the engine remembers about a server folder between syncs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MailboxState {
    /// UIDVALIDITY: when it changes, every cached UID is meaningless.
    pub uid_validity: u32,
    /// CONDSTORE HIGHESTMODSEQ, when the server supports it.
    pub highest_modseq: Option<u64>,
}

pub struct Store {
    conn: Connection,
    /// The senders' organizations, counted once and then kept up to date
    /// from the newest rows only (see [`Store::known_domains`]).
    tally: std::cell::RefCell<Option<DomainTally>>,
    /// Counts the lists asked for, with the `data_version` they were
    /// counted at: on the reader, a list drawn again with nothing synced
    /// in between doesn't count its folder again.
    counts: std::cell::RefCell<HashMap<String, (i64, u32)>>,
    /// Opened by [`Store::open_reader`]: it never writes.
    reader: bool,
    /// Where pages of each list ended, at a `data_version` (see
    /// [`Store::anchor`]).
    anchors: std::cell::RefCell<HashMap<String, Anchors>>,
}

/// Where a row is in the order of the unified lists: its time, its
/// account and its uid.
type RowKey = (i64, i64, u32);

/// The `data_version` some anchors of one list were noted at, and the
/// anchors: an offset, and the key of the row just before it.
type Anchors = (i64, std::collections::BTreeMap<u32, RowKey>);

/// Rows after an anchor `?5`/`?6`/`?7` (received_at, account, uid) in the
/// order of the unified lists: newest first, then by account, then the
/// highest uid first. The range on `received_at` keeps it on the index.
const AFTER_ANCHOR: &str = " AND m.received_at <= ?5
    AND (m.received_at < ?5 OR m.account > ?6 OR (m.account = ?6 AND m.uid < ?7))";

/// Mail per sender organization, and whether a server vouched for one of
/// its messages, as of the newest message and body rows it has seen.
struct DomainTally {
    counts: HashMap<String, (u32, bool)>,
    message_mark: i64,
    body_mark: i64,
    /// How many kept bodies were verified when it was last brought up to
    /// date: fewer now means a sender lost its verification (a body kept
    /// again without it, or removed), and the count starts over.
    verified: i64,
    built: std::time::Instant,
}

/// How long [`DomainTally`] only adds new rows before it counts again
/// from scratch, to let go of mail that was removed meanwhile.
const TALLY_AGE: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);

/// The newest Sent message to `?1` (see [`Store::last_sent_to`]).
const LAST_SENT_TO: &str = "SELECT received_at FROM message INDEXED BY message_by_folder
     WHERE (EXISTS (SELECT 1 FROM written_to WHERE email = ?1)
            OR EXISTS (SELECT 1 FROM maintenance WHERE job = 'written_to'))
       AND folder = 'sent' AND instr(lower(to_list), ?1) > 0
     ORDER BY received_at DESC LIMIT 1";

/// The messages with the label `?1`, outside the trash (see
/// [`Store::labelled_page`]): the labelled rows first, then each one's
/// message, so the walk is as long as the labels, not the mailbox.
const LABELLED: &str = "FROM message_labels ml CROSS JOIN message m USING (account, mailbox, uid)
     WHERE m.hidden = 0 AND m.folder <> 'trash'
       AND instr(' ' || ml.labels || ' ', ' ' || ?1 || ' ') > 0
       AND m.account NOT IN (SELECT account FROM account_removal)";

/// The background jobs of `maintenance` this version does, besides
/// `clear:<account>` (see [`Store::maintain`]).
/// Where [`Store::maintain`] notes an account a removal gave back, until
/// [`Store::take_restored`]: the account's id follows.
const RESTORED: &str = "account_restored.";

/// An account a removal gave back (see [`Store::take_restored`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restored {
    pub account: AccountId,
    /// An account added since has its address: it keeps the placeholder
    /// "address (removed N)" until it is removed again.
    pub address_taken: bool,
}

const KNOWN_JOBS: &str =
    "('clean_previews', 'written_to', 'list_mailto', 'evict', 'correspondents')";

/// Rows of `message` one step of a background job looks at.
const MAINTENANCE_ROWS: i64 = 5_000;

/// Messages of a removed account deleted per step, each in its own short
/// write, so a sync or a tap never waits long behind a removal.
const REMOVAL_ROWS: i64 = 500;

/// The outbox states of mail that hasn't gone: waiting, on its way, or
/// refused. `unknown` (the server may have taken it) and `unfiled` /
/// `filing` (sent, its copy for Sent still to file) are not counted.
const UNSENT_STATES: &str = "('queued', 'sending', 'refused')";

/// Removes every setting that names account `id` (ids aren't given
/// again, but nothing should be left to name a removed account).
fn forget_account_settings(conn: &Connection, id: AccountId) -> Result<()> {
    for (prefix, suffix) in crate::space_merge::ACCOUNT_KEYS {
        let key = format!("{prefix}{}{suffix}", id.0);
        if suffix.contains('%') {
            conn.execute("DELETE FROM setting WHERE key LIKE ?1", params![key])?;
        } else {
            conn.execute("DELETE FROM setting WHERE key = ?1", params![key])?;
        }
    }
    // "Not now" to a suggestion names the account first.
    let not_now: Option<String> = conn
        .query_row(
            "SELECT value FROM setting WHERE key = ?1",
            [crate::rules::NOT_NOW],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(not_now) = not_now {
        let kept: Vec<&str> = not_now
            .lines()
            .filter(|l| l.split(' ').next() != Some(&id.0.to_string()))
            .collect();
        conn.execute(
            "INSERT OR REPLACE INTO setting (key, value) VALUES (?1, ?2)",
            params![crate::rules::NOT_NOW, kept.join("\n")],
        )?;
    }
    Ok(())
}

/// [`Store::unsent`] on `conn`.
fn unsent_in(conn: &Connection, id: AccountId) -> Result<(u32, u32)> {
    Ok(conn.query_row(
        &format!(
            "SELECT (SELECT COUNT(*) FROM outbox WHERE account = ?1 AND state IN {UNSENT_STATES}),
                    (SELECT COUNT(*) FROM draft_waiting WHERE account = ?1)"
        ),
        params![id.0],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// A message written in an account that hasn't gone yet
/// ([`Store::unsent_mail`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsent {
    /// The outbox row's id, or the waiting draft's.
    pub id: i64,
    /// A draft waiting on this device to be saved on the server, rather
    /// than mail in the outbox.
    pub draft: bool,
    pub to: Vec<String>,
    pub subject: String,
    /// Where an outbox message stands; None for a draft.
    pub state: Option<crate::outbox::State>,
    /// When it was queued or saved, in Unix seconds.
    pub at: i64,
}

/// What [`Store::open_file`] did before the database was ready.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Opened {
    /// The schema was updated.
    pub migrated: bool,
    /// A copy of the database as it was before the update was kept next
    /// to it (`<name>.before-update`).
    pub backed_up: bool,
}

mod space_rows;
pub use space_rows::{Applied, Held, SecretIn};

/// What was stopped: trackers in all (pixels among them), links cleaned,
/// and links flagged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PrivacyCounts {
    pub trackers: u32,
    pub links: u32,
    pub pixels: u32,
    pub suspicious: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedSender {
    pub email: String,
    /// The name in their latest message; may be empty.
    pub name: String,
    /// When they were trusted, in seconds since the epoch.
    pub since: i64,
}

/// A message's content, as cached.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Body {
    /// Readable text: for search, replies, and messages without HTML.
    pub text: String,
    pub html: Option<String>,
    pub attachments: Vec<Attachment>,
    /// The invite it carries: its `text/calendar` part, as written.
    pub calendar: Option<String>,
    /// Pictures the HTML shows from inside the message (`cid:`).
    pub inline: Vec<InlineImage>,
    /// What its server found about the sender, read as it is kept: see
    /// [`Store::sender_verified`].
    pub auth: crate::sender_auth::Trail,
    /// What it asks of its reader: a read receipt, its priority.
    pub asks: crate::mdn::Asks,
    /// It is a PEC receipt signed by its provider (see
    /// [`crate::pec::signed`]).
    pub receipt_signed: bool,
}

/// A picture that travels inside a message, shown by its HTML as
/// `cid:<id>`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InlineImage {
    /// Its Content-ID, without the angle brackets.
    pub cid: String,
    pub mime: String,
    pub data: Vec<u8>,
}

/// A file attached to a message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attachment {
    /// Parser part ID; the high bit marks a pre-1.0 root-local ordinal.
    pub part: u32,
    pub name: String,
    /// Content type, like "application/pdf".
    pub mime: String,
    /// Decoded size in bytes.
    pub size: u64,
    /// The part's number in the server's outline ("2", "1.3"), for files
    /// listed before the body was here; they are fetched alone.
    pub section: Option<String>,
    /// How that part travels: "base64", "quoted-printable" or none.
    pub encoding: Option<String>,
}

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

/// Runs the stored previews of the rows in (`from`, `to`] through
/// [`crate::imap::clean_preview`] again. One that comes out empty is filled
/// in when its message is opened. A step of the `clean_previews` job.
fn clean_previews(tx: &rusqlite::Transaction, from: i64, to: i64) -> Result<()> {
    let changed: Vec<(i64, String)> = {
        let mut stmt = tx.prepare(
            "SELECT rowid, preview FROM message
             WHERE rowid > ?1 AND rowid <= ?2 AND preview != ''",
        )?;
        let rows = stmt.query_map([from, to], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut changed = Vec::new();
        for row in rows {
            let (id, preview) = row?;
            // The parser marked its cut with dots, now and then alone
            // on a line of their own.
            let cut = preview.strip_suffix("...").unwrap_or(&preview);
            let clean = crate::imap::clean_preview(cut);
            if clean != preview {
                changed.push((id, clean));
            }
        }
        changed
    };
    let mut update = tx.prepare("UPDATE message SET preview = ?2 WHERE rowid = ?1")?;
    for (id, preview) in changed {
        update.execute(params![id, preview])?;
    }
    Ok(())
}

/// Keeps a copy of the database at `path` as it is now, before an update,
/// as `<path>.before-update` (replacing the copy of an earlier update).
/// False when it couldn't be made, most often because the disk is too
/// full: the half-written copy is let go and the update goes on.
fn back_up(conn: &Connection, path: &Path) -> bool {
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
const BACKUP_UPDATED_TO: &str = "storage.update_backup_to";

/// Whether the copy kept next to `path` is from before an update that
/// didn't go through: the database at `version` is half updated. A copy
/// from before an update that went through (the version noted then) is
/// old, and the next update makes its own.
fn update_cut_short(conn: &Connection, path: &Path, version: i64) -> bool {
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
fn beside(path: &Path, suffix: &str) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    std::path::PathBuf::from(name)
}

/// The copy [`back_up`] keeps of the database at `path`.
fn backup_of(path: &Path) -> std::path::PathBuf {
    beside(path, ".before-update")
}

/// How long the copy made before an update is kept at most, when the app
/// isn't started again meanwhile (it is let go of at the next start).
pub const UPDATE_BACKUP_DAYS: u64 = 7;

/// Bytes free for this user on the disk holding `dir`; None when the
/// system won't say.
fn free_space(dir: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let name = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
        let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: a NUL-terminated name and room for the answer, which is
        // read only when the call says it filled it.
        let done = unsafe { libc::statvfs(name.as_ptr(), stat.as_mut_ptr()) };
        if done != 0 {
            return None;
        }
        // SAFETY: filled by the call above.
        let stat = unsafe { stat.assume_init() };
        #[allow(clippy::unnecessary_cast)]
        Some((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn GetDiskFreeSpaceExW(
                dir: *const u16,
                available: *mut u64,
                total: *mut u64,
                free: *mut u64,
            ) -> i32;
        }
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut available = 0u64;
        // SAFETY: a NUL-terminated name, one answer asked for, the others
        // left out as the call allows.
        let done = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut available,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        (done != 0).then_some(available)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = dir;
        None
    }
}

/// The functions the SQL here calls: [`machine_address`],
/// [`no_reply_address`] and [`forwarded`].
fn functions(conn: &Connection) -> rusqlite::Result<()> {
    use rusqlite::functions::FunctionFlags;
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    conn.create_scalar_function("machine_address", 1, flags, |ctx| {
        Ok(machine_address(&ctx.get::<String>(0).unwrap_or_default()))
    })?;
    conn.create_scalar_function("no_reply_address", 1, flags, |ctx| {
        Ok(no_reply_address(&ctx.get::<String>(0).unwrap_or_default()))
    })?;
    conn.create_scalar_function("automatic_content", 3, flags, |ctx| {
        Ok(crate::automation::content(
            &ctx.get::<String>(0)?,
            &ctx.get::<String>(1)?,
            ctx.get::<bool>(2)?,
        ))
    })?;
    conn.create_scalar_function("forwarded", 1, flags, |ctx| {
        Ok(forwarded(&ctx.get::<String>(0).unwrap_or_default()))
    })
}

impl Store {
    /// Opens (or creates) the database in a file.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let conn = Connection::open(path)?;
        // Other connections may hold the write lock briefly, including
        // while this connection initializes or runs migrations.
        conn.busy_timeout(std::time::Duration::from_secs(2))?;
        Self::init(conn)
    }

    /// A second connection to the file [`Self::open`] opened, for reading
    /// only: with WAL it reads while the other one writes, without waiting.
    pub fn open_reader(path: impl AsRef<Path>) -> Result<Self> {
        let conn = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        // A checkpoint can hold readers off for a moment.
        conn.busy_timeout(std::time::Duration::from_secs(2))?;
        functions(&conn)?;
        Ok(Store {
            reader: true,
            ..Store::with(conn)
        })
    }

    fn with(conn: Connection) -> Self {
        Store {
            conn,
            tally: std::cell::RefCell::new(None),
            counts: std::cell::RefCell::new(HashMap::new()),
            reader: false,
            anchors: std::cell::RefCell::new(HashMap::new()),
        }
    }

    /// `count()`, or the number it gave for the same `key` when nothing
    /// was written since. Only on a read-only connection, whose
    /// `data_version` changes with every write the other connection
    /// commits; elsewhere it always counts.
    fn cached_count(&self, key: String, count: impl FnOnce() -> Result<u32>) -> Result<u32> {
        if !self.reader {
            return count();
        }
        let version: i64 = self
            .conn
            .pragma_query_value(None, "data_version", |r| r.get(0))?;
        if let Some((v, n)) = self.counts.borrow().get(&key) {
            if *v == version {
                return Ok(*n);
            }
        }
        let n = count()?;
        let mut counts = self.counts.borrow_mut();
        if counts.len() >= 256 {
            counts.clear();
        }
        counts.insert(key, (version, n));
        Ok(n)
    }

    /// In-memory database, for tests.
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    /// [`Self::open`] for the app's own database file: before the schema
    /// is updated, keeps a copy of the database as it was next to it
    /// (`VACUUM INTO`, when the disk has room for it), and makes the
    /// file and its folder readable by this user only. Slow while an
    /// update runs: never call it on a thread that draws.
    pub fn open_file(path: impl AsRef<Path>) -> Result<(Self, Opened)> {
        let path = path.as_ref();
        crate::private_files::folder(path.parent());
        crate::private_files::database(path);
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(2))?;
        let version = conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?;
        // A database a newer Piuma wrote is left as it is: no copy of it
        // replaces the copy an earlier update kept.
        if version as usize > MIGRATIONS.len() {
            return Err(StoreError::TooNew {
                found: version as usize,
                known: MIGRATIONS.len(),
            });
        }
        let mut opened = Opened {
            migrated: (version as usize) < MIGRATIONS.len(),
            backed_up: false,
        };
        if opened.migrated && version > 0 {
            // An update cut short (the schema is updated a step at a time)
            // starts again from a database half updated: the copy from
            // before it stays as it was.
            opened.backed_up = update_cut_short(&conn, path, version) || back_up(&conn, path);
        }
        let store = Self::init(conn)?;
        if opened.migrated && opened.backed_up {
            // The copy now belongs to an update that went through: the
            // next update makes its own.
            store.set_setting(BACKUP_UPDATED_TO, &MIGRATIONS.len().to_string())?;
        }
        crate::private_files::database(path);
        if !opened.migrated {
            // The start after an update's: the updated database opened and
            // the app ran on it, so the copy from before (which still holds
            // mail deleted since) has done its job.
            store.drop_update_backup();
        }
        Ok((store, opened))
    }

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

    fn init(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        // A checkpoint brings the log back to this size, so it doesn't stay
        // as big as the largest write ever made.
        conn.pragma_update(None, "journal_size_limit", 32 * 1024 * 1024)?;
        functions(&conn)?;
        let mut store = Store::with(conn);
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&mut self) -> Result<()> {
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
        // What a kept body proves, and whether a PEC receipt is signed.
        for (table, column) in [
            ("sender_check", "dmarc_pass"),
            ("sender_check", "list_signed"),
            ("pec_receipt", "verified"),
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

    /// Does one step of the work waiting in the background: the next few
    /// thousand messages of an account being removed, or of a job a
    /// migration queued (see `maintenance`). Each step is one short write,
    /// and a step cut short is done again. Returns whether work is left.
    /// A step that fails (a removal, or one job) is logged and left for
    /// the next call, and never holds up the others: false once nothing
    /// is left but steps that failed.
    pub fn maintain(&mut self) -> Result<bool> {
        let removals: Vec<i64> = {
            let mut stmt = self
                .conn
                .prepare("SELECT account FROM account_removal ORDER BY account")?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for account in removals {
            match self.remove_step(account) {
                Ok(()) => return Ok(true),
                Err(e) => log::warn!("removing account {account}: {e}"),
            }
        }
        // Only the jobs this version knows: one a newer version queued
        // (the person went back to an older Piuma) stays for it.
        let jobs: Vec<(String, i64)> = {
            let mut stmt = self.conn.prepare(&format!(
                "SELECT job, cursor FROM maintenance
                  WHERE job IN {KNOWN_JOBS} OR job LIKE 'clear:%'
                  ORDER BY job"
            ))?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for (job, from) in jobs {
            match self.job_step(&job, from) {
                Ok(()) => return Ok(true),
                Err(e) => log::warn!("maintenance job {job}: {e}"),
            }
        }
        Ok(false)
    }

    /// One step of a job of [`Self::maintain`], from `from`.
    fn job_step(&mut self, job: &str, from: i64) -> Result<()> {
        let last: i64 =
            self.conn
                .query_row("SELECT COALESCE(MAX(rowid), 0) FROM message", [], |r| {
                    r.get(0)
                })?;
        let to = from + MAINTENANCE_ROWS;
        let tx = self.conn.transaction()?;
        let done = match job {
            "clean_previews" => {
                clean_previews(&tx, from, to)?;
                to >= last
            }
            "written_to" => {
                let sent: Vec<(i64, String, u32)> = {
                    let mut stmt = tx.prepare(
                        "SELECT account, mailbox, uid FROM message
                         WHERE rowid > ?1 AND rowid <= ?2 AND folder = 'sent'",
                    )?;
                    let rows =
                        stmt.query_map([from, to], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
                    rows.collect::<rusqlite::Result<_>>()?
                };
                let mut written = tx.prepare(NOTE_WRITTEN_TO_ONE)?;
                for (account, mailbox, uid) in sent {
                    written.execute(params![account, mailbox, uid])?;
                }
                to >= last
            }
            // Mail kept before `correspondent`: what comes, goes or
            // changes meanwhile is queued by its triggers, and counts the
            // same whichever is read first.
            "correspondents" => {
                let seen: Vec<Seen> = {
                    let mut stmt = tx.prepare(
                        "SELECT account, folder, newsletter, from_email, from_name, recipients,
                                received_at FROM message
                         WHERE rowid > ?1 AND rowid <= ?2 AND hidden = 0
                           AND account IN (SELECT id FROM account)
                           AND account NOT IN (SELECT account FROM account_removal)",
                    )?;
                    let rows = stmt.query_map([from, to], |r| Seen::read(r, false))?;
                    rows.collect::<rusqlite::Result<_>>()?
                };
                note_seen(&tx, &seen)?;
                to >= last
            }
            "list_mailto" => {
                let links: Vec<String> = {
                    let mut stmt = tx.prepare(
                        "SELECT unsubscribe FROM message
                         WHERE rowid > ?1 AND rowid <= ?2 AND unsubscribe LIKE '%mailto:%'",
                    )?;
                    let rows = stmt.query_map([from, to], |r| r.get(0))?;
                    rows.collect::<rusqlite::Result<_>>()?
                };
                let mut mailto = tx.prepare(NOTE_LIST_MAILTO)?;
                for address in links.iter().filter_map(|l| list_mailto(l)) {
                    mailto.execute([address])?;
                }
                to >= last
            }
            // The cursor holds the time before which bodies go (i64::MIN
            // when whole messages are kept for good). Mail a server search
            // brought goes first: it can be found and fetched again.
            "evict" => {
                let found_before =
                    crate::pending::now() - i64::from(KEEP_SERVER_FOUND_DAYS) * 86_400;
                let_go_of_server_found(&tx, None, found_before)? == 0
                    && let_go_of_bodies(&tx, None, from)? == 0
            }
            clear if clear.starts_with("clear:") => match clear[6..].parse::<i64>() {
                Ok(account) => {
                    let_go_of_server_found(&tx, Some(account), i64::MAX)? == 0
                        && let_go_of_bodies(&tx, Some(account), i64::MAX)? == 0
                }
                Err(_) => true,
            },
            // A clear: job with no account in it.
            _ => true,
        };
        if done {
            tx.execute("DELETE FROM maintenance WHERE job = ?1", [job])?;
        } else if job != "evict" && !job.starts_with("clear:") {
            tx.execute(
                "UPDATE maintenance SET cursor = ?2 WHERE job = ?1",
                params![job, to],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Runs [`Self::maintain`] until nothing is left; for tests and tools.
    #[doc(hidden)]
    pub fn maintain_all(&mut self) -> Result<()> {
        while self.maintain()? {}
        Ok(())
    }

    /// Whether background work is waiting.
    pub fn maintenance_pending(&self) -> Result<bool> {
        Ok(self.conn.query_row(
            &format!(
                "SELECT EXISTS (SELECT 1 FROM maintenance
                                 WHERE job IN {KNOWN_JOBS} OR job LIKE 'clear:%')
                     OR EXISTS (SELECT 1 FROM account_removal)"
            ),
            [],
            |r| r.get(0),
        )?)
    }

    /// One step of removing `account`: some of its messages, then what
    /// else was kept for it, then the account itself.
    fn remove_step(&mut self, account: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        // Mail written in it that hasn't gone is never removed with it
        // (a removal queued by an older version, or before it was
        // written): the account comes back, to send or delete it first.
        let (outbox, drafts) = unsent_in(&tx, AccountId(account))?;
        if outbox + drafts > 0 {
            tx.execute("DELETE FROM account_removal WHERE account = ?1", [account])?;
            // The people its mail knows, made again from the mail it
            // still has (they went when the removal began).
            tx.execute(
                "INSERT INTO correspondent_change (account, folder, newsletter, from_email,
                                                  from_name, recipients, received_at, gone)
                 SELECT account, folder, newsletter, from_email, from_name, recipients,
                        received_at, 0
                 FROM message WHERE account = ?1 AND hidden = 0",
                [account],
            )?;
            // Its address back, unless an account added since has it: then
            // it keeps the placeholder, which says it was removed.
            let address_taken = tx.execute(
                "UPDATE account SET email = substr(email, 1, instr(email, ' (removed ') - 1)
                 WHERE id = ?1 AND instr(email, ' (removed ') > 0
                   AND NOT EXISTS (
                       SELECT 1 FROM account other
                        WHERE other.id != account.id
                          AND lower(other.email) = lower(substr(account.email, 1, instr(account.email, ' (removed ') - 1)))",
                [account],
            )? == 0
                && tx.query_row(
                    "SELECT instr(email, ' (removed ') > 0 FROM account WHERE id = ?1",
                    [account],
                    |r| r.get::<_, bool>(0),
                )?;
            // Its password, sign-in and certificates went with the
            // removal: the app asks to sign in again ([`Self::take_restored`]).
            tx.execute(
                "INSERT OR REPLACE INTO setting (key, value) VALUES (?1, ?2)",
                params![
                    format!("{RESTORED}{account}"),
                    if address_taken { "address_taken" } else { "1" }
                ],
            )?;
            tx.commit()?;
            return Ok(());
        }
        // Through the primary key, newest rows last; the triggers and the
        // cascades of each message (its body, files, search entry, card)
        // run here, a step at a time.
        let removed = tx.execute(
            "DELETE FROM message WHERE rowid IN (
                 SELECT rowid FROM message WHERE account = ?1 LIMIT ?2)",
            params![account, REMOVAL_ROWS],
        )?;
        if removed == 0 {
            let ids = tx.execute(
                "DELETE FROM jmap_email WHERE rowid IN (
                     SELECT rowid FROM jmap_email WHERE account = ?1 LIMIT ?2)",
                params![account, REMOVAL_ROWS],
            )?;
            if ids == 0 {
                // The rest is small; this also ends the removal's own row.
                tx.execute("DELETE FROM account WHERE id = ?1", [account])?;
                forget_account_settings(&tx, AccountId(account))?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The accounts a removal gave back since the last call, because mail
    /// written in them hadn't gone (see [`Self::maintain`]), each once.
    /// They come back without their password or sign-in, which went with
    /// the removal: the app asks to sign in to them again.
    pub fn take_restored(&self) -> Result<Vec<Restored>> {
        let tx = self.conn.unchecked_transaction()?;
        let found: Vec<(String, String)> = {
            let mut stmt = tx.prepare(&format!(
                "SELECT key, value FROM setting WHERE key LIKE '{RESTORED}%' ORDER BY key"
            ))?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        // Asked after every step of the background work: no write when
        // there is nothing.
        if found.is_empty() {
            return Ok(Vec::new());
        }
        for (key, _) in &found {
            tx.execute("DELETE FROM setting WHERE key = ?1", [key])?;
        }
        tx.commit()?;
        Ok(found
            .into_iter()
            .filter_map(|(key, value)| {
                Some(Restored {
                    account: AccountId(key[RESTORED.len()..].parse().ok()?),
                    address_taken: value == "address_taken",
                })
            })
            .collect())
    }

    /// Schema version, useful for diagnostics.
    pub fn schema_version(&self) -> Result<usize> {
        let version: i64 = self
            .conn
            .pragma_query_value(None, "user_version", |row| row.get(0))?;
        Ok(version as usize)
    }

    /// Adds an account and returns its id. The id passed in is ignored.
    pub fn add_account(&self, account: &Account) -> Result<AccountId> {
        let none = || (None, None, None);
        let ((ih, ip, is), (sh, sp, ss), username, jmap_url) = match &account.kind {
            AccountKind::Imap {
                imap,
                smtp,
                username,
            } => (
                server_columns(imap),
                server_columns(smtp),
                Some(username.as_str()),
                None,
            ),
            AccountKind::Jmap {
                session_url,
                username,
            } => (
                none(),
                none(),
                Some(username.as_str()),
                Some(session_url.as_str()),
            ),
        };
        self.conn.execute(
            // Above every id an account ever had here: settings left by a
            // removed account can't fall to a new one.
            "INSERT INTO account (id, name, email, color, kind, imap_host, imap_port,
                                  imap_security, smtp_host, smtp_port, smtp_security, username,
                                  jmap_url, sender_name)
             VALUES (MAX(COALESCE((SELECT MAX(id) FROM account), 0),
                         COALESCE((SELECT next FROM account_id_floor), 0)) + 1,
                     ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                account.name,
                account.email,
                account.color,
                account.kind_tag(),
                ih,
                ip,
                is,
                sh,
                sp,
                ss,
                username,
                jmap_url,
                account.sender_name
            ],
        )?;
        Ok(AccountId(self.conn.last_insert_rowid()))
    }

    pub fn accounts(&self) -> Result<Vec<Account>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, email, color, kind, imap_host, imap_port, imap_security,
                    smtp_host, smtp_port, smtp_security, username, jmap_url, sender_name
             FROM account WHERE id NOT IN (SELECT account FROM account_removal) ORDER BY id",
        )?;
        let rows = stmt.query_map([], |r| {
            let server = |host: usize, port: usize, security: usize, default_port: u16| {
                Ok::<_, rusqlite::Error>(Server {
                    host: r.get::<_, Option<String>>(host)?.unwrap_or_default(),
                    port: r.get::<_, Option<u16>>(port)?.unwrap_or(default_port),
                    security: Security::from_tag(
                        r.get::<_, Option<String>>(security)?
                            .as_deref()
                            .unwrap_or("tls"),
                    ),
                })
            };
            Ok((
                AccountId(r.get(0)?),
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                server(5, 6, 7, 993)?,
                server(8, 9, 10, 465)?,
                r.get::<_, Option<String>>(11)?,
                r.get::<_, Option<String>>(12)?,
                r.get::<_, String>(13)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, name, email, color, kind, imap, smtp, username, jmap_url, sender_name) = row?;
            let kind = match kind.as_str() {
                "imap" => AccountKind::Imap {
                    imap,
                    smtp,
                    username: username.unwrap_or_else(|| email.clone()),
                },
                // Accounts from before the login was kept sign in with the
                // address.
                "jmap" => AccountKind::Jmap {
                    session_url: jmap_url.unwrap_or_default(),
                    username: username.unwrap_or_else(|| email.clone()),
                },
                // A kind a newer build added, synced from another device:
                // left out, not a failure of the whole list.
                other => {
                    log::warn!("account {}: unknown kind {other:?}, skipped", id.0);
                    continue;
                }
            };
            out.push(Account {
                id,
                name,
                email,
                sender_name,
                color,
                kind,
            });
        }
        Ok(out)
    }

    /// Changes an account's name, From name, color and servers; its
    /// address and its mail stay.
    pub fn update_account(&self, account: &Account) -> Result<()> {
        let none = || (None, None, None);
        let ((ih, ip, is), (sh, sp, ss), username, jmap_url) = match &account.kind {
            AccountKind::Imap {
                imap,
                smtp,
                username,
            } => (
                server_columns(imap),
                server_columns(smtp),
                Some(username.as_str()),
                None,
            ),
            AccountKind::Jmap {
                session_url,
                username,
            } => (
                none(),
                none(),
                Some(username.as_str()),
                Some(session_url.as_str()),
            ),
        };
        self.conn.execute(
            "UPDATE account SET name = ?1, color = ?2, kind = ?3, imap_host = ?4, imap_port = ?5,
                    imap_security = ?6, smtp_host = ?7, smtp_port = ?8, smtp_security = ?9,
                    username = ?10, jmap_url = ?11, sender_name = ?12
             WHERE id = ?13",
            params![
                account.name,
                account.color,
                account.kind_tag(),
                ih,
                ip,
                is,
                sh,
                sp,
                ss,
                username,
                jmap_url,
                account.sender_name,
                account.id.0
            ],
        )?;
        Ok(())
    }

    /// Removes an account and, through the foreign keys, all its mail,
    /// with every setting that names it, at once. With a big mailbox this
    /// holds the database for long: the app uses
    /// [`Self::start_removing_account`] instead.
    pub fn remove_account(&self, id: AccountId) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM account WHERE id = ?1", params![id.0])?;
        forget_account_settings(&tx, id)?;
        tx.commit()?;
        Ok(())
    }

    /// Takes an account off every list now and queues the removal of its
    /// mail here, done a few thousand messages at a time by
    /// [`Self::maintain`], and carried on at the next start if the app
    /// stops first. Its mail stays on the server. Refused while it still
    /// has mail written here that hasn't gone ([`Self::unsent`]): that is
    /// sent, or deleted, first, never removed with the account.
    pub fn start_removing_account(&self, id: AccountId) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        let (outbox, drafts) = unsent_in(&tx, id)?;
        if outbox + drafts > 0 {
            return Err(StoreError::Unsent { outbox, drafts });
        }
        tx.execute(
            "INSERT OR IGNORE INTO account_removal (account)
             SELECT id FROM account WHERE id = ?1",
            params![id.0],
        )?;
        // Its address is free at once, to add the account again.
        tx.execute(
            "UPDATE account SET email = email || ' (removed ' || id || ')'
             WHERE id = ?1 AND instr(email, ' (removed ') = 0",
            params![id.0],
        )?;
        // Its contacts are small: they go now, not with the mail. So do
        // the people its mail knew, no longer suggested.
        tx.execute("DELETE FROM address_book WHERE account = ?1", params![id.0])?;
        tx.execute(
            "DELETE FROM correspondent WHERE account = ?1",
            params![id.0],
        )?;
        tx.execute(
            "DELETE FROM correspondent_change WHERE account = ?1",
            params![id.0],
        )?;
        tx.commit()?;
        // The copy from before the last update still holds its mail.
        self.drop_update_backup();
        Ok(())
    }

    /// What would be lost with an account: messages written here that
    /// haven't gone yet (the outbox: waiting, on their way or refused; not
    /// the ones the server took, whose copy for Sent is still being filed,
    /// nor the ones that may have gone) and drafts waiting on this device.
    pub fn unsent(&self, id: AccountId) -> Result<(u32, u32)> {
        unsent_in(&self.conn, id)
    }

    /// The messages [`Self::unsent`] counts, outbox first, oldest first:
    /// what removing the account waits on.
    pub fn unsent_mail(&self, id: AccountId) -> Result<Vec<Unsent>> {
        let mut out: Vec<Unsent> = {
            let mut stmt = self.conn.prepare(&format!(
                "SELECT id, to_list, subject, state, queued_at FROM outbox
                  WHERE account = ?1 AND state IN {UNSENT_STATES}
                  ORDER BY id"
            ))?;
            let rows = stmt.query_map([id.0], |r| {
                Ok(Unsent {
                    id: r.get(0)?,
                    draft: false,
                    to: list(&r.get::<_, String>(1)?),
                    subject: r.get(2)?,
                    state: Some(crate::outbox::State::from_column(&r.get::<_, String>(3)?)),
                    at: r.get(4)?,
                })
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let drafts: Vec<(i64, Vec<u8>, i64)> = {
            let mut stmt = self.conn.prepare(
                "SELECT id, raw, saved_at FROM draft_waiting WHERE account = ?1 ORDER BY id",
            )?;
            let rows = stmt.query_map([id.0], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for (draft_id, raw, at) in drafts {
            let d = crate::imap::parse_draft(&raw);
            out.push(Unsent {
                id: draft_id,
                draft: true,
                to: d.to,
                subject: d.subject,
                state: None,
                at,
            });
        }
        Ok(out)
    }

    pub fn account(&self, id: AccountId) -> Result<Option<Account>> {
        Ok(self.accounts()?.into_iter().find(|a| a.id == id))
    }

    /// Inserts or updates messages in a single transaction.
    pub fn upsert_messages(&mut self, messages: &[MessageSummary]) -> Result<()> {
        let mut own: HashMap<AccountId, Vec<String>> = HashMap::new();
        // Receipts count only on certified mailboxes: anywhere else anyone
        // could write their headers.
        let mut certified: HashMap<AccountId, bool> = HashMap::new();
        for m in messages {
            if bare_reply(m).is_some() && !own.contains_key(&m.account) {
                own.insert(m.account, self.own_addresses(m.account)?);
            }
            if m.list.receipt.is_some() && !certified.contains_key(&m.account) {
                let pec = self.account(m.account)?.is_some_and(|a| pec::certified(&a));
                certified.insert(m.account, pec);
            }
        }
        let receipt_of = |m: &MessageSummary| -> bool {
            m.list.receipt.is_some() && certified.get(&m.account).copied().unwrap_or(false)
        };
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(&format!(
                "INSERT INTO message (account, mailbox, uid, from_name, from_email, subject, preview,
                                      received_at, flags, message_id, refs, reply_to, to_list,
                                      thread, newsletter, unsubscribe, one_click, list_checked,
                                      folder, recipients, bulk, envelope)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                         ?17, 1,
                         CASE WHEN ?2 = 'INBOX' AND ?18 THEN 'receipts'
                              WHEN ?2 = 'INBOX' THEN {} ELSE COALESCE(
                             (SELECT role FROM folder_role WHERE account = ?1 AND mailbox = ?2),
                             '') END, ?19, ?20, ?21)
                 ON CONFLICT (account, mailbox, uid) DO UPDATE SET
                    from_name = excluded.from_name, from_email = excluded.from_email,
                    subject = excluded.subject, preview = excluded.preview,
                    received_at = excluded.received_at, flags = excluded.flags,
                    message_id = excluded.message_id, refs = excluded.refs,
                    reply_to = excluded.reply_to, to_list = excluded.to_list,
                    thread = excluded.thread, newsletter = excluded.newsletter,
                    unsubscribe = excluded.unsubscribe, one_click = excluded.one_click,
                    list_checked = 1, folder = excluded.folder,
                    recipients = excluded.recipients, bulk = excluded.bulk,
                    envelope = COALESCE(excluded.envelope, envelope)",
                inbox_zone("?5", "?15")
            ))?;
            // An update keeps `verified`: the proof was found in the body,
            // and a resync or a flag changing doesn't take it away.
            let mut receipt = tx.prepare(
                "INSERT INTO pec_receipt
                    (account, mailbox, uid, kind, refers, recipients, reason)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (account, mailbox, uid) DO UPDATE SET
                    kind = excluded.kind, refers = excluded.refers,
                    recipients = excluded.recipients, reason = excluded.reason",
            )?;
            let mut known = tx.prepare(
                "SELECT thread FROM message WHERE account = ?1 AND message_id = ?2 LIMIT 1",
            )?;
            let mut written = tx.prepare(NOTE_WRITTEN_TO_ONE)?;
            let mut mailto = tx.prepare(NOTE_LIST_MAILTO)?;
            // Messages that arrived before this one and took its id as their
            // thread (they only knew their parent) join this one's thread.
            let mut merge = tx.prepare(
                "UPDATE message SET thread = ?3 WHERE account = ?1 AND thread = ?2 AND ?2 <> ?3",
            )?;
            // A conversation muted under the id it had keeps its mute.
            let merge_muted = tx.prepare(
                "UPDATE OR IGNORE muted_thread SET thread = ?3
                 WHERE account = ?1 AND thread = ?2 AND ?2 <> ?3",
            )?;
            let mut merge_muted = merge_muted;
            // New mail in a muted conversation arrives read, and the server
            // is told so before the next look at its flags.
            let mut muted =
                tx.prepare("SELECT 1 FROM muted_thread WHERE account = ?1 AND thread = ?2")?;
            let mut kept = tx.prepare(
                "SELECT 1 FROM message WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            )?;
            let mut quieted = tx.prepare(
                "INSERT INTO pending_change (account, mailbox, uid, change, target)
                 VALUES (?1, ?2, ?3, 'seen', '')",
            )?;
            // Replies from clients that send no References: recent mail of
            // the account whose subject holds the reply's.
            let mut alike = tx.prepare(
                "SELECT thread, subject, from_email, recipients FROM message
                 WHERE account = ?1 AND received_at BETWEEN ?2 - ?3 AND ?2
                   AND NOT (mailbox = ?4 AND uid = ?5) AND thread IS NOT NULL
                   AND instr(lower(subject), lower(?6)) > 0
                 ORDER BY received_at DESC LIMIT 20",
            )?;
            for m in messages {
                let mut thread = thread_of(m, |id| {
                    known
                        .query_row(params![m.account.0, id], |r| r.get::<_, String>(0))
                        .optional()
                })?;
                if let Some(bare) = bare_reply(m) {
                    let found = alike
                        .query_map(
                            params![
                                m.account.0,
                                m.received_at,
                                SUBJECT_THREAD_DAYS * 86_400,
                                m.mailbox,
                                m.uid,
                                bare
                            ],
                            |r| {
                                Ok((
                                    r.get::<_, String>(0)?,
                                    r.get::<_, String>(1)?,
                                    r.get::<_, String>(2)?,
                                    r.get::<_, String>(3)?,
                                ))
                            },
                        )?
                        .filter_map(|r| r.ok())
                        .find(|(_, subject, from, to)| {
                            crate::brief::bare_subject(subject).eq_ignore_ascii_case(&bare)
                                && talked(m, from, to, &own[&m.account])
                        });
                    if let Some((t, ..)) = found {
                        thread = t;
                    }
                }
                if !m.reply.message_id.is_empty() {
                    merge.execute(params![m.account.0, m.reply.message_id, thread])?;
                    merge_muted.execute(params![m.account.0, m.reply.message_id, thread])?;
                }
                let quiet = !m.flags.seen
                    && muted.exists(params![m.account.0, thread])?
                    && !kept.exists(params![m.account.0, m.mailbox, m.uid])?;
                let flags = Flags {
                    seen: m.flags.seen || quiet,
                    ..m.flags
                };
                stmt.execute(params![
                    m.account.0,
                    m.mailbox,
                    m.uid,
                    m.from_name,
                    m.from_email,
                    m.subject,
                    m.preview,
                    m.received_at,
                    flags.to_bits(),
                    m.reply.message_id,
                    m.reply.references,
                    m.reply.reply_to,
                    m.to,
                    thread,
                    m.list.newsletter,
                    m.list.unsubscribe,
                    m.list.one_click,
                    receipt_of(m),
                    m.reply.recipients,
                    m.list.bulk,
                    m.reply
                        .envelope
                        .as_ref()
                        .map(crate::envelope::Envelope::to_json)
                ])?;
                if quiet {
                    quieted.execute(params![m.account.0, m.mailbox, m.uid])?;
                }
                if !m.reply.recipients.is_empty() {
                    written.execute(params![m.account.0, m.mailbox, m.uid])?;
                }
                if let Some(address) = list_mailto(&m.list.unsubscribe) {
                    mailto.execute([address])?;
                }
                if let Some(r) = m.list.receipt.as_ref().filter(|_| receipt_of(m)) {
                    receipt.execute(params![
                        m.account.0,
                        m.mailbox,
                        m.uid,
                        r.kind.tag(),
                        r.refers,
                        serde_json::to_string(&r.recipients).unwrap_or_default(),
                        r.reason
                    ])?;
                }
            }
        }
        // The people this mail knows, for the suggestions as an address
        // is typed: as much work as the mail that came.
        while note_correspondents(&tx)? {}
        tx.commit()?;
        Ok(())
    }

    /// Brings the people the mail knows up to date with what came, went
    /// or changed since (see `correspondent`). Only on the connection that
    /// writes: a reader ([`Self::open_reader`]) sees them as they were when
    /// the writer last brought them up to date.
    fn note_correspondents(&self) -> Result<()> {
        if self.reader {
            return Ok(());
        }
        let waiting: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM correspondent_change)",
            [],
            |r| r.get(0),
        )?;
        if waiting {
            let tx = self.conn.unchecked_transaction()?;
            while note_correspondents(&tx)? {}
            tx.commit()?;
        }
        Ok(())
    }

    /// Hides a message from every list while an action on it can still be
    /// undone, or shows it again.
    pub fn set_hidden(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        hidden: bool,
    ) -> Result<()> {
        self.conn.execute(
            &format!(
                "UPDATE message SET hidden = CASE WHEN ?4 THEN 1 ELSE {SHOWN} END
                  WHERE account = ?1 AND mailbox = ?2 AND uid = ?3"
            ),
            params![account.0, mailbox, uid, hidden],
        )?;
        Ok(())
    }

    /// Replaces an account's folder list, in tree order, and forgets the
    /// messages of folders that are gone.
    pub fn set_account_folders(&self, account: AccountId, folders: &[AccountFolder]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM account_folder WHERE account = ?1",
            params![account.0],
        )?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO account_folder
                    (account, mailbox, name, depth, position, selectable, unread, total,
                     subscribed, delimiter)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?;
            for (i, f) in folders.iter().enumerate() {
                stmt.execute(params![
                    account.0,
                    f.mailbox,
                    f.name,
                    f.depth,
                    i as u32,
                    f.selectable,
                    f.unread,
                    f.total,
                    f.subscribed,
                    f.delimiter
                ])?;
            }
        }
        // Trash and spam are no own folders, but their mail shows when
        // they are opened.
        tx.execute(
            "DELETE FROM message WHERE account = ?1 AND folder = '' AND mailbox <> 'INBOX'
               AND mailbox NOT IN (SELECT mailbox FROM account_folder WHERE account = ?1)
               AND mailbox NOT IN (SELECT mailbox FROM folder_role WHERE account = ?1)
               AND mailbox NOT IN (SELECT value FROM setting WHERE key IN (?2, ?3))",
            params![
                account.0,
                format!("account.{}.junk", account.0),
                format!("account.{}.trash", account.0)
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Lists a folder just made, after the others, until the next look at
    /// the server puts it in its place.
    pub fn add_account_folder(&self, account: AccountId, folder: &AccountFolder) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO account_folder
                (account, mailbox, name, depth, position, selectable, unread, total,
                 subscribed, delimiter)
             VALUES (?1, ?2, ?3, ?4,
                     (SELECT COALESCE(MAX(position) + 1, 0) FROM account_folder WHERE account = ?1),
                     ?5, ?6, ?7, ?8, ?9)",
            params![
                account.0,
                folder.mailbox,
                folder.name,
                folder.depth,
                folder.selectable,
                folder.unread,
                folder.total,
                folder.subscribed,
                folder.delimiter
            ],
        )?;
        Ok(())
    }

    /// An account's own folders (not Inbox, Sent, Archive, Drafts, Trash
    /// or Junk), in the server's tree order, siblings in the order the
    /// person dragged them into.
    pub fn account_folders(&self, account: AccountId) -> Result<Vec<AccountFolder>> {
        let mut stmt = self.conn.prepare(
            "SELECT f.mailbox, f.name, f.depth, f.selectable, f.unread, f.total, o.rank,
                    f.subscribed, f.delimiter
               FROM account_folder f
               LEFT JOIN folder_order o ON o.account = f.account AND o.mailbox = f.mailbox
              WHERE f.account = ?1 ORDER BY f.position",
        )?;
        let rows = stmt.query_map(params![account.0], |r| {
            Ok((
                AccountFolder {
                    mailbox: r.get(0)?,
                    name: shown_folder_name(r.get(1)?),
                    depth: r.get(2)?,
                    selectable: r.get(3)?,
                    unread: r.get(4)?,
                    total: r.get(5)?,
                    subscribed: r.get(7)?,
                    delimiter: r.get(8)?,
                },
                r.get::<_, Option<i64>>(6)?,
            ))
        })?;
        let rows = rows.collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(arrange(&rows))
    }

    /// Keeps the order the person gave some sibling folders (each with
    /// its subfolders under it), first to last.
    pub fn set_folder_order(&self, account: AccountId, mailboxes: &[String]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO folder_order (account, mailbox, rank) VALUES (?1, ?2, ?3)",
            )?;
            for (i, mailbox) in mailboxes.iter().enumerate() {
                stmt.execute(params![account.0, mailbox, i as i64])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// One server folder of one account as conversations, newest first.
    pub fn mailbox_page(
        &self,
        account: AccountId,
        mailbox: &str,
        filter: ListFilter,
        offset: u32,
        limit: u32,
    ) -> Result<Vec<Conversation>> {
        let newest = if filter.flat { "1" } else { NEWEST_IN_MAILBOX };
        let order = filter.order.sql();
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT m.account, m.mailbox, m.uid, m.from_name, m.from_email, m.subject, m.preview,
                    m.received_at, m.flags, m.message_id, m.refs, m.reply_to, m.to_list,
                    m.thread,
                    (SELECT COUNT(DISTINCT CASE WHEN t.message_id <> '' THEN t.message_id
                                                ELSE t.mailbox || '/' || t.uid END)
                     FROM message t
                     WHERE t.account = m.account AND t.thread = m.thread AND t.hidden = 0
                       AND t.folder <> 'drafts')
             FROM message m
             WHERE m.account = ?1 AND m.mailbox = ?2 AND m.hidden = 0
               AND {newest}
             ORDER BY {order}
             LIMIT ?3 OFFSET ?4"
        ))?;
        let rows = stmt.query_map(params![account.0, mailbox, limit, offset], |r| {
            Ok(Conversation {
                latest: row_to_summary(r)?,
                thread: r.get(13)?,
                messages: r.get(14)?,
            })
        })?;
        Ok(as_listed(
            &filter,
            rows.collect::<std::result::Result<_, _>>()?,
        ))
    }

    /// How many conversations of one account's folder had their newest
    /// message there in [from, to), in seconds.
    pub fn mailbox_count_between(
        &self,
        account: AccountId,
        mailbox: &str,
        filter: ListFilter,
        from: i64,
        to: i64,
    ) -> Result<u32> {
        let newest = if filter.flat { "1" } else { NEWEST_IN_MAILBOX };
        Ok(self.conn.query_row(
            &format!(
                "SELECT COUNT(*) FROM message m
                 WHERE m.account = ?1 AND m.mailbox = ?2 AND m.hidden = 0
                   AND m.received_at >= ?3 AND m.received_at < ?4
                   AND {newest}"
            ),
            params![account.0, mailbox, from, to],
            |r| r.get(0),
        )?)
    }

    /// How many conversations [`Store::mailbox_page`] lists.
    pub fn mailbox_count(
        &self,
        account: AccountId,
        mailbox: &str,
        filter: ListFilter,
    ) -> Result<u32> {
        let newest = if filter.flat { "1" } else { NEWEST_IN_MAILBOX };
        let sql = format!(
            "SELECT COUNT(*) FROM message m
             WHERE m.account = ?1 AND m.mailbox = ?2 AND m.hidden = 0
               AND {newest}"
        );
        let key = format!("{sql}|{}|{mailbox}", account.0);
        self.cached_count(key, || {
            Ok(self
                .conn
                .query_row(&sql, params![account.0, mailbox], |r| r.get(0))?)
        })
    }

    /// Shows every hidden message again: an action that never reached the
    /// server (the app quit inside the Undo window) is simply not done.
    /// Messages moved while offline (to Archive, Trash, spam, Snoozed, a
    /// folder, or back from Snoozed) stay hidden: that move is still on
    /// its way.
    pub fn unhide_all(&self) -> Result<()> {
        self.conn.execute(
            &format!(
                "UPDATE message SET hidden = {SHOWN} WHERE hidden = 1 AND NOT EXISTS (
                    SELECT 1 FROM pending_change p
                     WHERE p.account = message.account AND p.mailbox = message.mailbox
                       AND p.uid = message.uid AND p.change IN ({HIDING}))"
            ),
            [],
        )?;
        Ok(())
    }

    /// Queues the archiving of an account's read newsletters that
    /// arrived before `before`, and hides them meanwhile. Returns how many.
    pub fn queue_newsletter_archive(
        &self,
        account: AccountId,
        before: i64,
        read: bool,
    ) -> Result<usize> {
        let tx = self.conn.unchecked_transaction()?;
        let queued = tx.execute(
            "INSERT INTO pending_change (account, mailbox, uid, change, target)
             SELECT account, mailbox, uid, 'archive', '' FROM message m
             WHERE account = ?1 AND folder = 'newsletters' AND hidden = 0 AND (flags & 1) = ?3
               AND received_at < ?2 AND NOT EXISTS (
                   SELECT 1 FROM pending_change p
                   WHERE p.account = m.account AND p.mailbox = m.mailbox AND p.uid = m.uid)",
            params![account.0, before, read as i64],
        )?;
        tx.execute(
            "UPDATE message SET hidden = 1
             WHERE account = ?1 AND folder = 'newsletters' AND hidden = 0 AND EXISTS (
                 SELECT 1 FROM pending_change p
                 WHERE p.account = message.account AND p.mailbox = message.mailbox
                   AND p.uid = message.uid AND p.change = 'archive')",
            params![account.0],
        )?;
        tx.commit()?;
        Ok(queued)
    }

    /// Every label, in the person's order.
    pub fn labels(&self) -> Result<Vec<Label>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, name, color, keyword FROM label ORDER BY rank, id")?;
        let rows = stmt
            .query_map([], |r| {
                Ok(Label {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    color: r.get(2)?,
                    keyword: r.get(3)?,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        Ok(rows)
    }

    /// The color a new label gets: the first of the five used least.
    pub fn next_label_color(&self) -> Result<&'static str> {
        let used: Vec<String> = self.labels()?.into_iter().map(|l| l.color).collect();
        let count = |c: &str| used.iter().filter(|u| *u == c).count();
        Ok(crate::label::COLORS
            .iter()
            .min_by_key(|c| count(c))
            .copied()
            .unwrap_or(crate::label::COLORS[0]))
    }

    /// Makes a label, or finds the one with that name (in any case).
    /// Its keyword comes from the name, made unique; an unknown color
    /// takes the next free one.
    pub fn add_label(&self, name: &str, color: &str) -> Result<Label> {
        let name = name.trim();
        if let Some(found) = self
            .labels()?
            .into_iter()
            .find(|l| l.name.to_lowercase() == name.to_lowercase())
        {
            return Ok(found);
        }
        let color = if crate::label::COLORS.contains(&color) {
            color
        } else {
            self.next_label_color()?
        };
        let base = crate::label::keyword_for(name);
        let taken: HashSet<String> = self.labels()?.into_iter().map(|l| l.keyword).collect();
        let keyword = (1..)
            .map(|n| {
                if n == 1 {
                    base.clone()
                } else {
                    format!("{base}_{n}")
                }
            })
            .find(|k| !taken.contains(k))
            .unwrap_or(base);
        self.conn.execute(
            "INSERT INTO label (name, color, keyword, rank)
             VALUES (?1, ?2, ?3, (SELECT COALESCE(MAX(rank), 0) + 1 FROM label))",
            params![name, color, keyword],
        )?;
        Ok(Label {
            id: self.conn.last_insert_rowid(),
            name: name.to_owned(),
            color: color.to_owned(),
            keyword,
        })
    }

    /// Renames a label or changes its color; its keyword stays, so the
    /// mail keeps it.
    pub fn update_label(&self, id: i64, name: &str, color: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE label SET name = ?2, color = CASE WHEN ?3 IN ('amber', 'teal', 'coral', 'blue', 'violet')
                                                     THEN ?3 ELSE color END
              WHERE id = ?1",
            params![id, name.trim(), color],
        )?;
        Ok(())
    }

    /// Deletes a label: it leaves every message here, and the server
    /// is told for each.
    pub fn remove_label(&self, id: i64) -> Result<()> {
        let Some(keyword) = self
            .conn
            .query_row(
                "SELECT keyword FROM label WHERE id = ?1",
                params![id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        else {
            return Ok(());
        };
        let labelled = self.labelled(&keyword)?;
        for (account, mailbox, uid) in labelled {
            self.label_message(account, &mailbox, uid, &keyword, false)?;
        }
        self.conn
            .execute("DELETE FROM label WHERE id = ?1", params![id])?;
        // Its rules have nothing left to put on.
        self.conn.execute(
            "DELETE FROM rule WHERE action = 'label' AND target = ?1",
            params![keyword],
        )?;
        Ok(())
    }

    /// The messages that carry a label's keyword.
    fn labelled(&self, keyword: &str) -> Result<Vec<(AccountId, String, u32)>> {
        let mut stmt = self.conn.prepare(
            "SELECT account, mailbox, uid FROM message_labels
              WHERE instr(' ' || labels || ' ', ' ' || ?1 || ' ') > 0",
        )?;
        let rows = stmt
            .query_map(params![keyword], |r| {
                Ok((AccountId(r.get(0)?), r.get(1)?, r.get(2)?))
            })?
            .collect::<std::result::Result<_, _>>()?;
        Ok(rows)
    }

    /// A message's label keywords.
    pub fn message_labels(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
    ) -> Result<Vec<String>> {
        let labels: Option<String> = self
            .conn
            .query_row(
                "SELECT labels FROM message_labels WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                |r| r.get(0),
            )
            .optional()?;
        Ok(labels
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_owned)
            .collect())
    }

    /// Puts a label on a message or takes it off: here at once, then on
    /// the server, unless the account keeps its labels on this device.
    pub fn label_message(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        keyword: &str,
        add: bool,
    ) -> Result<()> {
        let mut labels = self.message_labels(account, mailbox, uid)?;
        labels.retain(|k| k != keyword);
        if add {
            labels.push(keyword.to_owned());
        }
        self.keep_labels(account, mailbox, uid, &labels.join(" "))?;
        if !self.labels_local(account)? {
            self.queue_change(
                account,
                mailbox,
                uid,
                Change::Label {
                    keyword: keyword.to_owned(),
                    add,
                },
            )?;
        }
        Ok(())
    }

    /// What the server says each message's keywords are. Changes still
    /// waiting to be sent win, and an account whose server keeps no
    /// keywords keeps its labels as they are here.
    pub fn set_server_labels(
        &self,
        account: AccountId,
        mailbox: &str,
        keywords: &[(u32, Vec<String>)],
    ) -> Result<()> {
        if keywords.is_empty() || self.labels_local(account)? {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut waiting = tx.prepare(
                "SELECT change, target FROM pending_change
                  WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND change IN ('label', 'unlabel')
                  ORDER BY id",
            )?;
            let mut keep = tx.prepare(LABELS_KEEP)?;
            let mut drop = tx.prepare(LABELS_DROP)?;
            for (uid, kws) in keywords {
                let mut labels: Vec<String> = kws
                    .iter()
                    .filter(|k| crate::label::may_be_label(k))
                    .map(|k| k.to_lowercase())
                    .collect();
                let changes = waiting
                    .query_map(params![account.0, mailbox, uid], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                for (change, keyword) in changes {
                    labels.retain(|k| *k != keyword);
                    if change == "label" {
                        labels.push(keyword);
                    }
                }
                labels.sort();
                labels.dedup();
                if labels.is_empty() {
                    drop.execute(params![account.0, mailbox, uid])?;
                } else {
                    keep.execute(params![account.0, mailbox, uid, labels.join(" ")])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Keeps a message's label keywords, if the message is here.
    fn keep_labels(&self, account: AccountId, mailbox: &str, uid: u32, labels: &str) -> Result<()> {
        if labels.is_empty() {
            self.conn
                .execute(LABELS_DROP, params![account.0, mailbox, uid])?;
        } else {
            self.conn
                .execute(LABELS_KEEP, params![account.0, mailbox, uid, labels])?;
        }
        Ok(())
    }

    /// The account's server refuses keywords: its labels stay on this
    /// device, and what waited to be sent is dropped.
    pub fn set_labels_local(&self, account: AccountId) -> Result<()> {
        self.set_setting(&format!("labels.local.{}", account.0), "1")?;
        self.conn.execute(
            "DELETE FROM pending_change WHERE account = ?1 AND change IN ('label', 'unlabel')",
            params![account.0],
        )?;
        Ok(())
    }

    /// Remembers the account's spam folder, by its server name, or that
    /// it has none.
    pub fn set_junk_mailbox(&self, account: AccountId, mailbox: Option<&str>) -> Result<()> {
        self.set_setting(
            &format!("account.{}.junk", account.0),
            mailbox.unwrap_or_default(),
        )
    }

    /// The account's spam folder, once a sync found one.
    pub fn junk_mailbox(&self, account: AccountId) -> Result<Option<String>> {
        Ok(self
            .setting(&format!("account.{}.junk", account.0))?
            .filter(|m| !m.is_empty()))
    }

    /// Whether the account keeps its labels on this device only.
    pub fn labels_local(&self, account: AccountId) -> Result<bool> {
        Ok(self
            .setting(&format!("labels.local.{}", account.0))?
            .as_deref()
            == Some("1"))
    }

    /// Every message with a label, from every account and folder but the
    /// trash, newest first.
    pub fn labelled_messages(&self, keyword: &str) -> Result<Vec<MessageSummary>> {
        self.labelled_page(keyword, 0, u32::MAX)
    }

    /// Rows `offset..offset+limit` of [`Self::labelled_messages`]: a label
    /// the server keeps (a Gmail label) can hold tens of thousands. Walks
    /// the labelled messages only (`message_labels` first, CROSS JOIN), so
    /// a page costs what the labels hold, not the whole mailbox.
    pub fn labelled_page(
        &self,
        keyword: &str,
        offset: u32,
        limit: u32,
    ) -> Result<Vec<MessageSummary>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT m.account, m.mailbox, m.uid, m.from_name, m.from_email, m.subject, m.preview,
                    m.received_at, m.flags, m.message_id, m.refs, m.reply_to, m.to_list
               {LABELLED}
              ORDER BY m.received_at DESC, m.uid DESC
              LIMIT ?2 OFFSET ?3"
        ))?;
        let rows = stmt
            .query_map(params![keyword, limit, offset], row_to_summary)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// How many rows [`Self::labelled_messages`] has.
    pub fn labelled_count(&self, keyword: &str) -> Result<u32> {
        Ok(self.conn.query_row(
            &format!("SELECT COUNT(*) {LABELLED}"),
            params![keyword],
            |r| r.get(0),
        )?)
    }

    /// How many messages carry each label, by its id, outside the trash.
    pub fn label_counts(&self) -> Result<Vec<(i64, usize)>> {
        let mut stmt = self.conn.prepare(
            "SELECT l.id, (SELECT COUNT(*) FROM message_labels ml
                             JOIN message m USING (account, mailbox, uid)
                            WHERE m.hidden = 0 AND m.folder <> 'trash'
                              AND instr(' ' || ml.labels || ' ', ' ' || l.keyword || ' ') > 0)
               FROM label l ORDER BY l.rank, l.id",
        )?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as usize)))?
            .collect::<std::result::Result<_, _>>()?;
        Ok(rows)
    }

    /// Keeps a change to send when the server can be reached. A newer
    /// read or unread replaces an older one.
    pub fn queue_change(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        change: Change,
    ) -> Result<()> {
        if let Change::Seen(_) = &change {
            self.conn.execute(
                "DELETE FROM pending_change WHERE account = ?1 AND mailbox = ?2 AND uid = ?3
                   AND change IN ('seen', 'unseen')",
                params![account.0, mailbox, uid],
            )?;
        }
        if let Change::Flag(_) = &change {
            self.conn.execute(
                "DELETE FROM pending_change WHERE account = ?1 AND mailbox = ?2 AND uid = ?3
                   AND change IN ('flag', 'unflag')",
                params![account.0, mailbox, uid],
            )?;
        }
        if let Change::Label { keyword, .. } = &change {
            self.conn.execute(
                "DELETE FROM pending_change WHERE account = ?1 AND mailbox = ?2 AND uid = ?3
                   AND change IN ('label', 'unlabel') AND target = ?4",
                params![account.0, mailbox, uid, keyword],
            )?;
        }
        self.conn.execute(
            "INSERT INTO pending_change (account, mailbox, uid, change, target)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![account.0, mailbox, uid, change.tag(), change.target()],
        )?;
        Ok(())
    }

    /// An account's waiting changes, oldest first.
    pub fn pending_changes(&self, account: AccountId) -> Result<Vec<Pending>> {
        self.due_changes(account, i64::MAX)
    }

    /// Makes every waiting change of an account due now, as if its wait
    /// were over. For tests, which can't wait a minute.
    #[doc(hidden)]
    pub fn retry_changes_now(&self, account: AccountId) -> Result<()> {
        self.conn.execute(
            "UPDATE pending_change SET next_try_at = 0 WHERE account = ?1",
            params![account.0],
        )?;
        Ok(())
    }

    /// An account's waiting changes whose next try is due at `now`,
    /// oldest first.
    pub fn due_changes(&self, account: AccountId, now: i64) -> Result<Vec<Pending>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, mailbox, uid, change, attempts, target FROM pending_change
              WHERE account = ?1 AND next_try_at <= ?2 ORDER BY id",
        )?;
        let rows = stmt.query_map(params![account.0, now], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, u32>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, u32>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, mailbox, uid, tag, attempts, target) = row?;
            if let Some(change) = Change::from_tag(&tag, target) {
                out.push(Pending {
                    id,
                    mailbox,
                    uid,
                    change,
                    attempts,
                });
            }
        }
        Ok(out)
    }

    /// Forgets changes the server now has.
    pub fn drop_changes(&self, ids: &[i64]) -> Result<()> {
        let mut stmt = self
            .conn
            .prepare("DELETE FROM pending_change WHERE id = ?1")?;
        for id in ids {
            stmt.execute(params![id])?;
        }
        Ok(())
    }

    /// Counts a failed try at `now` and puts the next one off (a minute,
    /// doubling, at most an hour). A change is given up after
    /// [`REFUSED_ATTEMPTS`] tries the server refused for good, or after
    /// [`MAX_ATTEMPTS`] tries over at least [`GIVE_UP_AFTER`] otherwise: a
    /// message it had hidden shows again, and the next sync puts its flags
    /// back to the server's. Returns how many were given up.
    pub fn failed_changes(&self, ids: &[i64], now: i64, refusal: Refusal) -> Result<usize> {
        let tx = self.conn.unchecked_transaction()?;
        let mut given_up = 0;
        for id in ids {
            let Some(attempts) = tx
                .query_row(
                    "UPDATE pending_change
                        SET attempts = attempts + 1, failing_since = COALESCE(failing_since, ?2)
                      WHERE id = ?1 RETURNING attempts",
                    params![id, now],
                    |r| r.get::<_, u32>(0),
                )
                .optional()?
            else {
                continue;
            };
            let failing_since: i64 = tx.query_row(
                "SELECT failing_since FROM pending_change WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )?;
            let give_up = match refusal {
                Refusal::Permanent => attempts >= REFUSED_ATTEMPTS,
                Refusal::Temporary => {
                    attempts >= MAX_ATTEMPTS && now - failing_since >= GIVE_UP_AFTER
                }
            };
            if !give_up {
                tx.execute(
                    "UPDATE pending_change SET next_try_at = ?2 WHERE id = ?1",
                    params![id, now + crate::pending::retry_after(attempts)],
                )?;
                continue;
            }
            tx.execute(
                &format!(
                    "UPDATE message SET hidden = {SHOWN} WHERE EXISTS (
                        SELECT 1 FROM pending_change p
                         WHERE p.id = ?1
                           AND p.account = message.account AND p.mailbox = message.mailbox
                           AND p.uid = message.uid AND p.change IN ({HIDING}))"
                ),
                params![id],
            )?;
            tx.execute("DELETE FROM pending_change WHERE id = ?1", params![id])?;
            given_up += 1;
        }
        tx.commit()?;
        Ok(given_up)
    }

    /// A folder's messages were renumbered (its UIDVALIDITY changed) while
    /// changes waited for them: those changes are dropped, since their
    /// numbers now name other messages, and the messages they had hidden
    /// show again. The next sync rebuilds the folder.
    pub fn drop_renumbered(&self, account: AccountId, mailbox: &str) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            &format!(
                "UPDATE message SET hidden = {SHOWN}
              WHERE account = ?1 AND mailbox = ?2 AND hidden = 1 AND EXISTS (
                  SELECT 1 FROM pending_change p
                   WHERE p.account = message.account AND p.mailbox = message.mailbox
                     AND p.uid = message.uid)"
            ),
            params![account.0, mailbox],
        )?;
        tx.execute(
            "DELETE FROM pending_change WHERE account = ?1 AND mailbox = ?2",
            params![account.0, mailbox],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Forgets the read or unread change queued for messages once their
    /// server has it. A newer one the other way stays.
    pub fn settle_seen(
        &self,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        seen: bool,
    ) -> Result<()> {
        let tag = Change::Seen(seen).tag();
        let mut stmt = self.conn.prepare(
            "DELETE FROM pending_change
              WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND change = ?4",
        )?;
        for uid in uids {
            stmt.execute(params![account.0, mailbox, uid, tag])?;
        }
        Ok(())
    }

    /// Changes a message's flags (optimistic: locally first, then on the
    /// server).
    pub fn set_flags(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        flags: Flags,
    ) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE message SET flags = ?4 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            params![account.0, mailbox, uid, flags.to_bits()],
        )?;
        Ok(n == 1)
    }

    /// Marks a message read or unread, keeping its other flags.
    pub fn set_seen(&self, account: AccountId, mailbox: &str, uid: u32, seen: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE message SET flags = CASE WHEN ?4 THEN flags | 1 ELSE flags & ~1 END
             WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            params![account.0, mailbox, uid, seen],
        )?;
        Ok(())
    }

    pub fn message(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
    ) -> Result<Option<MessageSummary>> {
        Ok(self
            .conn
            .query_row(
                "SELECT account, mailbox, uid, from_name, from_email, subject, preview, received_at, flags,
                    message_id, refs, reply_to, to_list
                 FROM message WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                row_to_summary,
            )
            .optional()?)
    }

    /// The message of a folder with this Message-ID, newest first.
    pub fn uid_of(
        &self,
        account: AccountId,
        mailbox: &str,
        message_id: &str,
    ) -> Result<Option<u32>> {
        Ok(self
            .conn
            .query_row(
                "SELECT uid FROM message
                 WHERE account = ?1 AND mailbox = ?2 AND message_id = ?3
                 ORDER BY uid DESC LIMIT 1",
                params![account.0, mailbox, message_id],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// The conversation a message belongs to, empty when it has none.
    pub fn thread_of(&self, account: AccountId, mailbox: &str, uid: u32) -> Result<String> {
        Ok(self
            .conn
            .query_row(
                "SELECT thread FROM message WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
            .unwrap_or_default())
    }

    /// Which of the shared folders a message is in (Sent, Archive, …),
    /// None for one of the account's own folders.
    pub fn folder_of(&self, account: AccountId, mailbox: &str, uid: u32) -> Result<Option<Folder>> {
        Ok(self
            .conn
            .query_row(
                "SELECT folder FROM message WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .and_then(|tag| Folder::from_tag(&tag)))
    }

    /// A unified list: `folder` of every account, newest first.
    /// `before` is the cursor for the next page.
    pub fn unified(
        &self,
        folder: Folder,
        before: Option<i64>,
        limit: u32,
    ) -> Result<Vec<MessageSummary>> {
        let mut stmt = self.conn.prepare(
            "SELECT account, mailbox, uid, from_name, from_email, subject, preview, received_at, flags,
                    message_id, refs, reply_to, to_list
             FROM message
             WHERE folder = ?1 AND hidden = 0 AND received_at < ?2
             ORDER BY received_at DESC, account, uid DESC
             LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            params![folder.tag(), before.unwrap_or(i64::MAX), limit],
            row_to_summary,
        )?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Same order as [`Store::unified`], addressed by position: what a
    /// virtualized list needs to draw any row of a 50,000-message inbox.
    pub fn unified_page(
        &self,
        folder: Folder,
        offset: u32,
        limit: u32,
    ) -> Result<Vec<MessageSummary>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT account, mailbox, uid, from_name, from_email, subject, preview, received_at, flags,
                    message_id, refs, reply_to, to_list
             FROM message
             WHERE folder = ?1 AND hidden = 0
             ORDER BY received_at DESC, account, uid DESC
             LIMIT ?2 OFFSET ?3",
        )?;
        let rows = stmt.query_map(params![folder.tag(), limit, offset], row_to_summary)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn count(&self, folder: Folder) -> Result<u32> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM message WHERE folder = ?1 AND hidden = 0",
            params![folder.tag()],
            |r| r.get(0),
        )?)
    }

    /// How many messages of `folder` arrived in [from, to), in seconds.
    pub fn count_between(&self, folder: Folder, from: i64, to: i64) -> Result<u32> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM message
             WHERE folder = ?1 AND hidden = 0 AND received_at >= ?2 AND received_at < ?3",
            params![folder.tag(), from, to],
            |r| r.get(0),
        )?)
    }

    /// A unified list of conversations: one row per thread with a message
    /// in `folder`, its newest one there, newest first, addressed by
    /// position like [`Store::unified_page`].
    pub fn conversations_page(
        &self,
        folder: Folder,
        within: impl Into<Within>,
        section: impl Into<ListFilter>,
        offset: u32,
        limit: u32,
    ) -> Result<Vec<Conversation>> {
        let within = within.into();
        let filter = section.into();
        let section = section_sql(filter) + &within.sql();
        let dedupe = cross_account_sql(&within, &section, &filter);
        let newest = newest_sql(&filter);
        let order = filter.order.sql();
        let filter_sql = format!(
            "m.folder = ?1 AND m.hidden = 0 AND (?4 IS NULL OR m.account = ?4)
               AND {newest}{section}{dedupe}"
        );
        let account = within.account();
        let key = format!("{filter_sql}|{}|{account:?}", folder.tag());
        // From the nearest row a page drawn before ended at: the rows
        // above it are not walked again (see `Store::anchor`). Only in the
        // app's own order, newest first, which the anchor follows.
        let keyset = filter.order == ListOrder::Newest;
        let anchor = if keyset {
            self.anchor(&key, offset)?
        } else {
            None
        };
        let (skip, after) = match anchor {
            Some((at, row)) => (offset - at, Some(row)),
            None => (offset, None),
        };
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT m.account, m.mailbox, m.uid, m.from_name, m.from_email, m.subject, m.preview,
                    m.received_at, m.flags, m.message_id, m.refs, m.reply_to, m.to_list,
                    m.thread,
                    (SELECT COUNT(DISTINCT CASE WHEN t.message_id <> '' THEN t.message_id
                                                ELSE t.mailbox || '/' || t.uid END)
                     FROM message t
                     WHERE t.account = m.account AND t.thread = m.thread AND t.hidden = 0
                       AND t.folder <> 'drafts')
             FROM message m
             WHERE {filter_sql}{}
             ORDER BY {order}
             LIMIT ?2 OFFSET ?3",
            if after.is_some() { AFTER_ANCHOR } else { "" }
        ))?;
        let (at, by, uid) = after.unwrap_or_default();
        let read = |r: &rusqlite::Row<'_>| {
            Ok(Conversation {
                latest: row_to_summary(r)?,
                thread: r.get(13)?,
                messages: r.get(14)?,
            })
        };
        let rows: Vec<Conversation> = if after.is_some() {
            stmt.query_map(
                params![folder.tag(), limit, skip, account, at, by, uid],
                read,
            )?
            .collect::<std::result::Result<_, _>>()?
        } else {
            stmt.query_map(params![folder.tag(), limit, skip, account], read)?
                .collect::<std::result::Result<_, _>>()?
        };
        if let Some(last) = rows.last().filter(|_| keyset) {
            let last = &last.latest;
            self.note_anchor(
                &key,
                offset + rows.len() as u32,
                (last.received_at, last.account.0, last.uid),
            )?;
        }
        Ok(as_listed(&filter, rows))
    }

    /// The nearest place at or before `offset` where a page of the list
    /// `key` ended, with the order of its last row, while nothing was
    /// written since: the next page starts after that row (keyset paging)
    /// instead of walking every row above it again (OFFSET). Only on the
    /// reader, whose `data_version` says whether anything was written.
    fn anchor(&self, key: &str, offset: u32) -> Result<Option<(u32, RowKey)>> {
        if !self.reader || offset == 0 {
            return Ok(None);
        }
        let version: i64 = self
            .conn
            .pragma_query_value(None, "data_version", |r| r.get(0))?;
        let anchors = self.anchors.borrow();
        Ok(anchors
            .get(key)
            .filter(|(v, _)| *v == version)
            .and_then(|(_, at)| at.range(..=offset).next_back())
            .map(|(o, row)| (*o, *row)))
    }

    /// Remembers where a page of the list `key` ended (see [`Self::anchor`]).
    fn note_anchor(&self, key: &str, offset: u32, row: RowKey) -> Result<()> {
        if !self.reader {
            return Ok(());
        }
        let version: i64 = self
            .conn
            .pragma_query_value(None, "data_version", |r| r.get(0))?;
        let mut anchors = self.anchors.borrow_mut();
        if anchors.len() >= 32 && !anchors.contains_key(key) {
            anchors.clear();
        }
        let (v, at) = anchors
            .entry(key.to_owned())
            .or_insert_with(|| (version, Default::default()));
        if *v != version {
            *v = version;
            at.clear();
        }
        if at.len() < 4096 {
            at.insert(offset, row);
        }
        Ok(())
    }

    /// The visible server copies of a combined row. Single-account lists
    /// deliberately retain their existing folder/conversation semantics.
    pub fn combined_copies(
        &self,
        message: &MessageSummary,
        folder: Folder,
        within: &Within,
    ) -> Result<Vec<MessageSummary>> {
        if within.account().is_some() || message.reply.message_id.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT m.account, m.mailbox, m.uid, m.from_name, m.from_email, m.subject,
                    m.preview, m.received_at, m.flags, m.message_id, m.refs, m.reply_to, m.to_list
             FROM message m WHERE m.message_id = ?1 AND m.folder = ?2 AND m.hidden = 0 {}
             ORDER BY m.account, m.mailbox, m.uid",
            within.sql()
        ))?;
        let copies = stmt
            .query_map(
                params![message.reply.message_id, folder.tag()],
                row_to_summary,
            )?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        if copies.iter().any(|c| c.account != message.account) {
            Ok(copies)
        } else {
            Ok(Vec::new())
        }
    }

    /// Marks the exact copies supplied by a combined row, atomically.
    /// Server delivery still uses the existing per-account offline queue.
    pub fn set_copies_seen(&self, copies: &[(AccountId, String, u32)], seen: bool) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for (account, mailbox, uid) in copies {
            self.set_seen(*account, mailbox, *uid, seen)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// To then Cc are stored in recipient order by both protocol adapters.
    pub fn reply_copy(&self, copies: &[MessageSummary]) -> Result<usize> {
        let accounts = self.accounts()?;
        let recipients: String = self.conn.query_row(
            "SELECT recipients FROM message WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            params![copies[0].account.0, copies[0].mailbox, copies[0].uid],
            |r| r.get(0),
        )?;
        for recipient in recipients.split_whitespace() {
            for a in &accounts {
                if a.email.eq_ignore_ascii_case(recipient)
                    || self
                        .aliases(a.id)?
                        .iter()
                        .any(|alias| alias.eq_ignore_ascii_case(recipient))
                {
                    if let Some(i) = copies.iter().position(|c| c.account == a.id) {
                        return Ok(i);
                    }
                }
            }
        }
        Ok(accounts
            .iter()
            .find_map(|a| copies.iter().position(|c| c.account == a.id))
            .unwrap_or(0))
    }

    /// How many conversations have a message in `folder`, of one account
    /// or of all.
    pub fn conversation_count(
        &self,
        folder: Folder,
        within: impl Into<Within>,
        section: impl Into<ListFilter>,
    ) -> Result<u32> {
        let within = within.into();
        let filter = section.into();
        let section = section_sql(filter) + &within.sql();
        let dedupe = cross_account_sql(&within, &section, &filter);
        let newest = newest_sql(&filter);
        let sql = format!(
            "SELECT COUNT(*) FROM message m
             WHERE m.folder = ?1 AND m.hidden = 0 AND (?2 IS NULL OR m.account = ?2)
               AND {newest}{section}{dedupe}"
        );
        let key = format!("{sql}|{}|{:?}", folder.tag(), within.account());
        self.cached_count(key, || {
            Ok(self
                .conn
                .query_row(&sql, params![folder.tag(), within.account()], |r| r.get(0))?)
        })
    }

    /// How many conversations of `folder` had their newest message there
    /// in [from, to), in seconds.
    pub fn conversation_count_between(
        &self,
        folder: Folder,
        within: impl Into<Within>,
        section: impl Into<ListFilter>,
        from: i64,
        to: i64,
    ) -> Result<u32> {
        let within = within.into();
        let filter = section.into();
        let section = section_sql(filter) + &within.sql();
        let dedupe = cross_account_sql(&within, &section, &filter);
        let newest = newest_sql(&filter);
        let sql = format!(
            "SELECT COUNT(*) FROM message m
             WHERE m.folder = ?1 AND m.hidden = 0 AND m.received_at >= ?2
               AND m.received_at < ?3 AND (?4 IS NULL OR m.account = ?4)
               AND {newest}{section}{dedupe}"
        );
        let key = format!("{sql}|{}|{from}|{to}|{:?}", folder.tag(), within.account());
        self.cached_count(key, || {
            Ok(self.conn.query_row(
                &sql,
                params![folder.tag(), from, to, within.account()],
                |r| r.get(0),
            )?)
        })
    }

    /// Every message of a conversation, in every folder but Drafts, oldest
    /// first, each with the job of its folder. A message stored in two
    /// folders (a copy) shows once.
    pub fn conversation(
        &self,
        account: AccountId,
        thread: &str,
    ) -> Result<Vec<(MessageSummary, Option<Folder>)>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT account, mailbox, uid, from_name, from_email, subject, preview, received_at, flags,
                    message_id, refs, reply_to, to_list, folder
             FROM message
             WHERE account = ?1 AND thread = ?2 AND hidden IN (0, 2) AND folder <> 'drafts'
             ORDER BY received_at, mailbox = 'INBOX' DESC, uid",
        )?;
        let rows = stmt.query_map(params![account.0, thread], |r| {
            Ok((
                row_to_summary(r)?,
                Folder::from_tag(&r.get::<_, String>(13)?),
            ))
        })?;
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for row in rows {
            let row = row?;
            let id = &row.0.reply.message_id;
            if id.is_empty() || seen.insert(id.clone()) {
                out.push(row);
            }
        }
        Ok(out)
    }

    /// Remembers which server folder of an account has a job, and files
    /// the messages already cached there.
    pub fn set_folder_role(&self, account: AccountId, folder: Folder, mailbox: &str) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO folder_role (account, role, mailbox) VALUES (?1, ?2, ?3)
             ON CONFLICT (account, role) DO UPDATE SET mailbox = excluded.mailbox",
            params![account.0, folder.tag(), mailbox],
        )?;
        tx.execute(
            "UPDATE message SET folder = '' WHERE account = ?1 AND folder = ?2 AND mailbox <> ?3",
            params![account.0, folder.tag(), mailbox],
        )?;
        tx.execute(
            "UPDATE message SET folder = ?2 WHERE account = ?1 AND mailbox = ?3",
            params![account.0, folder.tag(), mailbox],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The server folder of an account that has a job, once found.
    pub fn folder_mailbox(&self, account: AccountId, folder: Folder) -> Result<Option<String>> {
        if folder == Folder::Inbox {
            return Ok(Some("INBOX".into()));
        }
        Ok(self
            .conn
            .query_row(
                "SELECT mailbox FROM folder_role WHERE account = ?1 AND role = ?2",
                params![account.0, folder.tag()],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn mailbox_state(&self, account: AccountId, mailbox: &str) -> Result<Option<MailboxState>> {
        Ok(self
            .conn
            .query_row(
                "SELECT uid_validity, highest_modseq FROM mailbox WHERE account = ?1 AND name = ?2",
                params![account.0, mailbox],
                |r| {
                    Ok(MailboxState {
                        uid_validity: r.get(0)?,
                        highest_modseq: r.get::<_, Option<i64>>(1)?.map(|m| m as u64),
                    })
                },
            )
            .optional()?)
    }

    pub fn set_mailbox_state(
        &self,
        account: AccountId,
        mailbox: &str,
        state: MailboxState,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO mailbox (account, name, uid_validity, highest_modseq) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (account, name) DO UPDATE SET
                uid_validity = excluded.uid_validity, highest_modseq = excluded.highest_modseq",
            params![
                account.0,
                mailbox,
                state.uid_validity,
                state.highest_modseq.map(|m| m as i64)
            ],
        )?;
        Ok(())
    }

    /// UIDs cached for one folder of one account.
    pub fn uids(&self, account: AccountId, mailbox: &str) -> Result<Vec<u32>> {
        let mut stmt = self
            .conn
            .prepare("SELECT uid FROM message WHERE account = ?1 AND mailbox = ?2")?;
        let rows = stmt.query_map(params![account.0, mailbox], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// How many messages of a folder are kept here.
    pub fn message_count(&self, account: AccountId, mailbox: &str) -> Result<u64> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM message WHERE account = ?1 AND mailbox = ?2",
            params![account.0, mailbox],
            |r| r.get(0),
        )?;
        Ok(n.max(0) as u64)
    }

    /// Forgets the given messages (they were deleted on the server).
    pub fn remove_messages(
        &mut self,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt =
                tx.prepare("DELETE FROM message WHERE account = ?1 AND mailbox = ?2 AND uid = ?3")?;
            let mut ids = tx.prepare(
                "DELETE FROM jmap_email WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            )?;
            for uid in uids {
                stmt.execute(params![account.0, mailbox, uid])?;
                ids.execute(params![account.0, mailbox, uid])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Forgets a whole folder, e.g. when its UIDVALIDITY changed.
    pub fn clear_mailbox(&self, account: AccountId, mailbox: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM message WHERE account = ?1 AND mailbox = ?2",
            params![account.0, mailbox],
        )?;
        self.conn.execute(
            "DELETE FROM jmap_email WHERE account = ?1 AND mailbox = ?2",
            params![account.0, mailbox],
        )?;
        // Their numbers now name other messages.
        self.conn.execute(
            "DELETE FROM pending_change WHERE account = ?1 AND mailbox = ?2",
            params![account.0, mailbox],
        )?;
        self.conn.execute(
            "DELETE FROM mailbox_scan WHERE account = ?1 AND mailbox = ?2",
            params![account.0, mailbox],
        )?;
        Ok(())
    }

    /// Whether a folder is as its last complete sync left it: the same
    /// UIDVALIDITY, UIDNEXT and number of messages on the server, and as
    /// many here. Then no message came or went (a new one moves UIDNEXT,
    /// one gone lowers the number), and the folder needn't be listed.
    pub fn mailbox_unchanged(
        &self,
        account: AccountId,
        mailbox: &str,
        uid_validity: u32,
        uid_next: Option<u32>,
        messages: u32,
    ) -> Result<bool> {
        let Some(uid_next) = uid_next else {
            return Ok(false);
        };
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM mailbox_scan
                 WHERE account = ?1 AND mailbox = ?2 AND uid_validity = ?3
                   AND uid_next = ?4 AND messages = ?5)
               AND (SELECT COUNT(*) FROM message WHERE account = ?1 AND mailbox = ?2) = ?5",
            params![account.0, mailbox, uid_validity, uid_next, messages],
            |r| r.get(0),
        )?)
    }

    /// Notes what the server said of a folder when a sync of it ended
    /// complete (`Some`), or forgets it (`None`, so the next sync lists the
    /// folder again); and where the look at old flags has come to.
    pub fn set_mailbox_scan(
        &self,
        account: AccountId,
        mailbox: &str,
        seen: Option<(u32, u32, u32)>,
        flags_below: Option<u32>,
    ) -> Result<()> {
        let (uid_validity, uid_next, messages) = seen.unwrap_or((0, 0, u32::MAX));
        self.conn.execute(
            "INSERT INTO mailbox_scan (account, mailbox, uid_validity, uid_next, messages, flags_below)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (account, mailbox) DO UPDATE SET
                 uid_validity = excluded.uid_validity, uid_next = excluded.uid_next,
                 messages = excluded.messages, flags_below = excluded.flags_below",
            params![account.0, mailbox, uid_validity, uid_next, messages, flags_below],
        )?;
        Ok(())
    }

    /// Where the look at old flags stopped in a folder: it goes on below
    /// that uid.
    pub fn flags_below(&self, account: AccountId, mailbox: &str) -> Result<Option<u32>> {
        Ok(self
            .conn
            .query_row(
                "SELECT flags_below FROM mailbox_scan WHERE account = ?1 AND mailbox = ?2",
                params![account.0, mailbox],
                |r| r.get(0),
            )
            .optional()?
            .flatten())
    }

    /// Up to `limit` uids of a folder, highest first, below `below` when
    /// given: a window of the folder, read through the primary key.
    pub fn uids_below(
        &self,
        account: AccountId,
        mailbox: &str,
        below: Option<u32>,
        limit: u32,
    ) -> Result<Vec<u32>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT uid FROM message WHERE account = ?1 AND mailbox = ?2 AND uid < ?3
             ORDER BY uid DESC LIMIT ?4",
        )?;
        let rows = stmt.query_map(
            params![account.0, mailbox, below.map_or(i64::MAX, i64::from), limit],
            |r| r.get(0),
        )?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// The JMAP ids cached for one folder, with their local numbers.
    pub fn jmap_ids(&self, account: AccountId, mailbox: &str) -> Result<HashMap<String, u32>> {
        let mut stmt = self
            .conn
            .prepare("SELECT email_id, uid FROM jmap_email WHERE account = ?1 AND mailbox = ?2")?;
        let rows = stmt.query_map(params![account.0, mailbox], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Where a JMAP email is kept here, in one of its folders, if it is.
    pub fn jmap_email_at(
        &self,
        account: AccountId,
        email_id: &str,
    ) -> Result<Option<(String, u32)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT j.mailbox, j.uid FROM jmap_email j
                   JOIN message m ON m.account = j.account AND m.mailbox = j.mailbox AND m.uid = j.uid
                  WHERE j.account = ?1 AND j.email_id = ?2
                  ORDER BY j.mailbox = 'INBOX' DESC LIMIT 1",
                params![account.0, email_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// Gives new JMAP ids of a folder their local numbers, in order.
    /// Ids that already have one keep it.
    pub fn add_jmap_ids(
        &mut self,
        account: AccountId,
        mailbox: &str,
        ids: &[String],
    ) -> Result<Vec<u32>> {
        let tx = self.conn.transaction()?;
        let mut out = Vec::with_capacity(ids.len());
        {
            let mut next: u32 = tx
                .query_row(
                    "SELECT next_uid FROM jmap_mailbox WHERE account = ?1 AND mailbox = ?2",
                    params![account.0, mailbox],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or(1);
            let mut known = tx.prepare(
                "SELECT uid FROM jmap_email WHERE account = ?1 AND mailbox = ?2 AND email_id = ?3",
            )?;
            let mut add = tx.prepare(
                "INSERT INTO jmap_email (account, mailbox, uid, email_id) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for id in ids {
                if let Some(uid) = known
                    .query_row(params![account.0, mailbox, id], |r| r.get(0))
                    .optional()?
                {
                    out.push(uid);
                    continue;
                }
                add.execute(params![account.0, mailbox, next, id])?;
                out.push(next);
                next += 1;
            }
            tx.execute(
                "INSERT INTO jmap_mailbox (account, mailbox, next_uid) VALUES (?1, ?2, ?3)
                 ON CONFLICT (account, mailbox) DO UPDATE SET next_uid = excluded.next_uid",
                params![account.0, mailbox, next],
            )?;
        }
        tx.commit()?;
        Ok(out)
    }

    /// The JMAP id behind a local number.
    pub fn jmap_id(&self, account: AccountId, mailbox: &str, uid: u32) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT email_id FROM jmap_email WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Applies flag changes in one transaction. Unknown UIDs are skipped.
    /// A read or unread change made here and not yet on the server wins
    /// over what the server said, as labels do in
    /// [`Self::set_server_labels`]: the server's answer may predate it.
    pub fn update_flags(
        &mut self,
        account: AccountId,
        mailbox: &str,
        changes: &[(u32, Flags)],
    ) -> Result<usize> {
        let tx = self.conn.transaction()?;
        let mut changed = 0;
        {
            let mut stmt = tx.prepare(
                "UPDATE message SET flags = ?4
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND flags != ?4",
            )?;
            let mut waiting = tx.prepare(
                "SELECT change FROM pending_change
                  WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND change IN ('seen', 'unseen')
                  ORDER BY id DESC LIMIT 1",
            )?;
            // A star or unstar still on its way wins over the server's,
            // like read and unread.
            let mut starring = tx.prepare(
                "SELECT change FROM pending_change
                  WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND change IN ('flag', 'unflag')
                  ORDER BY id DESC LIMIT 1",
            )?;
            for (uid, flags) in changes {
                let mut flags = *flags;
                let local: Option<String> = waiting
                    .query_row(params![account.0, mailbox, uid], |r| r.get(0))
                    .optional()?;
                if let Some(local) = local {
                    flags.seen = local == "seen";
                }
                let star: Option<String> = starring
                    .query_row(params![account.0, mailbox, uid], |r| r.get(0))
                    .optional()?;
                if let Some(star) = star {
                    flags.flagged = star == "flag";
                }
                changed += stmt.execute(params![account.0, mailbox, uid, flags.to_bits()])?;
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// The cached text of a message.
    pub fn body(&self, account: AccountId, mailbox: &str, uid: u32) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT text FROM message_body
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND format >= 0",
                params![account.0, mailbox, uid],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// The cached text and HTML of a message. None when it isn't cached,
    /// or was cached before HTML was kept.
    pub fn full_body(&self, account: AccountId, mailbox: &str, uid: u32) -> Result<Option<Body>> {
        let Some(mut body) = self
            .conn
            .query_row(
                "SELECT text, html, calendar FROM message_body
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND format > 0",
                params![account.0, mailbox, uid],
                |r| {
                    Ok(Body {
                        text: r.get(0)?,
                        html: r.get(1)?,
                        calendar: r.get(2)?,
                        ..Body::default()
                    })
                },
            )
            .optional()?
        else {
            return Ok(None);
        };
        body.attachments = self.attachments(account, mailbox, uid)?;
        Ok(Some(body))
    }

    /// Whether the account's server vouched for the sender of a cached
    /// message.
    pub fn sender_verified(&self, account: AccountId, mailbox: &str, uid: u32) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT verified FROM message_body
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(false))
    }

    /// What a cached message proves: (DMARC passed for its From domain, a
    /// signature of that domain covers its list headers). Both false
    /// until the body is kept.
    pub fn sender_proofs(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
    ) -> Result<(bool, bool)> {
        Ok(self
            .conn
            .query_row(
                "SELECT dmarc_pass, list_signed FROM sender_check
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .unwrap_or((false, false)))
    }

    /// Whether a message may show its sender's brand logo: DMARC itself
    /// passed for it (not only for some other message of its domain), and,
    /// with [`impostor`], no sender warning hangs over it. The logo
    /// follows the message, never the domain.
    pub fn logo_allowed(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        impostor: bool,
    ) -> Result<bool> {
        if !self.sender_proofs(account, mailbox, uid)?.0 {
            return Ok(false);
        }
        Ok(!impostor || self.sender_warning(account, mailbox, uid)?.is_none())
    }

    /// Whether a cached message's sender isn't who they say, as on
    /// `ProtectionToApprove` section 2: its domain failed DMARC, imitates
    /// a domain the person gets verified mail from, or its name claims a
    /// company it doesn't send for. Addresses and domains the person has
    /// written to never imitate or borrow anything. None until the body
    /// is kept (or while a body let go of is downloaded again: its empty
    /// text would hide a claimed brand), and for every other sender.
    pub fn sender_warning(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
    ) -> Result<Option<SenderWarning>> {
        let found = self
            .conn
            .query_row(
                "SELECT m.from_name, lower(m.from_email), m.subject, b.text,
                        COALESCE(s.dmarc_failed, 0), COALESCE(s.signed_by, ''), COALESCE(s.sent_by, '')
                 FROM message m
                 JOIN message_body b
                   ON b.account = m.account AND b.mailbox = m.mailbox AND b.uid = m.uid
                 LEFT JOIN sender_check s
                   ON s.account = m.account AND s.mailbox = m.mailbox AND s.uid = m.uid
                 WHERE m.account = ?1 AND m.mailbox = ?2 AND m.uid = ?3 AND b.format >= 0",
                params![account.0, mailbox, uid],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, bool>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                },
            )
            .optional()?;
        let Some((name, email, subject, text, dmarc_failed, signed_by, sent_by)) = found else {
            return Ok(None);
        };
        let Some((_, domain)) = email.rsplit_once('@') else {
            return Ok(None);
        };
        let domain = domain.trim().to_owned();
        let org = crate::sender_auth::organization(&domain);
        let mut kind = None;
        if !self.wrote_to(&email, &org)? {
            let known = self.known_domains()?;
            if let Some((like, count)) = crate::impostor::looks_like(&domain, &known) {
                kind = Some(WarningKind::LooksLike { like, count });
            } else if let Some(brand) =
                crate::impostor::claimed_brand_in_message(&name, &subject, &text, &domain)
            {
                kind = Some(WarningKind::Brand {
                    brand: brand.to_owned(),
                });
            }
        }
        if kind.is_none() && dmarc_failed {
            kind = Some(WarningKind::DmarcFailed);
        }
        let none = |s: String| (!s.is_empty()).then_some(s);
        Ok(kind.map(|kind| SenderWarning {
            kind,
            domain,
            dmarc_failed,
            signed_by: none(signed_by),
            sent_by: none(sent_by),
        }))
    }

    /// Whether `email` is one of the person's own addresses (an account or
    /// an alias) or one they have written to: never a machine, whatever
    /// its mail looks like.
    pub fn known_person(&self, email: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM written_to WHERE email = ?1)
                 OR EXISTS (SELECT 1 FROM account WHERE lower(email) = ?1)
                 OR EXISTS (SELECT 1 FROM account_alias WHERE lower(email) = ?1)",
            [email.trim().to_lowercase()],
            |r| r.get(0),
        )?)
    }

    /// Whether a stored message counts as written by a person whatever its
    /// headers say: from a [`Store::known_person`], or in a conversation
    /// the person replied to, unless it is list mail or comes from a
    /// no-reply or bounce address, as the People list does.
    pub fn person_wrote(&self, m: &MessageSummary) -> Result<bool> {
        if self.known_person(&m.from_email)? {
            return Ok(true);
        }
        if !m.list.unsubscribe.is_empty() || no_reply_address(&m.from_email) {
            return Ok(false);
        }
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM message m JOIN message s
                 ON s.account = m.account AND s.thread = m.thread AND s.folder = 'sent'
                 WHERE m.account = ?1 AND m.mailbox = ?2 AND m.uid = ?3 AND m.thread <> '')",
            params![m.account.0, m.mailbox, m.uid],
            |r| r.get(0),
        )?)
    }

    /// Whether the person has written to this address, or to anyone at
    /// its organization's domain (not a shared one such as gmail.com), or
    /// sends from it.
    fn wrote_to(&self, email: &str, org: &str) -> Result<bool> {
        let own: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM account WHERE lower(email) = ?1)
                 OR EXISTS (SELECT 1 FROM account_alias WHERE lower(email) = ?1)",
            [email],
            |r| r.get(0),
        )?;
        if own {
            return Ok(true);
        }
        let mut stmt = self.conn.prepare(
            "SELECT recipients FROM message WHERE folder = 'sent' AND hidden = 0
             ORDER BY received_at DESC LIMIT 5000",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for row in rows {
            for to in row?.split_whitespace() {
                let to = to.to_lowercase();
                let to_org = to
                    .rsplit_once('@')
                    .map(|(_, d)| crate::sender_auth::organization(d));
                let same_org = !crate::impostor::shared(org) && to_org.as_deref() == Some(org);
                if to == email || same_org {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// The organizations' domains the person gets verified mail from, with
    /// how many emails came from each.
    ///
    /// Counting every message at each open would read the whole mailbox:
    /// the count is made once, then only the rows added since (by rowid)
    /// are added to it, and it is made again from scratch every
    /// [`TALLY_AGE`] to let go of mail that was removed, and at once when
    /// fewer bodies are verified than before. Mail hidden for a while
    /// (inside its Undo window, or moved while offline) still counts: it
    /// came from that domain all the same, and hiding it changes nothing.
    fn known_domains(&self) -> Result<Vec<(String, u32)>> {
        let mut tally = self.tally.borrow_mut();
        let fresh = tally
            .as_ref()
            .is_some_and(|t| t.built.elapsed() < TALLY_AGE);
        if !fresh {
            *tally = Some(DomainTally {
                counts: HashMap::new(),
                message_mark: 0,
                body_mark: 0,
                verified: 0,
                built: std::time::Instant::now(),
            });
        }
        let t = tally.as_mut().expect("just made");
        let add = |counts: &mut HashMap<String, (u32, bool)>, email: &str, n: u32, verified| {
            let Some((_, domain)) = email.rsplit_once('@') else {
                return;
            };
            let entry = counts
                .entry(crate::sender_auth::organization(domain.trim()))
                .or_default();
            entry.0 += n;
            entry.1 |= verified;
        };
        let (message_mark, body_mark, verified): (i64, i64, i64) = self.conn.query_row(
            "SELECT (SELECT COALESCE(MAX(rowid), 0) FROM message),
                    (SELECT COALESCE(MAX(rowid), 0) FROM message_body),
                    (SELECT COUNT(*) FROM message_body INDEXED BY message_body_verified
                      WHERE verified = 1)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if message_mark < t.message_mark || body_mark < t.body_mark || verified < t.verified {
            // Rows were numbered again (a compacted database), or a
            // verification was lost: count anew.
            drop(tally);
            *self.tally.borrow_mut() = None;
            return self.known_domains();
        }
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT lower(from_email), COUNT(*) FROM message
                 WHERE rowid > ?1 AND rowid <= ?2 AND from_email != ''
                 GROUP BY lower(from_email)",
            )?;
            let rows = stmt.query_map([t.message_mark, message_mark], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?))
            })?;
            for row in rows {
                let (email, n) = row?;
                add(&mut t.counts, &email, n, false);
            }
            let mut stmt = self.conn.prepare_cached(
                "SELECT DISTINCT lower(m.from_email) FROM message_body b
                 JOIN message m USING (account, mailbox, uid)
                 WHERE b.rowid > ?1 AND b.rowid <= ?2 AND b.verified = 1",
            )?;
            let rows = stmt.query_map([t.body_mark, body_mark], |r| r.get::<_, String>(0))?;
            for row in rows {
                add(&mut t.counts, &row?, 0, true);
            }
        }
        t.message_mark = message_mark;
        t.body_mark = body_mark;
        t.verified = verified;
        let mut known: Vec<(String, u32)> = t
            .counts
            .iter()
            .filter(|(_, (_, verified))| *verified)
            .map(|(d, (n, _))| (d.clone(), *n))
            .collect();
        // The busiest first: the one a look-alike most likely means.
        known.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        Ok(known)
    }

    /// A picture inside a cached message, by its Content-ID.
    pub fn inline_image(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        cid: &str,
    ) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn
            .query_row(
                "SELECT data FROM inline_image
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND cid = ?4",
                params![account.0, mailbox, uid, cid],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// The files attached to a cached message, in message order.
    pub fn attachments(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
    ) -> Result<Vec<Attachment>> {
        let mut stmt = self.conn.prepare(
            "SELECT part, name, mime, size, section, encoding FROM attachment
             WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 ORDER BY part",
        )?;
        let rows = stmt.query_map(params![account.0, mailbox, uid], |r| {
            row_to_attachment(r, 0)
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// One file attached to a message, as listed.
    pub fn attachment(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        part: u32,
    ) -> Result<Option<Attachment>> {
        Ok(self
            .conn
            .query_row(
                "SELECT part, name, mime, size, section, encoding FROM attachment
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND part = ?4",
                params![account.0, mailbox, uid, part],
                |r| row_to_attachment(r, 0),
            )
            .optional()?)
    }

    /// A failed historical resolution is retried only after a full-body refresh.
    pub(crate) fn attachment_unavailable(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        part: u32,
    ) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT 1 FROM attachment_unavailable WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND part = ?4",
            params![account.0, mailbox, uid, part], |r| r.get(0),
        ).optional()?.unwrap_or(false))
    }

    pub(crate) fn mark_attachment_unavailable(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        part: u32,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO attachment_unavailable (account, mailbox, uid, part) VALUES (?1, ?2, ?3, ?4)",
            params![account.0, mailbox, uid, part],
        )?;
        Ok(())
    }

    /// Caches a plain-text body.
    pub fn set_body(&self, account: AccountId, mailbox: &str, uid: u32, text: &str) -> Result<()> {
        self.set_full_body(
            account,
            mailbox,
            uid,
            &Body {
                text: text.to_owned(),
                ..Body::default()
            },
        )
    }

    pub fn set_full_body(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        body: &Body,
    ) -> Result<()> {
        let (verified, checked) = match self.account(account)? {
            Some(a) => {
                let trust = crate::sender_auth::Trust::for_account(&a);
                crate::guard::shielded(
                    "sender check",
                    || (false, Default::default()),
                    || {
                        (
                            crate::sender_auth::verified(&body.auth, &trust),
                            crate::sender_auth::checked(&body.auth, &trust),
                        )
                    },
                )
            }
            None => (false, Default::default()),
        };
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO message_body
                 (account, mailbox, uid, text, html, format, calendar, verified)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                account.0,
                mailbox,
                uid,
                body.text,
                body.html,
                if body.html.is_some() { 2 } else { 1 },
                body.calendar,
                verified,
            ],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO sender_check
                 (account, mailbox, uid, dmarc_failed, signed_by, sent_by, dmarc_pass, list_signed)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                account.0,
                mailbox,
                uid,
                checked.dmarc_failed,
                checked.signed_by.unwrap_or_default(),
                checked.sent_by.unwrap_or_default(),
                checked.dmarc_pass,
                checked.list_signed,
            ],
        )?;
        // Answered or not, a receipt asked for stays so when the body is
        // kept again.
        let asks = &body.asks;
        tx.execute(
            "INSERT INTO message_asks (account, mailbox, uid, receipt_to, return_path,
                 original_recipient, high_priority)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7
              WHERE EXISTS (SELECT 1 FROM message WHERE account = ?1 AND mailbox = ?2 AND uid = ?3)
             ON CONFLICT (account, mailbox, uid) DO UPDATE SET
                 receipt_to = excluded.receipt_to, return_path = excluded.return_path,
                 original_recipient = excluded.original_recipient,
                 high_priority = excluded.high_priority",
            params![
                account.0,
                mailbox,
                uid,
                asks.receipt_to,
                asks.return_path,
                asks.original_recipient,
                asks.high_priority,
            ],
        )?;
        // A receipt is proof only once its provider's signature checks;
        // checked when first read, so a certificate that expires later
        // doesn't take the proof away (see smime.rs).
        tx.execute(
            "UPDATE pec_receipt SET verified = MAX(verified, ?4)
             WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            params![account.0, mailbox, uid, body.receipt_signed],
        )?;
        tx.execute(
            "DELETE FROM inline_image WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            params![account.0, mailbox, uid],
        )?;
        for image in &body.inline {
            tx.execute(
                "INSERT OR REPLACE INTO inline_image (account, mailbox, uid, cid, mime, data)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![account.0, mailbox, uid, image.cid, image.mime, image.data],
            )?;
        }
        // The whole body makes the preview the reader would: a message
        // listed without one gets it, one listed from a cut part is mended.
        let preview = crate::imap::reader_preview(&body.text, body.html.as_deref());
        if !preview.is_empty() {
            tx.execute(
                "UPDATE message SET preview = ?4
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND preview != ?4",
                params![account.0, mailbox, uid, preview],
            )?;
        }
        // A newsletter's reading time.
        let newsletter: bool = tx
            .query_row(
                "SELECT newsletter FROM message WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(false);
        if newsletter {
            tx.execute(
                "UPDATE message SET words = ?4 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![
                    account.0,
                    mailbox,
                    uid,
                    crate::guard::shielded(
                        "reading time",
                        || 0,
                        || { crate::newsletter::words(&body.text, body.html.as_deref()) }
                    )
                ],
            )?;
        }
        file_card(&tx, account, mailbox, uid, body)?;
        // Where the server's outline listed a file, it keeps the address
        // to fetch it alone.
        let outlined: Vec<(String, String, String, Option<String>)> = {
            let mut stmt = tx.prepare(
                "SELECT name, mime, section, encoding FROM attachment
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND section IS NOT NULL",
            )?;
            let rows = stmt.query_map(params![account.0, mailbox, uid], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        tx.execute(
            "DELETE FROM attachment WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            params![account.0, mailbox, uid],
        )?;
        tx.execute(
            "UPDATE message SET files_checked = 1 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            params![account.0, mailbox, uid],
        )?;
        for a in &body.attachments {
            let (section, encoding) = outlined
                .iter()
                .find(|(name, mime, _, _)| *name == a.name && *mime == a.mime)
                .map(|(_, _, s, e)| (Some(s.as_str()), e.as_deref()))
                .unwrap_or_default();
            tx.execute(
                "INSERT INTO attachment (account, mailbox, uid, part, name, mime, size, section, encoding)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    account.0,
                    mailbox,
                    uid,
                    a.part,
                    a.name,
                    a.mime,
                    a.size as i64,
                    section,
                    encoding
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn is_trusted(&self, email: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM trusted_sender WHERE email = ?1",
                params![email.trim()],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    pub fn is_blocked(&self, email: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM blocked_sender WHERE email = ?1",
                params![email.trim()],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    pub fn is_muted(&self, email: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM muted_sender WHERE email = ?1",
                params![email.trim()],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// Every rule, oldest first: the order they are tried in.
    pub fn rules(&self) -> Result<Vec<Rule>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, account, field, op, value, action, target, enabled, last_run, matched
             FROM rule ORDER BY id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, bool>(7)?,
                r.get::<_, Option<i64>>(8)?,
                r.get::<_, u32>(9)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, account, field, op, value, action, target, enabled, last_run, matched) = row?;
            // A rule this version cannot read is left alone, not dropped.
            let (Some(field), Some(op), Some(action)) = (
                RuleField::from_tag(&field),
                RuleOp::from_tag(&op),
                RuleAction::from_tag(&action, target),
            ) else {
                continue;
            };
            out.push(Rule {
                id,
                account: account.map(AccountId),
                field,
                op,
                value,
                action,
                enabled,
                last_run,
                matched,
            });
        }
        Ok(out)
    }

    /// Adds `rule` (its id 0) or changes the one with its id. Returns the id.
    pub fn save_rule(&self, rule: &Rule) -> Result<i64> {
        let account = rule.account.map(|a| a.0);
        if rule.id == 0 {
            self.conn.execute(
                "INSERT INTO rule (account, field, op, value, action, target, enabled, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    account,
                    rule.field.tag(),
                    rule.op.tag(),
                    rule.value.trim(),
                    rule.action.tag(),
                    rule.action.target(),
                    rule.enabled,
                    crate::pending::now(),
                ],
            )?;
            return Ok(self.conn.last_insert_rowid());
        }
        self.conn.execute(
            "UPDATE rule SET account = ?2, field = ?3, op = ?4, value = ?5, action = ?6,
                    target = ?7, enabled = ?8
             WHERE id = ?1",
            params![
                rule.id,
                account,
                rule.field.tag(),
                rule.op.tag(),
                rule.value.trim(),
                rule.action.tag(),
                rule.action.target(),
                rule.enabled,
            ],
        )?;
        Ok(rule.id)
    }

    pub fn delete_rule(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM rule WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn set_rule_enabled(&self, id: i64, enabled: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE rule SET enabled = ?2 WHERE id = ?1",
            params![id, enabled],
        )?;
        Ok(())
    }

    /// Notes that the person moved mail from these senders (address,
    /// name) to `target`, one of the account's own folders, at `now`.
    pub fn log_moves(
        &self,
        account: AccountId,
        senders: &[(String, String)],
        target: &str,
        now: i64,
    ) -> Result<()> {
        self.conn.execute(
            "DELETE FROM move_log WHERE at < ?1",
            params![now - MOVE_LOG_DAYS * 86_400],
        )?;
        let mut insert = self.conn.prepare_cached(
            "INSERT INTO move_log (account, sender, name, target, at)
             VALUES (?1, lower(?2), ?3, ?4, ?5)",
        )?;
        for (email, name) in senders {
            if !email.trim().is_empty() {
                insert.execute(params![account.0, email.trim(), name, target, now])?;
            }
        }
        Ok(())
    }

    /// Who was moved where by hand since `since`, most moves first: each
    /// account, sender and folder with the sender's latest name and the
    /// count, when there were at least `least`.
    pub fn frequent_moves(&self, since: i64, least: u32) -> Result<Vec<FrequentMove>> {
        let mut stmt = self.conn.prepare(
            "SELECT m.account, m.sender,
                    (SELECT name FROM move_log n
                     WHERE n.account = m.account AND n.sender = m.sender
                     ORDER BY n.at DESC LIMIT 1),
                    m.target, COUNT(*) AS moves
             FROM move_log m WHERE m.at >= ?1
             GROUP BY m.account, m.sender, m.target HAVING moves >= ?2
             ORDER BY moves DESC, MAX(m.at) DESC",
        )?;
        let rows = stmt.query_map(params![since, least], |r| {
            Ok(FrequentMove {
                account: AccountId(r.get(0)?),
                sender: r.get(1)?,
                name: r.get(2)?,
                target: r.get(3)?,
                moves: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Counts `n` more emails sorted by rule `id`, at `now`.
    pub fn rule_ran(&self, id: i64, n: u32, now: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE rule SET matched = matched + ?2, last_run = ?3 WHERE id = ?1",
            params![id, n, now],
        )?;
        Ok(())
    }

    /// When the newest message of an account's mailbox arrived.
    pub fn newest_received(&self, account: AccountId, mailbox: &str) -> Result<Option<i64>> {
        Ok(self.conn.query_row(
            "SELECT MAX(received_at) FROM message WHERE account = ?1 AND mailbox = ?2",
            params![account.0, mailbox],
            |r| r.get(0),
        )?)
    }

    /// The visible mail of an account's mailbox that arrived after `since`,
    /// oldest first.
    pub fn received_since(
        &self,
        account: AccountId,
        mailbox: &str,
        since: i64,
    ) -> Result<Vec<MessageSummary>> {
        let mut stmt = self.conn.prepare(
            "SELECT account, mailbox, uid, from_name, from_email, subject, preview, received_at, flags,
                    message_id, refs, reply_to, to_list
             FROM message
             WHERE account = ?1 AND mailbox = ?2 AND hidden = 0 AND received_at > ?3
             ORDER BY received_at, uid",
        )?;
        let rows = stmt.query_map(params![account.0, mailbox, since], row_to_summary)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// The visible mail of `mailbox` in every account, newest first.
    pub fn inbox_all(&self, mailbox: &str) -> Result<Vec<MessageSummary>> {
        let mut stmt = self.conn.prepare(
            "SELECT account, mailbox, uid, from_name, from_email, subject, preview, received_at, flags,
                    message_id, refs, reply_to, to_list
             FROM message
             WHERE mailbox = ?1 AND hidden = 0
             ORDER BY received_at DESC, account, uid DESC",
        )?;
        let rows = stmt.query_map(params![mailbox], row_to_summary)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// How an invite was answered here, by its event's UID: the answer,
    /// and the invite's SEQUENCE then.
    pub fn invite_answer(&self, account: AccountId, event: &str) -> Result<Option<(String, u32)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT answer, sequence FROM invite_answer WHERE account = ?1 AND event = ?2",
                params![account.0, event],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    pub fn set_invite_answer(
        &self,
        account: AccountId,
        event: &str,
        answer: &str,
        sequence: u32,
        at: i64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO invite_answer (account, event, answer, sequence, at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![account.0, event, answer, sequence, at],
        )?;
        Ok(())
    }

    /// Stops notifications for a sender's new mail, or lets them come.
    pub fn set_muted(&self, email: &str, muted: bool) -> Result<()> {
        let email = email.trim();
        if muted {
            self.conn.execute(
                "INSERT OR IGNORE INTO muted_sender (email) VALUES (?1)",
                params![email],
            )?;
        } else {
            self.conn
                .execute("DELETE FROM muted_sender WHERE email = ?1", params![email])?;
        }
        Ok(())
    }

    /// Sends a sender's new mail straight to Trash, or stops.
    pub fn set_blocked(&self, email: &str, blocked: bool) -> Result<()> {
        let email = email.trim();
        if blocked {
            self.conn.execute(
                "INSERT OR IGNORE INTO blocked_sender (email) VALUES (?1)",
                params![email],
            )?;
        } else {
            self.conn.execute(
                "DELETE FROM blocked_sender WHERE email = ?1",
                params![email],
            )?;
        }
        Ok(())
    }

    /// Trusts a sender's remote images, or stops trusting them.
    pub fn set_trusted(&self, email: &str, trusted: bool, now: i64) -> Result<()> {
        let email = email.trim();
        if trusted {
            self.conn.execute(
                "INSERT OR IGNORE INTO trusted_sender (email, added_at) VALUES (?1, ?2)",
                params![email, now],
            )?;
        } else {
            self.conn.execute(
                "DELETE FROM trusted_sender WHERE email = ?1",
                params![email],
            )?;
        }
        Ok(())
    }

    /// Trusted senders, most recent first, with the name they last wrote
    /// with.
    pub fn trusted_senders(&self) -> Result<Vec<TrustedSender>> {
        let mut stmt = self.conn.prepare(
            "SELECT t.email, t.added_at,
                    COALESCE((SELECT m.from_name FROM message m
                              WHERE lower(m.from_email) = lower(t.email) AND m.from_name <> ''
                              ORDER BY m.received_at DESC LIMIT 1), '')
             FROM trusted_sender t ORDER BY t.added_at DESC, t.email",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(TrustedSender {
                email: r.get(0)?,
                since: r.get(1)?,
                name: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Every signature, by account and then in the order they were made.
    pub fn signatures(&self) -> Result<Vec<Signature>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, account, label, template, name, role, company, phone, website,
                    accent, logo_mime, logo, for_new, for_replies
             FROM signature ORDER BY account, id",
        )?;
        let rows = stmt.query_map([], |r| {
            let mime: Option<String> = r.get(10)?;
            let data: Option<Vec<u8>> = r.get(11)?;
            Ok(Signature {
                id: r.get(0)?,
                account: AccountId(r.get(1)?),
                label: r.get(2)?,
                template: Template::from_tag(&r.get::<_, String>(3)?),
                name: r.get(4)?,
                role: r.get(5)?,
                company: r.get(6)?,
                phone: r.get(7)?,
                website: r.get(8)?,
                accent: Accent::from_tag(&r.get::<_, String>(9)?),
                logo: match (mime, data) {
                    (Some(mime), Some(data)) => Some(Logo { mime, data }),
                    _ => None,
                },
                for_new: r.get(12)?,
                for_replies: r.get(13)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Stores a signature, new when its id is 0, and returns its id. When
    /// it becomes the account's signature for new emails or for replies,
    /// the one that had that job loses it.
    pub fn save_signature(&mut self, s: &Signature) -> Result<i64> {
        let tx = self.conn.transaction()?;
        let (mime, data) = match &s.logo {
            Some(l) => (Some(l.mime.as_str()), Some(l.data.as_slice())),
            None => (None, None),
        };
        let id = if s.id == 0 {
            tx.execute(
                "INSERT INTO signature (account, label, template, name, role, company, phone,
                                        website, accent, logo_mime, logo, for_new, for_replies)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    s.account.0,
                    s.label,
                    s.template.tag(),
                    s.name,
                    s.role,
                    s.company,
                    s.phone,
                    s.website,
                    s.accent.tag(),
                    mime,
                    data,
                    s.for_new,
                    s.for_replies
                ],
            )?;
            tx.last_insert_rowid()
        } else {
            tx.execute(
                "UPDATE signature SET account = ?2, label = ?3, template = ?4, name = ?5,
                        role = ?6, company = ?7, phone = ?8, website = ?9, accent = ?10,
                        logo_mime = ?11, logo = ?12, for_new = ?13, for_replies = ?14
                 WHERE id = ?1",
                params![
                    s.id,
                    s.account.0,
                    s.label,
                    s.template.tag(),
                    s.name,
                    s.role,
                    s.company,
                    s.phone,
                    s.website,
                    s.accent.tag(),
                    mime,
                    data,
                    s.for_new,
                    s.for_replies
                ],
            )?;
            s.id
        };
        if s.for_new {
            tx.execute(
                "UPDATE signature SET for_new = 0 WHERE account = ?1 AND id <> ?2",
                params![s.account.0, id],
            )?;
        }
        if s.for_replies {
            tx.execute(
                "UPDATE signature SET for_replies = 0 WHERE account = ?1 AND id <> ?2",
                params![s.account.0, id],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    pub fn delete_signature(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM signature WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Keeps a message to send once the server can be reached. Returns
    /// its id in the outbox.
    pub fn queue_outgoing(&self, out: &Outgoing, queued_at: i64) -> Result<i64> {
        let tx = self.conn.unchecked_transaction()?;
        let id = insert_outgoing(&tx, out, queued_at)?;
        tx.commit()?;
        Ok(id)
    }

    /// Puts the read receipt for a kept message in the outbox and answers
    /// it as sent, in one go: taken back out with the message should the
    /// person delete it there. None, and nothing queued, when the message
    /// was answered already (a second tap, or another window): a receipt
    /// never goes twice.
    pub fn queue_receipt(
        &self,
        out: &Outgoing,
        queued_at: i64,
        mailbox: &str,
        uid: u32,
    ) -> Result<Option<i64>> {
        let tx = self.conn.unchecked_transaction()?;
        let answer: Option<i64> = tx
            .query_row(
                "SELECT receipt FROM message_asks
                  WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![out.account.0, mailbox, uid],
                |r| r.get(0),
            )
            .optional()?;
        if answer != Some(crate::mdn::Answer::Unanswered.code()) {
            return Ok(None);
        }
        let id = insert_outgoing(&tx, out, queued_at)?;
        tx.execute(
            "UPDATE message_asks SET receipt = ?4, receipt_id = ?5
              WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            params![
                out.account.0,
                mailbox,
                uid,
                crate::mdn::Answer::Sent.code(),
                out.ready.message_id
            ],
        )?;
        tx.commit()?;
        Ok(Some(id))
    }

    /// The outbox, oldest first: one account's, or every account's.
    pub fn outbox(&self, account: Option<AccountId>) -> Result<Vec<Waiting>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, account, to_list, subject, body, queued_at, error, send_at, state, undo,
                    redirect
               FROM outbox
              WHERE (?1 IS NULL OR account = ?1) AND state NOT IN ('unfiled', 'filing')
              ORDER BY id",
        )?;
        let rows = stmt.query_map(params![account.map(|a| a.0)], |r| {
            Ok(Waiting {
                id: r.get(0)?,
                account: AccountId(r.get(1)?),
                to: list(&r.get::<_, String>(2)?),
                subject: r.get(3)?,
                body: r.get(4)?,
                queued_at: r.get(5)?,
                error: r.get(6)?,
                send_at: r.get(7)?,
                state: crate::outbox::State::from_column(&r.get::<_, String>(8)?),
                undo: r.get(9)?,
                redirect: r.get(10)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// A message in the outbox, whole, with its files and signature.
    pub fn outgoing(&self, id: i64) -> Result<Option<Outgoing>> {
        let row = self
            .conn
            .query_row(
                "SELECT account, from_name, from_email, to_list, cc_list, bcc_list, subject,
                        body, in_reply_to, refs, signature, message_id, mail_from,
                        recipients, raw, saved_mailbox, saved_uid, send_at, marks, undo,
                        plain_text, read_receipt, high_priority, redirect
                   FROM outbox WHERE id = ?1",
                params![id],
                |r| {
                    let saved = match (r.get::<_, Option<String>>(15)?, r.get(16)?) {
                        (Some(mailbox), Some(uid)) => Some((mailbox, uid)),
                        _ => None,
                    };
                    Ok((
                        AccountId(r.get(0)?),
                        Draft {
                            from_name: r.get(1)?,
                            from_email: r.get(2)?,
                            to: list(&r.get::<_, String>(3)?),
                            cc: list(&r.get::<_, String>(4)?),
                            bcc: list(&r.get::<_, String>(5)?),
                            subject: r.get(6)?,
                            body: r.get(7)?,
                            in_reply_to: r.get(8)?,
                            references: list(&r.get::<_, String>(9)?),
                            marks: crate::rich::decode(&r.get::<_, String>(18)?),
                            plain_text: r.get(20)?,
                            read_receipt: r.get(21)?,
                            high_priority: r.get(22)?,
                            ..Draft::default()
                        },
                        r.get::<_, Option<i64>>(10)?,
                        Ready {
                            message_id: r.get(11)?,
                            from: r.get(12)?,
                            recipients: list(&r.get::<_, String>(13)?),
                            raw: r.get(14)?,
                        },
                        saved,
                        r.get::<_, Option<i64>>(17)?,
                        r.get::<_, bool>(19)?,
                        r.get::<_, bool>(23)?,
                    ))
                },
            )
            .optional()?;
        let Some((account, mut draft, signature, ready, saved, send_at, undo, redirect)) = row
        else {
            return Ok(None);
        };
        let mut stmt = self.conn.prepare(
            "SELECT name, mime, data FROM outbox_file WHERE outbox = ?1 ORDER BY position",
        )?;
        draft.files = stmt
            .query_map(params![id], |r| {
                Ok(OutgoingFile {
                    name: r.get(0)?,
                    mime: r.get(1)?,
                    data: r.get(2)?,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        let mut stmt = self.conn.prepare(
            "SELECT cid, name, mime, data FROM outbox_image WHERE outbox = ?1 ORDER BY position",
        )?;
        draft.images = stmt
            .query_map(params![id], |r| {
                Ok(crate::compose_image::InlineImage {
                    cid: r.get(0)?,
                    name: r.get(1)?,
                    mime: r.get(2)?,
                    data: r.get(3)?,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        if let Some(sid) = signature {
            draft.signature = self.signature(sid)?;
        }
        draft.date = send_at;
        Ok(Some(Outgoing {
            account,
            draft,
            ready,
            saved,
            send_at,
            undo,
            redirect,
        }))
    }

    /// Takes a message out of the outbox: sent, or taken back to edit.
    /// Keeps a draft on this device until its server can be reached, in
    /// place of the waiting draft [replace] when given (whose server copy
    /// it then keeps replacing). Returns its id.
    pub fn keep_waiting_draft(
        &self,
        draft: &WaitingDraft,
        replace: Option<i64>,
        now: i64,
    ) -> Result<i64> {
        let (ea, em, eu) = match &draft.earlier {
            Some((a, m, u)) => (Some(a.0), Some(m.as_str()), Some(*u)),
            None => (None, None, None),
        };
        if let Some(id) = replace {
            let changed = self.conn.execute(
                "UPDATE draft_waiting SET raw = ?2, message_id = ?3, signature = ?4, saved_at = ?5
                  WHERE id = ?1",
                params![id, draft.raw, draft.message_id, draft.signature, now],
            )?;
            if changed > 0 {
                return Ok(id);
            }
        }
        self.conn.execute(
            "INSERT INTO draft_waiting (account, raw, message_id, earlier_account, earlier_mailbox,
                                        earlier_uid, signature, saved_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                draft.account.0,
                draft.raw,
                draft.message_id,
                ea,
                em,
                eu,
                draft.signature,
                now
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// One draft waiting on this device.
    pub fn waiting_draft(&self, id: i64) -> Result<Option<WaitingDraft>> {
        Ok(self.waiting_drafts_where("id = ?1", id)?.pop())
    }

    /// An account's drafts waiting on this device, oldest first.
    pub fn waiting_drafts(&self, account: AccountId) -> Result<Vec<WaitingDraft>> {
        self.waiting_drafts_where("account = ?1", account.0)
    }

    fn waiting_drafts_where(&self, filter: &str, value: i64) -> Result<Vec<WaitingDraft>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT id, account, raw, message_id, earlier_account, earlier_mailbox, earlier_uid,
                    signature
               FROM draft_waiting WHERE {filter} ORDER BY id"
        ))?;
        let rows = stmt.query_map(params![value], |r| {
            let earlier = match (
                r.get::<_, Option<i64>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<u32>>(6)?,
            ) {
                (Some(a), Some(m), Some(u)) => Some((AccountId(a), m, u)),
                _ => None,
            };
            Ok(WaitingDraft {
                id: r.get(0)?,
                account: AccountId(r.get(1)?),
                raw: r.get(2)?,
                message_id: r.get(3)?,
                earlier,
                signature: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Every template, the ones used last first, then by name.
    pub fn message_templates(&self) -> Result<Vec<MessageTemplate>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, name, subject, body FROM message_template
             ORDER BY used_at DESC, name COLLATE NOCASE, id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(MessageTemplate {
                id: r.get(0)?,
                name: r.get(1)?,
                subject: r.get(2)?,
                body: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Keeps a template, a new one when its id is 0. Returns its id.
    pub fn save_message_template(&self, t: &MessageTemplate) -> Result<i64> {
        if t.id != 0 {
            let changed = self.conn.execute(
                "UPDATE message_template SET name = ?2, subject = ?3, body = ?4 WHERE id = ?1",
                params![t.id, t.name, t.subject, t.body],
            )?;
            if changed > 0 {
                return Ok(t.id);
            }
        }
        self.conn.execute(
            "INSERT INTO message_template (name, subject, body) VALUES (?1, ?2, ?3)",
            params![t.name, t.subject, t.body],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn delete_message_template(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM message_template WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Notes that a template was just put in a message, so it lists first.
    pub fn message_template_used(&self, id: i64, now: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE message_template SET used_at = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        Ok(())
    }

    /// Forgets a draft that waited on this device.
    pub fn drop_waiting_draft(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM draft_waiting WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Deletes a message from the outbox, whatever its state. Only for a
    /// row nobody can be sending; the app takes rows with [Self::take_outgoing].
    pub fn drop_outgoing(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM outbox WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Where a message of the outbox stands (its `state`), or None when it
    /// is not there.
    pub fn outgoing_state(&self, id: i64) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT state FROM outbox WHERE id = ?1", params![id], |r| {
                r.get(0)
            })
            .optional()?)
    }

    /// Takes a message out of the outbox, to edit or delete it: only one
    /// nobody is sending, and not yet sent. None when it can't be taken;
    /// [Self::outgoing_state] then says why.
    pub fn take_outgoing(&self, id: i64) -> Result<Option<Outgoing>> {
        let Some(out) = self.outgoing(id)? else {
            return Ok(None);
        };
        // An unknown row may be taken: the person was told it may have
        // gone, and decides. Only the engine never resends one on its own
        // while its sender could still finish (see [Self::settle_unknown]).
        let taken = self.conn.execute(
            "DELETE FROM outbox WHERE id = ?1 AND state IN ('queued', 'refused', 'unknown')",
            params![id],
        )?;
        if taken == 1 {
            // A read receipt taken out of the outbox was not sent: its
            // message counts as declined, and offers none again.
            self.conn.execute(
                "UPDATE message_asks SET receipt = ?2, receipt_id = NULL WHERE receipt_id = ?1",
                params![out.ready.message_id, crate::mdn::Answer::Declined.code()],
            )?;
        }
        Ok((taken == 1).then_some(out))
    }

    /// Claims a waiting message whose time has come, for sender `me`:
    /// true when this call won it. Two senders, in one process or two,
    /// can't both win.
    pub fn claim_outgoing(&self, id: i64, me: &str, now: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE outbox SET state = 'sending', claim = ?2, claimed_at = ?3
              WHERE id = ?1 AND state = 'queued' AND (send_at IS NULL OR send_at <= ?3)",
            params![id, me, now],
        )? == 1)
    }

    /// Claims a sent message whose copy for Sent is still to file.
    pub fn claim_unfiled(&self, id: i64, me: &str, now: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE outbox SET state = 'filing', claim = ?2, claimed_at = ?3
              WHERE id = ?1 AND state = 'unfiled'",
            params![id, me, now],
        )? == 1)
    }

    /// An account's waiting messages whose time has come, oldest first.
    pub fn due_outgoing(&self, account: AccountId, now: i64) -> Result<Vec<i64>> {
        self.outgoing_ids(
            "account = ?1 AND state = 'queued' AND (send_at IS NULL OR send_at <= ?2)",
            params![account.0, now],
        )
    }

    /// An account's sent messages whose copy for Sent is still to file.
    pub fn unfiled_outgoing(&self, account: AccountId) -> Result<Vec<i64>> {
        self.outgoing_ids("account = ?1 AND state = 'unfiled'", params![account.0])
    }

    /// An account's messages that may have gone.
    pub fn unknown_outgoing(&self, account: AccountId) -> Result<Vec<i64>> {
        self.outgoing_ids("account = ?1 AND state = 'unknown'", params![account.0])
    }

    fn outgoing_ids(&self, filter: &str, values: impl rusqlite::Params) -> Result<Vec<i64>> {
        let mut stmt = self
            .conn
            .prepare(&format!("SELECT id FROM outbox WHERE {filter} ORDER BY id"))?;
        let ids = stmt.query_map(values, |r| r.get(0))?;
        Ok(ids.collect::<std::result::Result<_, _>>()?)
    }

    /// Claims of other senders not renewed since `before` (a sender
    /// renews its claim while it works, see `outbox::HEARTBEAT`) belong to
    /// a sender that died or stalled: a message being sent may have gone,
    /// so it becomes unknown, keeping who claimed it and when, and is
    /// never queued again while that sender could still finish (see
    /// [Self::settle_unknown]); a Sent copy being filed goes back to
    /// unfiled.
    pub fn expire_claims(&self, account: AccountId, me: &str, before: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE outbox SET state = 'unknown'
              WHERE account = ?1 AND state = 'sending'
                AND (claim IS NULL OR claim <> ?2) AND claimed_at < ?3",
            params![account.0, me, before],
        )?;
        self.conn.execute(
            "UPDATE outbox SET state = 'unfiled', claim = NULL
              WHERE account = ?1 AND state = 'filing'
                AND (claim IS NULL OR claim <> ?2) AND claimed_at < ?3",
            params![account.0, me, before],
        )?;
        Ok(())
    }

    /// Renews the claim `me` holds on a message it is working on.
    pub fn touch_claim(&self, id: i64, me: &str, now: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE outbox SET claimed_at = ?3 WHERE id = ?1 AND claim = ?2",
            params![id, me, now],
        )?;
        Ok(())
    }

    /// Why a message of the outbox was refused, or why it may have gone.
    pub fn outgoing_error(&self, id: i64) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT error FROM outbox WHERE id = ?1", params![id], |r| {
                r.get(0)
            })
            .optional()?
            .flatten())
    }

    /// Who claims a message of the outbox, and when they last said so.
    pub fn outgoing_claim(&self, id: i64) -> Result<Option<(String, i64)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT claim, claimed_at FROM outbox WHERE id = ?1 AND claim IS NOT NULL",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// The server took the message `me` claimed: it leaves the outbox,
    /// or, when its copy is not in Sent yet, stays out of sight to be filed.
    /// Should the row no longer be ours (taken from a sender silent for
    /// long, then queued again), it went all the same: it must not go
    /// again, so a waiting or refused row of it is settled too; one
    /// another sender has claimed meanwhile can't be stopped any more.
    pub fn sent_outgoing(&self, id: i64, me: &str, filed: bool) -> Result<()> {
        let ours = if filed {
            self.conn.execute(
                "DELETE FROM outbox WHERE id = ?1 AND claim = ?2",
                params![id, me],
            )?
        } else {
            self.conn.execute(
                "UPDATE outbox SET state = 'unfiled', claim = NULL, error = NULL
                  WHERE id = ?1 AND claim = ?2",
                params![id, me],
            )?
        };
        if ours > 0 {
            return Ok(());
        }
        let settled = if filed {
            self.conn.execute(
                "DELETE FROM outbox WHERE id = ?1 AND state IN ('queued', 'unknown', 'refused')",
                params![id],
            )?
        } else {
            self.conn.execute(
                "UPDATE outbox SET state = 'unfiled', claim = NULL, error = NULL
                  WHERE id = ?1 AND state IN ('queued', 'unknown', 'refused')",
                params![id],
            )?
        };
        if settled == 0 && self.outgoing_state(id)?.is_some() {
            crate::feedback::log(
                crate::feedback::Level::Warn,
                "outbox",
                "a message went while another sender held it",
            );
        }
        Ok(())
    }

    /// Puts back a message `me` claimed but could not send now (offline, a
    /// 4xx, a refused password): it waits again.
    pub fn release_outgoing(&self, id: i64, me: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE outbox SET state = 'queued', claim = NULL WHERE id = ?1 AND claim = ?2",
            params![id, me],
        )?;
        Ok(())
    }

    /// Keeps why the server refused a message `me` claimed; it stays until
    /// the person opens or deletes it.
    pub fn refused_outgoing(&self, id: i64, me: &str, reason: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE outbox SET state = 'refused', error = ?3, claim = NULL
              WHERE id = ?1 AND claim = ?2",
            params![id, me, reason],
        )?;
        Ok(())
    }

    /// A message `me` claimed may have gone: it waits for the person.
    pub fn uncertain_outgoing(&self, id: i64, me: &str, detail: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE outbox SET state = 'unknown', error = ?3, claim = NULL
              WHERE id = ?1 AND claim = ?2",
            params![id, me, detail],
        )?;
        Ok(())
    }

    /// The server told whether a message that may have gone did: sent, it
    /// leaves the outbox; not sent, it waits again, but only when no
    /// sender could still be sending it: one settled by its own sender
    /// (no claim left), or whose sender has said nothing since
    /// `quiet_before`. A sender that only seemed dead may still finish,
    /// and the server would then have it twice.
    pub fn settle_unknown(&self, id: i64, sent: bool, quiet_before: i64) -> Result<()> {
        if sent {
            self.conn.execute(
                "DELETE FROM outbox WHERE id = ?1 AND state = 'unknown'",
                params![id],
            )?;
        } else {
            self.conn.execute(
                "UPDATE outbox SET state = 'queued', error = NULL, claim = NULL
                  WHERE id = ?1 AND state = 'unknown'
                    AND (claim IS NULL OR claimed_at < ?2)",
                params![id, quiet_before],
            )?;
        }
        Ok(())
    }

    /// The person asks to send a message of the outbox again now: waiting,
    /// refused or maybe sent, it goes back in the queue, due at once. Not
    /// one a sender holds. Returns whether it was there to retry.
    pub fn retry_outgoing(&self, id: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE outbox SET state = 'queued', error = NULL, send_at = NULL, undo = 0
              WHERE id = ?1 AND claim IS NULL AND state IN ('queued', 'refused', 'unknown')",
            params![id],
        )? == 1)
    }

    /// Keeps the message as it went (dated when it went), for its Sent copy.
    pub fn set_outgoing_raw(&self, id: i64, me: &str, raw: &[u8]) -> Result<()> {
        self.conn.execute(
            "UPDATE outbox SET raw = ?3 WHERE id = ?1 AND claim = ?2",
            params![id, me, raw],
        )?;
        Ok(())
    }

    /// Runs SQL on the database, for tests that need to stage a failure.
    #[doc(hidden)]
    pub fn execute_for_tests(&self, sql: &str) -> Result<()> {
        self.conn.execute_batch(sql)?;
        Ok(())
    }

    pub fn signature(&self, id: i64) -> Result<Option<Signature>> {
        Ok(self.signatures()?.into_iter().find(|s| s.id == id))
    }

    /// Keeps an address book (again, when it is there already: its name
    /// and home are updated, its cards kept). Gives its id.
    pub fn add_address_book(
        &self,
        account: Option<AccountId>,
        kind: &str,
        home: &str,
        url: &str,
        name: &str,
        username: &str,
    ) -> Result<i64> {
        Ok(self.conn.query_row(
            "INSERT INTO address_book (account, kind, home, url, name, username)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (ifnull(account, 0), url) DO UPDATE SET
                 kind = excluded.kind, home = excluded.home, name = excluded.name,
                 username = excluded.username
             RETURNING id",
            params![account.map(|a| a.0), kind, home, url, name, username],
            |r| r.get(0),
        )?)
    }

    /// The address books kept on this device, an account's only with
    /// `account`, in the order they were added.
    pub fn address_books(&self, account: Option<AccountId>) -> Result<Vec<AddressBook>> {
        let mut stmt = self.conn.prepare(
            "SELECT b.id, b.account, b.kind, b.home, b.url, b.name, b.username, b.sync_token,
                    b.ctag, b.synced, b.error, b.error_at,
                    (SELECT COUNT(*) FROM contact_card c WHERE c.book = b.id), b.trust
             FROM address_book b WHERE ?1 IS NULL OR b.account = ?1 ORDER BY b.id",
        )?;
        let rows = stmt.query_map(params![account.map(|a| a.0)], |r| {
            Ok(AddressBook {
                id: r.get(0)?,
                account: r.get::<_, Option<i64>>(1)?.map(AccountId),
                kind: r.get(2)?,
                home: r.get(3)?,
                url: r.get(4)?,
                name: r.get(5)?,
                username: r.get(6)?,
                state: crate::contacts::BookState {
                    sync_token: r.get(7)?,
                    ctag: r.get(8)?,
                },
                synced: r.get(9)?,
                error: r.get(10)?,
                error_at: r.get(11)?,
                cards: r.get(12)?,
                trust: r.get(13)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Forgets an address book and its cards on this device.
    pub fn delete_address_book(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM address_book WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Turns an account's contacts off: its address books and their cards
    /// go from this device. Nothing changes on the server.
    pub fn delete_address_books(&self, account: AccountId) -> Result<()> {
        self.conn.execute(
            "DELETE FROM address_book WHERE account = ?1",
            params![account.0],
        )?;
        Ok(())
    }

    /// What an address book holds on this device: each card's href and
    /// etag, to tell the server's changes.
    pub fn contact_etags(&self, book: i64) -> Result<HashMap<String, String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT href, etag FROM contact_card WHERE book = ?1")?;
        let rows = stmt.query_map(params![book], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Keeps what a sync of an address book read (see
    /// [`crate::contacts::ContactWrite`]): each batch in one transaction;
    /// the sync state, with the time, only when it is done.
    pub fn write_contacts(
        &self,
        book: i64,
        write: &crate::contacts::ContactWrite,
        now: i64,
    ) -> Result<()> {
        use crate::contacts::ContactWrite;
        if let ContactWrite::Planned(_) = write {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        match write {
            ContactWrite::Planned(_) => {}
            ContactWrite::Cards(cards) => {
                for c in cards.iter() {
                    let id: i64 = tx.query_row(
                        "INSERT INTO contact_card (book, href, etag, uid, name, org, photo)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                         ON CONFLICT (book, href) DO UPDATE SET
                             etag = excluded.etag, uid = excluded.uid, name = excluded.name,
                             org = excluded.org, photo = excluded.photo
                         RETURNING id",
                        params![
                            book,
                            c.href,
                            c.etag,
                            c.card.uid,
                            c.card.name,
                            c.card.org,
                            c.card.photo
                        ],
                        |r| r.get(0),
                    )?;
                    tx.execute("DELETE FROM contact_email WHERE card = ?1", params![id])?;
                    if c.card.group {
                        continue;
                    }
                    for e in &c.card.emails {
                        tx.execute(
                            "INSERT INTO contact_email (card, email, label, pref)
                             VALUES (?1, lower(?2), ?3, ?4)",
                            params![id, e.email, e.label, e.pref],
                        )?;
                    }
                }
            }
            ContactWrite::Removed(hrefs) => {
                for href in hrefs.iter() {
                    tx.execute(
                        "DELETE FROM contact_card WHERE book = ?1 AND href = ?2",
                        params![book, href],
                    )?;
                }
            }
            ContactWrite::Done(state) => {
                tx.execute(
                    "UPDATE address_book SET sync_token = ?2, ctag = ?3, synced = ?4,
                         error = NULL, error_at = NULL
                     WHERE id = ?1",
                    params![book, state.sync_token, state.ctag, now],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Keeps the servers an address book's discovery trusted
    /// (`carddav::Found::trust`).
    pub fn set_address_book_trust(&self, book: i64, trust: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE address_book SET trust = ?2 WHERE id = ?1",
            params![book, trust],
        )?;
        Ok(())
    }

    /// Why an address book can't be read now; the cards already here
    /// stay and are still suggested.
    pub fn set_address_book_error(&self, book: i64, error: &str, at: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE address_book SET error = ?2, error_at = ?3 WHERE id = ?1",
            params![book, error, at],
        )?;
        Ok(())
    }

    /// The photo of the contact with this address (a small PNG, see
    /// [`crate::contacts::thumbnail`]), for the "sender pictures" switch.
    pub fn contact_photo(&self, email: &str) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn
            .query_row(CONTACT_PHOTO, params![email.trim()], |r| r.get(0))
            .optional()?)
    }

    pub fn add_calendar_source(
        &self,
        kind: &str,
        name: &str,
        url: &str,
        username: &str,
        account: Option<AccountId>,
    ) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO calendar_source (kind, name, url, username, account)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![kind, name, url, username, account.map(|a| a.0)],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn calendar_sources(&self) -> Result<Vec<CalendarSource>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, name, url, username, account, synced, every,
                    (SELECT trust FROM calendar_trust t WHERE t.source = id),
                    (SELECT error FROM calendar_error e WHERE e.source = id),
                    (SELECT at FROM calendar_error e WHERE e.source = id)
             FROM calendar_source LEFT JOIN calendar_refresh ON source = id
             ORDER BY id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(CalendarSource {
                id: r.get(0)?,
                kind: r.get(1)?,
                name: r.get(2)?,
                url: r.get(3)?,
                username: r.get(4)?,
                account: r.get::<_, Option<i64>>(5)?.map(AccountId),
                synced: r.get(6)?,
                refresh: r.get(7)?,
                trust: r.get::<_, Option<String>>(8)?.unwrap_or_default(),
                error: r.get(9)?,
                error_at: r.get(10)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete_calendar_source(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM calendar_source WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Keeps a source's calendars as the server lists them now: new ones
    /// are added, gone ones forgotten, the availability switch kept.
    pub fn set_calendars(
        &mut self,
        source: i64,
        calendars: &[crate::calendar::RemoteCalendar],
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        for c in calendars {
            tx.execute(
                "INSERT INTO calendar (source, url, name, color, read_only) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (source, url) DO UPDATE SET
                     name = excluded.name, color = excluded.color, read_only = excluded.read_only",
                params![source, c.url, c.name, c.color, c.read_only],
            )?;
        }
        let keep: Vec<&str> = calendars.iter().map(|c| c.url.as_str()).collect();
        let ids: Vec<(i64, String)> = {
            let mut stmt = tx.prepare("SELECT id, url FROM calendar WHERE source = ?1")?;
            let rows = stmt.query_map(params![source], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for (id, url) in ids {
            if !keep.contains(&url.as_str()) {
                tx.execute("DELETE FROM calendar WHERE id = ?1", params![id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Every connected calendar, by source, in the order they came.
    pub fn calendars(&self) -> Result<Vec<CalendarRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, source, url, name, color, read_only, availability FROM calendar ORDER BY source, id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(CalendarRow {
                id: r.get(0)?,
                source: r.get(1)?,
                url: r.get(2)?,
                name: r.get(3)?,
                color: r.get(4)?,
                read_only: r.get(5)?,
                availability: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_calendar_availability(&self, id: i64, on: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE calendar SET availability = ?2 WHERE id = ?1",
            params![id, on],
        )?;
        Ok(())
    }

    /// Replaces what a calendar holds; events marked free are not kept.
    pub fn set_calendar_events(
        &mut self,
        calendar: i64,
        events: &[crate::invite::Invite],
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM calendar_event WHERE calendar = ?1",
            params![calendar],
        )?;
        for e in events.iter().filter(|e| !e.transparent) {
            tx.execute(
                "INSERT INTO calendar_event (calendar, uid, start, end, all_day, floating, summary)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![calendar, e.uid, e.start, e.end, e.all_day, e.floating, e.summary],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn set_calendar_synced(&self, source: i64, at: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE calendar_source SET synced = ?2 WHERE id = ?1",
            params![source, at],
        )?;
        Ok(())
    }

    /// Keeps the servers a CalDAV source's discovery trusted
    /// (`calendar::Found::trust`), on this device.
    pub fn set_calendar_trust(&self, source: i64, trust: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO calendar_trust (source, trust) VALUES (?1, ?2)
             ON CONFLICT (source) DO UPDATE SET trust = excluded.trust",
            params![source, trust],
        )?;
        Ok(())
    }

    /// Keeps why a source could not be read (at `at`, Unix seconds), on
    /// this device; None, after a read that worked, forgets it. Nothing
    /// read before is touched.
    pub fn set_calendar_error(&self, source: i64, error: Option<&str>, at: i64) -> Result<()> {
        match error {
            Some(error) => self.conn.execute(
                "INSERT INTO calendar_error (source, error, at) VALUES (?1, ?2, ?3)
                 ON CONFLICT (source) DO UPDATE SET error = excluded.error, at = excluded.at",
                params![source, error, at],
            )?,
            None => self.conn.execute(
                "DELETE FROM calendar_error WHERE source = ?1",
                params![source],
            )?,
        };
        Ok(())
    }

    /// Keeps how often a feed asks to be read again; None forgets it.
    pub fn set_calendar_refresh(&self, source: i64, every: Option<i64>) -> Result<()> {
        match every {
            Some(every) => self.conn.execute(
                "INSERT INTO calendar_refresh (source, every) VALUES (?1, ?2)
                 ON CONFLICT (source) DO UPDATE SET every = excluded.every",
                params![source, every],
            )?,
            None => self.conn.execute(
                "DELETE FROM calendar_refresh WHERE source = ?1",
                params![source],
            )?,
        };
        Ok(())
    }

    /// The calendar a day found in a message went to, by its event uid.
    pub fn found_date(&self, uid: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT calendar FROM found_date WHERE uid = ?1",
                params![uid],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn set_found_date(&self, uid: &str, calendar: &str, at: i64) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO found_date (uid, calendar, added) VALUES (?1, ?2, ?3)",
            params![uid, calendar, at],
        )?;
        Ok(())
    }

    /// Marks a Vault notice given; false when it already was.
    pub fn take_vault_notice(&self, key: &str, tag: &str, at: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "INSERT OR IGNORE INTO vault_notice (key, tag, at) VALUES (?1, ?2, ?3)",
            params![key, tag, at],
        )? == 1)
    }

    /// The newest messages from a sender, across accounts, newest first.
    pub fn from_sender(&self, email: &str, limit: u32) -> Result<Vec<MessageSummary>> {
        let mut stmt = self.conn.prepare(
            "SELECT account, mailbox, uid, from_name, from_email, subject, preview, received_at, flags,
                message_id, refs, reply_to, to_list
             FROM message WHERE lower(from_email) = lower(?1) AND hidden = 0
             ORDER BY received_at DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![email.trim(), limit], row_to_summary)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Whether a person wrote this message, as the People tab judges:
    /// no list, newsletter, Vault mail or machine address.
    pub fn by_person(&self, account: AccountId, mailbox: &str, uid: u32) -> Result<bool> {
        Ok(self.conn.query_row(
            &format!(
                "SELECT EXISTS (SELECT 1 FROM message m
                 WHERE m.account = ?1 AND m.mailbox = ?2 AND m.uid = ?3 AND {PEOPLE})"
            ),
            params![account.0, mailbox, uid],
            |r| r.get(0),
        )?)
    }

    /// How much a sender writes since `since`: (emails, of which opened),
    /// and whether their mail goes to Newsletters.
    pub fn sender_stats(&self, email: &str, since: i64) -> Result<(u32, u32, bool)> {
        Ok(self.conn.query_row(
            "SELECT
                COUNT(*) FILTER (WHERE received_at >= ?2),
                COUNT(*) FILTER (WHERE received_at >= ?2 AND (flags & 1) = 1),
                EXISTS (SELECT 1 FROM message WHERE lower(from_email) = lower(?1)
                        AND folder = 'newsletters' AND hidden = 0)
             FROM message
             WHERE lower(from_email) = lower(?1) AND hidden = 0
               AND folder NOT IN ('sent', 'drafts')",
            params![email.trim(), since],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?)
    }

    /// The addresses a sender writes from: [email], and the others that
    /// carry the same full name (two words or more), each with how many
    /// emails came from it, the account most of them arrived in, and
    /// whether a server vouched for one of them. Most emails first.
    pub fn sender_addresses(&self, email: &str) -> Result<Vec<SenderAddress>> {
        let mut stmt = self.conn.prepare_cached(
            "WITH names AS (
                 SELECT DISTINCT lower(trim(from_name)) AS name FROM message
                 WHERE lower(from_email) = lower(?1) AND instr(trim(from_name), ' ') > 0
             )
             SELECT lower(m.from_email), m.account, COUNT(*),
                    MAX(COALESCE(b.verified, 0))
             FROM message m
             LEFT JOIN message_body b USING (account, mailbox, uid)
             WHERE m.hidden = 0 AND m.folder NOT IN ('sent', 'drafts') AND m.from_email != ''
               AND (lower(m.from_email) = lower(?1)
                    OR lower(trim(m.from_name)) IN (SELECT name FROM names))
             GROUP BY lower(m.from_email), m.account",
        )?;
        let rows = stmt
            .query_map(params![email.trim()], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    AccountId(r.get(1)?),
                    r.get::<_, u32>(2)?,
                    r.get::<_, bool>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut out: Vec<SenderAddress> = Vec::new();
        let mut most: HashMap<String, u32> = HashMap::new();
        for (address, account, emails, verified) in rows {
            let top = most.entry(address.clone()).or_default();
            let i = match out.iter().position(|a| a.email == address) {
                Some(i) => i,
                None => {
                    out.push(SenderAddress {
                        email: address.clone(),
                        account,
                        emails: 0,
                        verified: false,
                    });
                    out.len() - 1
                }
            };
            let a = &mut out[i];
            a.emails += emails;
            a.verified |= verified;
            if emails > *top {
                *top = emails;
                a.account = account;
            }
        }
        out.sort_by(|a, b| b.emails.cmp(&a.emails).then_with(|| a.email.cmp(&b.email)));
        Ok(out)
    }

    /// When you last wrote to an address, from the sent folders.
    pub fn last_sent_to(&self, email: &str) -> Result<Option<i64>> {
        let email = email.trim().to_lowercase();
        if email.is_empty() {
            return Ok(None);
        }
        // Someone never written to needs no walk through Sent, except while
        // `written_to` is still being filled from older Sent mail (a job
        // of `maintain`). The walk goes newest first down the folder's
        // index, which is in that order (no sorting), and stops at the
        // first match. The address is looked for as text (instr), never as
        // a LIKE pattern, so a `%` or `_` in it matches only itself.
        Ok(self
            .conn
            .query_row(LAST_SENT_TO, params![email], |r| r.get(0))
            .optional()?)
    }

    /// The message is a newsletter (bulk mail one can leave).
    pub fn is_newsletter(&self, account: AccountId, mailbox: &str, uid: u32) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT newsletter FROM message WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                |r| r.get::<_, bool>(0),
            )
            .optional()?
            .unwrap_or(false))
    }

    /// Events of the calendars that count for availability, overlapping
    /// a span. Floating and all-day times are wall-clock times, so the
    /// span is widened by a day each side and the caller narrows it.
    pub fn busy(&self, from: i64, to: i64) -> Result<Vec<Busy>> {
        let mut stmt = self.conn.prepare(
            "SELECT e.uid, e.summary, e.start, e.end, e.all_day, e.floating, c.name, c.color
             FROM calendar_event e JOIN calendar c ON c.id = e.calendar
             WHERE c.availability = 1 AND e.start < ?2 + 86400 AND e.end > ?1 - 86400
             ORDER BY e.start",
        )?;
        let rows = stmt.query_map(params![from, to], |r| {
            Ok(Busy {
                uid: r.get(0)?,
                summary: r.get(1)?,
                start: r.get(2)?,
                end: r.get(3)?,
                all_day: r.get(4)?,
                floating: r.get(5)?,
                calendar: r.get(6)?,
                color: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM setting WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO setting (key, value) VALUES (?1, ?2)",
            params![key, value],
        )?;
        Ok(())
    }

    /// What a kept message asks of its reader; nothing until its body is
    /// kept.
    pub fn message_asks(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
    ) -> Result<(crate::mdn::Asks, crate::mdn::Answer)> {
        Ok(self
            .conn
            .query_row(
                "SELECT receipt_to, return_path, original_recipient, high_priority, receipt
                   FROM message_asks WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                |r| {
                    Ok((
                        crate::mdn::Asks {
                            receipt_to: r.get(0)?,
                            return_path: r.get(1)?,
                            original_recipient: r.get(2)?,
                            high_priority: r.get(3)?,
                        },
                        crate::mdn::Answer::from_code(r.get(4)?),
                    ))
                },
            )
            .optional()?
            .unwrap_or_default())
    }

    /// Where a read receipt for a kept message would go, when the reader
    /// should offer one: asked for, safe to answer (it goes where the
    /// message came back from), not answered yet, not in spam, not from
    /// one of the account's own addresses, and not from a sender the
    /// account never sends them to.
    pub fn receipt_offered(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
    ) -> Result<Option<String>> {
        // Not in spam (by its name, or the account's own spam folder
        // whatever its name) nor in the trash.
        if crate::mdn::is_junk_mailbox(mailbox)
            || self
                .junk_mailbox(account)?
                .is_some_and(|junk| junk == mailbox)
        {
            return Ok(None);
        }
        let tag: Option<String> = self
            .conn
            .query_row(
                "SELECT folder FROM message WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                |r| r.get(0),
            )
            .optional()?;
        if tag.as_deref() == Some("trash") {
            return Ok(None);
        }
        let (asks, answer) = self.message_asks(account, mailbox, uid)?;
        if answer != crate::mdn::Answer::Unanswered {
            return Ok(None);
        }
        let Some(to) = asks.receipt_offered().map(str::to_owned) else {
            return Ok(None);
        };
        if matches!(
            self.folder_of(account, mailbox, uid)?,
            Some(Folder::Sent | Folder::Drafts)
        ) {
            return Ok(None);
        }
        let own = self.own_addresses(account)?;
        if own.iter().any(|o| o.eq_ignore_ascii_case(&to)) {
            return Ok(None);
        }
        let never: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM receipt_never WHERE account = ?1 AND email = ?2)",
            params![account.0, to],
            |r| r.get(0),
        )?;
        Ok((!never).then_some(to))
    }

    /// Keeps the person's answer to a read receipt: sent, or not; with
    /// [never], the account never offers one to that address again. Not
    /// sent takes a receipt already put in the outbox back out of it,
    /// unless it is going right now.
    pub fn answer_receipt(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        answer: crate::mdn::Answer,
        never: bool,
    ) -> Result<()> {
        self.keep_receipt_answer(account, mailbox, uid, answer, None, never)
    }

    fn keep_receipt_answer(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        answer: crate::mdn::Answer,
        queued: Option<&str>,
        never: bool,
    ) -> Result<()> {
        let (asks, _) = self.message_asks(account, mailbox, uid)?;
        if answer != crate::mdn::Answer::Sent {
            let waiting: Option<String> = self
                .conn
                .query_row(
                    "SELECT receipt_id FROM message_asks
                      WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                    params![account.0, mailbox, uid],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            if let Some(message_id) = waiting {
                self.conn.execute(
                    "DELETE FROM outbox WHERE account = ?1 AND message_id = ?2
                        AND state IN ('queued', 'refused', 'unknown')",
                    params![account.0, message_id],
                )?;
            }
        }
        self.conn.execute(
            "UPDATE message_asks SET receipt = ?4, receipt_id = ?5
              WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            params![account.0, mailbox, uid, answer.code(), queued],
        )?;
        if let (true, Some(to)) = (never, asks.receipt_to) {
            self.conn.execute(
                "INSERT OR IGNORE INTO receipt_never (account, email) VALUES (?1, ?2)",
                params![account.0, to.to_lowercase()],
            )?;
        }
        Ok(())
    }

    /// The message a read receipt answers, and the account's address it
    /// was written to (the receipt goes from it).
    pub fn receipt_original(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
    ) -> Result<Option<(crate::mdn::Original, Option<String>)>> {
        let (asks, _) = self.message_asks(account, mailbox, uid)?;
        let row = self
            .conn
            .query_row(
                "SELECT subject, message_id, refs FROM message
                  WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((subject, message_id, refs)) = row else {
            return Ok(None);
        };
        let own = self.own_addresses(account)?;
        let to = crate::groups::written_to(&own, &self.recipients(account, mailbox, uid)?)
            .map(str::to_owned);
        Ok(Some((
            crate::mdn::Original {
                subject,
                message_id,
                references: refs.split_whitespace().map(str::to_owned).collect(),
                original_recipient: asks.original_recipient,
            },
            to,
        )))
    }

    /// Every contact group, by name.
    pub fn contact_groups(&self) -> Result<Vec<crate::contact_groups::ContactGroup>> {
        let mut stmt = self.conn.prepare(
            "SELECT uid, name, addresses FROM contact_group WHERE deleted = 0
              ORDER BY name COLLATE NOCASE, uid",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(crate::contact_groups::ContactGroup {
                uid: r.get(0)?,
                name: r.get(1)?,
                addresses: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default(),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Keeps a contact group, a new one when its uid is empty, with its
    /// addresses tidied. Returns its uid.
    pub fn save_contact_group(
        &self,
        group: &crate::contact_groups::ContactGroup,
        now: i64,
    ) -> Result<String> {
        let uid = if group.uid.is_empty() {
            crate::contact_groups::new_uid()
        } else {
            group.uid.clone()
        };
        let addresses = crate::contact_groups::tidy(&group.addresses);
        self.conn.execute(
            "INSERT INTO contact_group (uid, name, addresses, updated_at, deleted)
             VALUES (?1, ?2, ?3, ?4, 0)
             ON CONFLICT (uid) DO UPDATE SET name = excluded.name,
                 addresses = excluded.addresses, updated_at = excluded.updated_at, deleted = 0",
            params![
                uid,
                group.name.trim(),
                serde_json::to_string(&addresses).unwrap_or_else(|_| "[]".into()),
                now,
            ],
        )?;
        Ok(uid)
    }

    /// Deletes a contact group. Its row stays, marked deleted and
    /// emptied, so a merge with another device sees it went.
    pub fn delete_contact_group(&self, uid: &str, now: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE contact_group SET deleted = 1, addresses = '[]', updated_at = ?2 WHERE uid = ?1",
            params![uid, now],
        )?;
        Ok(())
    }

    /// Turns a feature of Settings › Features on or off.
    pub fn set_feature(&self, key: &str, on: bool) -> Result<()> {
        self.set_setting(key, if on { "true" } else { crate::features::OFF })?;
        if key == crate::features::NEWSLETTERS {
            refile_inbox(&self.conn)?;
        }
        Ok(())
    }

    /// The picture kept for a mail domain, and when it was looked up.
    pub fn sender_picture(&self, domain: &str) -> Result<Option<(crate::pictures::Picture, i64)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT kind, png, fetched_at FROM sender_picture WHERE domain = ?1",
                params![domain],
                |r| {
                    Ok((
                        crate::pictures::Picture {
                            kind: crate::pictures::Kind::from_tag(&r.get::<_, String>(0)?),
                            png: r.get(1)?,
                        },
                        r.get(2)?,
                    ))
                },
            )
            .optional()?)
    }

    pub fn set_sender_picture(
        &self,
        domain: &str,
        picture: &crate::pictures::Picture,
        now: i64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO sender_picture (domain, kind, png, fetched_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![domain, picture.kind.tag(), picture.png, now],
        )?;
        Ok(())
    }

    /// Forgets every kept picture, so they are looked up again.
    pub fn clear_sender_pictures(&self) -> Result<()> {
        self.conn.execute("DELETE FROM sender_picture", [])?;
        Ok(())
    }

    /// Whether the account's server vouched for mail from this domain at
    /// least once (see [`Store::sender_verified`]).
    pub fn domain_verified(&self, domain: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                // Only the bodies a server vouched for (a small partial
                // index), and the address compared as text: a `%` or `_`
                // in the domain is not a pattern.
                "SELECT 1 FROM message_body b
                 JOIN message m USING (account, mailbox, uid)
                 WHERE b.verified = 1
                   AND substr(lower(m.from_email), -length(?1) - 1) = '@' || ?1
                 LIMIT 1",
                params![domain.to_ascii_lowercase()],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    pub fn remove_setting(&self, key: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM setting WHERE key = ?1", params![key])?;
        Ok(())
    }

    /// Notes what was stopped in a message, once.
    pub fn log_privacy(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        now: i64,
        counts: PrivacyCounts,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO privacy_log
             (account, mailbox, uid, read_at, trackers, links, pixels, suspicious)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                account.0,
                mailbox,
                uid,
                now,
                counts.trackers,
                counts.links,
                counts.pixels,
                counts.suspicious
            ],
        )?;
        Ok(())
    }

    /// What was stopped in messages first read since `since`.
    pub fn privacy_totals(&self, since: i64) -> Result<PrivacyCounts> {
        Ok(self.conn.query_row(
            "SELECT COALESCE(SUM(trackers), 0), COALESCE(SUM(links), 0),
                    COALESCE(SUM(pixels), 0), COALESCE(SUM(suspicious), 0)
             FROM privacy_log WHERE read_at >= ?1",
            params![since],
            |r| {
                Ok(PrivacyCounts {
                    trackers: r.get(0)?,
                    links: r.get(1)?,
                    pixels: r.get(2)?,
                    suspicious: r.get(3)?,
                })
            },
        )?)
    }

    pub fn unread_count(
        &self,
        folder: Folder,
        within: impl Into<Within>,
        section: impl Into<ListFilter>,
    ) -> Result<u32> {
        let within = within.into();
        let filter = section.into();
        let section = section_sql(filter) + &within.sql();
        let dedupe = cross_account_sql(
            &within,
            &(section.clone() + " AND (m.flags & 1) = 0"),
            &filter,
        );
        let sql = format!(
            "SELECT COUNT(*) FROM message m
             WHERE m.folder = ?1 AND m.hidden = 0 AND (m.flags & 1) = 0
               AND (?2 IS NULL OR m.account = ?2){section}{dedupe}"
        );
        let key = format!("{sql}|{}|{:?}", folder.tag(), within.account());
        self.cached_count(key, || {
            Ok(self
                .conn
                .query_row(&sql, params![folder.tag(), within.account()], |r| r.get(0))?)
        })
    }

    /// What the list headers of one message said.
    pub fn list_info(&self, account: AccountId, mailbox: &str, uid: u32) -> Result<ListInfo> {
        Ok(self
            .conn
            .query_row(
                "SELECT newsletter, unsubscribe, one_click, bulk FROM message
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                |r| {
                    Ok(ListInfo {
                        newsletter: r.get(0)?,
                        unsubscribe: r.get(1)?,
                        one_click: r.get(2)?,
                        bulk: r.get(3)?,
                        receipt: None,
                    })
                },
            )
            .optional()?
            .unwrap_or_default())
    }

    /// The messages sent from PEC mailboxes, with what their receipts say,
    /// newest first; of one account, or of all.
    pub fn pec_sent(&self, account: Option<AccountId>) -> Result<Vec<pec::Sent>> {
        let mut stmt = self.conn.prepare(
            "SELECT r.account, r.mailbox, r.uid, r.kind, r.refers, r.recipients, r.reason,
                    m.subject, m.received_at, r.verified
             FROM pec_receipt r
             JOIN message m ON m.account = r.account AND m.mailbox = r.mailbox AND m.uid = r.uid
             WHERE m.hidden = 0 AND (?1 IS NULL OR r.account = ?1)",
        )?;
        let rows = stmt.query_map(params![account.map(|a| a.0)], |r| {
            Ok((
                pec::Stored {
                    account: AccountId(r.get(0)?),
                    mailbox: r.get(1)?,
                    uid: r.get(2)?,
                    kind: pec::Kind::Accepted,
                    refers: r.get(4)?,
                    recipients: list(&r.get::<_, String>(5)?),
                    reason: r.get(6)?,
                    subject: r.get(7)?,
                    received_at: r.get(8)?,
                    verified: r.get(9)?,
                },
                r.get::<_, String>(3)?,
            ))
        })?;
        let mut receipts = Vec::new();
        for row in rows {
            let (stored, kind) = row?;
            if let Some(kind) = pec::Kind::from_tag(&kind) {
                receipts.push(pec::Stored { kind, ..stored });
            }
        }
        Ok(pec::gather(receipts))
    }

    /// To, Cc, Reply-To and the rest of [`ReplyInfo::envelope`]; None for
    /// mail kept before they were read.
    pub fn envelope(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
    ) -> Result<Option<crate::envelope::Envelope>> {
        let json: Option<Option<String>> = self
            .conn
            .query_row(
                "SELECT envelope FROM message WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                |r| r.get(0),
            )
            .optional()?;
        Ok(json
            .flatten()
            .and_then(|j| crate::envelope::Envelope::from_json(&j)))
    }

    /// Keeps the envelope read again from the whole message.
    pub fn set_envelope(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        envelope: &crate::envelope::Envelope,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE message SET envelope = ?4 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            params![account.0, mailbox, uid, envelope.to_json()],
        )?;
        Ok(())
    }

    /// Mutes the conversation of a message, or unmutes it: new mail in a
    /// muted one arrives read and makes no notice. It stays in the inbox.
    pub fn set_thread_muted(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        muted: bool,
    ) -> Result<()> {
        let thread = self.thread_of(account, mailbox, uid)?;
        if thread.is_empty() {
            return Ok(());
        }
        if muted {
            self.conn.execute(
                "INSERT OR IGNORE INTO muted_thread (account, thread) VALUES (?1, ?2)",
                params![account.0, thread],
            )?;
        } else {
            self.conn.execute(
                "DELETE FROM muted_thread WHERE account = ?1 AND thread = ?2",
                params![account.0, thread],
            )?;
        }
        Ok(())
    }

    /// Whether the conversation of a message is muted.
    pub fn thread_muted(&self, account: AccountId, mailbox: &str, uid: u32) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM message m JOIN muted_thread t
                ON t.account = m.account AND t.thread = m.thread
              WHERE m.account = ?1 AND m.mailbox = ?2 AND m.uid = ?3)",
            params![account.0, mailbox, uid],
            |r| r.get(0),
        )?)
    }

    /// Every address a message went to, as [`ReplyInfo::recipients`]:
    /// empty for mail kept before they were read.
    pub fn recipients(&self, account: AccountId, mailbox: &str, uid: u32) -> Result<String> {
        Ok(self
            .conn
            .query_row(
                "SELECT recipients FROM message WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_default())
    }

    /// Keeps the addresses mail went to, read again for mail kept before.
    pub fn set_recipients(
        &mut self,
        account: AccountId,
        mailbox: &str,
        recipients: &[(u32, String)],
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "UPDATE message SET recipients = ?4
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            )?;
            let mut written = tx.prepare(NOTE_WRITTEN_TO_ONE)?;
            for (uid, to) in recipients {
                stmt.execute(params![account.0, mailbox, uid, to])?;
                written.execute(params![account.0, mailbox, uid])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The other addresses an account sends from, by address.
    pub fn aliases(&self, account: AccountId) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT email FROM account_alias WHERE account = ?1 ORDER BY email")?;
        let rows = stmt.query_map(params![account.0], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// The account's own address, then its aliases: every address it
    /// sends from.
    pub fn own_addresses(&self, account: AccountId) -> Result<Vec<String>> {
        let Some(a) = self.account(account)? else {
            return Ok(Vec::new());
        };
        let mut out = vec![a.email.to_lowercase()];
        out.extend(self.aliases(account)?.into_iter().map(|e| e.to_lowercase()));
        Ok(out)
    }

    pub fn add_alias(&self, account: AccountId, email: &str) -> Result<()> {
        let email = email.trim().to_lowercase();
        if self
            .account(account)?
            .is_some_and(|a| a.email.eq_ignore_ascii_case(&email))
        {
            return Ok(());
        }
        self.conn.execute(
            "INSERT OR IGNORE INTO account_alias (account, email) VALUES (?1, ?2)",
            params![account.0, email],
        )?;
        Ok(())
    }

    /// Forgets an alias, and takes it out of its group.
    pub fn remove_alias(&self, account: AccountId, email: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM account_alias WHERE account = ?1 AND email = ?2",
            params![account.0, email.trim()],
        )?;
        self.conn.execute(
            "DELETE FROM group_address WHERE account = ?1 AND email = ?2",
            params![account.0, email.trim()],
        )?;
        Ok(())
    }

    /// Addresses the account's Sent mail went from that are neither its own
    /// nor an alias yet, the most used first: aliases to add with a tap.
    pub fn alias_suggestions(&self, account: AccountId) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT lower(m.from_email) AS e FROM message m JOIN account a ON a.id = m.account
             WHERE m.account = ?1 AND m.folder = 'sent' AND m.from_email LIKE '%@%'
               AND lower(m.from_email) <> lower(a.email)
               AND lower(m.from_email) NOT IN
                   (SELECT lower(email) FROM account_alias WHERE account = ?1)
             GROUP BY e ORDER BY count(*) DESC, e LIMIT 5",
        )?;
        let rows = stmt.query_map(params![account.0], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Every group, in order, with its addresses.
    pub fn address_groups(&self) -> Result<Vec<AddressGroup>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, name, color, signature, send_from, separate_inbox, notify
             FROM address_group ORDER BY position, id",
        )?;
        let mut groups: Vec<AddressGroup> = stmt
            .query_map([], |r| {
                Ok(AddressGroup {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    color: r.get(2)?,
                    signature: r.get(3)?,
                    send_from: r.get(4)?,
                    separate_inbox: r.get(5)?,
                    notify: r.get(6)?,
                    addresses: Vec::new(),
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        let mut stmt = self.conn.prepare_cached(
            "SELECT account, email FROM group_address WHERE grp = ?1 ORDER BY position, rowid",
        )?;
        for g in &mut groups {
            g.addresses = stmt
                .query_map(params![g.id], |r| {
                    Ok(GroupAddress {
                        account: AccountId(r.get(0)?),
                        email: r.get(1)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
        }
        Ok(groups)
    }

    /// Keeps a group, a new one (last) when its id is 0, with exactly its
    /// addresses: one taken from another group leaves that one. Returns
    /// its id.
    pub fn save_address_group(&mut self, g: &AddressGroup) -> Result<i64> {
        let tx = self.conn.transaction()?;
        let changed = if g.id != 0 {
            tx.execute(
                "UPDATE address_group SET name = ?2, color = ?3, signature = ?4, send_from = ?5,
                    separate_inbox = ?6, notify = ?7 WHERE id = ?1",
                params![
                    g.id,
                    g.name,
                    g.color,
                    g.signature,
                    g.send_from,
                    g.separate_inbox,
                    g.notify
                ],
            )?
        } else {
            0
        };
        let id = if changed > 0 {
            g.id
        } else {
            tx.execute(
                "INSERT INTO address_group
                    (name, color, signature, send_from, separate_inbox, notify, position)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6,
                         (SELECT COALESCE(MAX(position), -1) + 1 FROM address_group))",
                params![
                    g.name,
                    g.color,
                    g.signature,
                    g.send_from,
                    g.separate_inbox,
                    g.notify
                ],
            )?;
            tx.last_insert_rowid()
        };
        tx.execute("DELETE FROM group_address WHERE grp = ?1", params![id])?;
        for (i, a) in g.addresses.iter().enumerate() {
            tx.execute(
                "INSERT OR REPLACE INTO group_address (grp, account, email, position)
                 VALUES (?1, ?2, ?3, ?4)",
                params![id, a.account.0, a.email.trim().to_lowercase(), i as i64],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    pub fn delete_address_group(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM address_group WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Whether mail with these recipients makes notices: not when the
    /// address it was written to is in a group with notices off.
    pub fn notifies(&self, account: AccountId, recipients: &str) -> Result<bool> {
        let own = self.own_addresses(account)?;
        let Some(to) =
            crate::groups::written_to(&own, recipients).or(own.first().map(String::as_str))
        else {
            return Ok(true);
        };
        Ok(self
            .conn
            .query_row(
                "SELECT g.notify FROM group_address ga JOIN address_group g ON g.id = ga.grp
                 WHERE ga.account = ?1 AND ga.email = ?2",
                params![account.0, to],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(true))
    }

    /// The group an address is in, if any.
    pub fn group_of(&self, email: &str) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row(
                "SELECT grp FROM group_address WHERE email = ?1",
                params![email.trim()],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Messages of a folder cached before their list headers were read,
    /// newest first, at most `limit`.
    pub fn unchecked_lists(
        &self,
        account: AccountId,
        mailbox: &str,
        limit: u32,
    ) -> Result<Vec<u32>> {
        let mut stmt = self.conn.prepare(
            "SELECT uid FROM message WHERE account = ?1 AND mailbox = ?2 AND list_checked = 0
             ORDER BY uid DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![account.0, mailbox, limit], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Stores what the list headers said, and files inbox mail again:
    /// newsletters leave the inbox for Newsletters.
    pub fn set_list_info(
        &mut self,
        account: AccountId,
        mailbox: &str,
        lists: &[(u32, ListInfo)],
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(&format!(
                "UPDATE message SET newsletter = ?4, unsubscribe = ?5, one_click = ?6,
                    bulk = ?7, list_checked = 1,
                    folder = CASE WHEN folder IN ('inbox', 'newsletters') THEN {} ELSE folder END
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                inbox_zone("from_email", "?4")
            ))?;
            let mut mailto = tx.prepare(NOTE_LIST_MAILTO)?;
            for (uid, list) in lists {
                stmt.execute(params![
                    account.0,
                    mailbox,
                    uid,
                    list.newsletter,
                    list.unsubscribe,
                    list.one_click,
                    list.bulk
                ])?;
                if let Some(address) = list_mailto(&list.unsubscribe) {
                    mailto.execute([address])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Puts a sender's inbox mail in People or in Notifications from now
    /// on, whatever its headers say; None lets the headers decide again.
    pub fn set_sender_side(&self, email: &str, people: Option<bool>) -> Result<()> {
        match people {
            Some(people) => self.conn.execute(
                "INSERT INTO sender_side (email, people) VALUES (lower(?1), ?2)
                 ON CONFLICT (email) DO UPDATE SET people = excluded.people",
                params![email, people],
            )?,
            None => self.conn.execute(
                "DELETE FROM sender_side WHERE email = lower(?1)",
                params![email],
            )?,
        };
        Ok(())
    }

    /// Where the inbox mail of a sender goes from now on, the mail already
    /// there included: [`Folder::Inbox`] or [`Folder::Newsletters`].
    pub fn set_sender_zone(&self, email: &str, zone: Folder) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO sender_zone (email, zone) VALUES (lower(?1), ?2)
             ON CONFLICT (email) DO UPDATE SET zone = excluded.zone",
            params![email, zone.tag()],
        )?;
        tx.execute(
            "UPDATE message SET folder = ?2
             WHERE folder IN ('inbox', 'newsletters') AND lower(from_email) = lower(?1)",
            params![email, zone.tag()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Of an account's newest `limit` newsletters, the ones whose body is
    /// not cached yet, newest first: what to fetch for reading offline.
    pub fn newsletters_without_body(
        &self,
        account: AccountId,
        limit: u32,
    ) -> Result<Vec<(String, u32)>> {
        // Among the newest `limit` only: older ones are fetched when opened,
        // so the cache doesn't fill with every newsletter ever received.
        let mut stmt = self.conn.prepare(
            "SELECT mailbox, uid FROM (
                 SELECT m.account, m.mailbox, m.uid, m.received_at FROM message m
                 WHERE m.account = ?1 AND m.folder = 'newsletters'
                 ORDER BY m.received_at DESC LIMIT ?2) m
             WHERE NOT EXISTS (
                 SELECT 1 FROM message_body b
                 WHERE b.account = m.account AND b.mailbox = m.mailbox AND b.uid = m.uid)
             ORDER BY m.received_at DESC",
        )?;
        let rows = stmt.query_map(params![account.0, limit], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Of the newest `limit` Inbox messages of an account's folder, the
    /// ones whose body is not cached yet: fetched ahead, so opening one
    /// doesn't wait on the server.
    pub fn inbox_without_body(
        &self,
        account: AccountId,
        mailbox: &str,
        limit: u32,
    ) -> Result<Vec<u32>> {
        // Among the newest `limit` only: going further back would, round
        // after round, end with every message of the inbox cached whole.
        let mut stmt = self.conn.prepare(
            "SELECT uid FROM (
                 SELECT m.account, m.mailbox, m.uid, m.received_at FROM message m
                 WHERE m.account = ?1 AND m.mailbox = ?2 AND m.folder = 'inbox' AND m.hidden = 0
                 ORDER BY m.received_at DESC LIMIT ?3) m
             WHERE NOT EXISTS (
                 SELECT 1 FROM message_body b
                 WHERE b.account = m.account AND b.mailbox = m.mailbox AND b.uid = m.uid)
             ORDER BY m.received_at DESC",
        )?;
        let rows = stmt.query_map(params![account.0, mailbox, limit], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Newsletters of every account (or one), newest first, addressed by
    /// position, each with its reading time in minutes (0 until its body
    /// is known).
    pub fn newsletters_page(
        &self,
        account: Option<AccountId>,
        offset: u32,
        limit: u32,
    ) -> Result<Vec<(MessageSummary, u32)>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT account, mailbox, uid, from_name, from_email, subject, preview, received_at, flags,
                    message_id, refs, reply_to, to_list, words
             FROM message
             WHERE folder = 'newsletters' AND hidden = 0 AND (?3 IS NULL OR account = ?3)
               AND account NOT IN (SELECT account FROM account_removal)
             ORDER BY received_at DESC, account, uid DESC
             LIMIT ?1 OFFSET ?2",
        )?;
        let rows = stmt.query_map(params![limit, offset, account.map(|a| a.0)], |r| {
            Ok((row_to_summary(r)?, crate::newsletter::minutes(r.get(13)?)))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Looks at up to `limit` messages of a mailbox not looked at for the
    /// Vault yet, newest first: those whose body is here make their card
    /// now. Returns the ones worth fetching the body of.
    pub fn vault_unchecked(
        &self,
        account: AccountId,
        mailbox: &str,
        now: i64,
        limit: u32,
    ) -> Result<Vec<u32>> {
        if !crate::features::on(&self.conn, crate::features::VAULT)? {
            return Ok(Vec::new());
        }
        let tx = self.conn.unchecked_transaction()?;
        // Too old, or mail that never makes a card: nothing to look at.
        tx.execute(
            &format!(
                "UPDATE message SET vault_checked = 1
             WHERE account = ?1 AND mailbox = ?2 AND vault_checked = 0
               AND (received_at < ?3 OR folder IN ('sent', 'drafts', 'newsletters'))
               AND NOT {PINNED}",
            ),
            params![account.0, mailbox, now - VAULT_SPAN],
        )?;
        let rows: Vec<(u32, String, bool, bool)> = {
            let mut stmt = tx.prepare(&format!(
                "SELECT m.uid, m.subject, EXISTS (
                     SELECT 1 FROM message_body b WHERE b.account = m.account
                         AND b.mailbox = m.mailbox AND b.uid = m.uid AND b.format > 0),
                     {PINNED}
                 FROM message m
                 WHERE m.account = ?1 AND m.mailbox = ?2 AND m.vault_checked = 0
                 ORDER BY m.received_at DESC LIMIT ?3"
            ))?;
            let rows = stmt.query_map(params![account.0, mailbox, limit], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let mut wanted = Vec::new();
        for (uid, subject, cached, pinned) in rows {
            if cached {
                let body = self.full_body(account, mailbox, uid)?.unwrap_or_default();
                file_card(&tx, account, mailbox, uid, &body)?;
            } else if pinned || crate::vault::candidate(&subject) {
                wanted.push(uid);
            } else {
                // HTML with schema.org data is only seen once the body is
                // here: when it is opened, or fetched for another reason.
                set_vault_checked(&tx, account, mailbox, uid)?;
            }
        }
        tx.commit()?;
        Ok(wanted)
    }

    /// "Move to Vault": the message makes a card wherever it goes, read
    /// again now if its body is here. One without a Message-ID can't be
    /// followed into another folder; returns whether it was pinned.
    pub fn pin_to_vault(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        now: i64,
    ) -> Result<bool> {
        let tx = self.conn.unchecked_transaction()?;
        let id: Option<String> = tx
            .query_row(
                "SELECT message_id FROM message WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                |r| r.get(0),
            )
            .optional()?;
        let Some(id) = id.filter(|id| !id.is_empty()) else {
            return Ok(false);
        };
        tx.execute(
            "INSERT OR IGNORE INTO vault_pin (message_id, pinned_at) VALUES (?1, ?2)",
            params![id, now],
        )?;
        if let Some(body) = self.full_body(account, mailbox, uid)? {
            file_card(&tx, account, mailbox, uid, &body)?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// Marks messages looked at for the Vault without a card, as when
    /// their body is too big to fetch for it.
    pub fn skip_vault(&self, account: AccountId, mailbox: &str, uids: &[u32]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for uid in uids {
            set_vault_checked(&tx, account, mailbox, *uid)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The Vault's cards from mail received since `since`, of every
    /// account (or one), newest first, one per key (the newest email
    /// about a parcel says where it is), with the list each email is in.
    pub fn vault_cards(
        &self,
        account: Option<AccountId>,
        since: i64,
    ) -> Result<Vec<(MessageSummary, Option<Folder>, crate::vault::Card)>> {
        if !crate::features::on(&self.conn, crate::features::VAULT)? {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT m.account, m.mailbox, m.uid, m.from_name, m.from_email, m.subject, m.preview,
                    m.received_at, m.flags, m.message_id, m.refs, m.reply_to, m.to_list,
                    c.data, p.key IS NOT NULL, m.folder
             FROM vault_card c
             JOIN message m USING (account, mailbox, uid)
             LEFT JOIN vault_paid p ON p.key = c.key
             WHERE m.hidden = 0 AND m.received_at >= ?1 AND (?2 IS NULL OR m.account = ?2)
             ORDER BY m.received_at DESC, m.account, m.uid DESC",
        )?;
        let rows = stmt.query_map(params![since, account.map(|a| a.0)], |r| {
            Ok((
                row_to_summary(r)?,
                r.get::<_, String>(13)?,
                r.get::<_, bool>(14)?,
                Folder::from_tag(&r.get::<_, String>(15)?),
            ))
        })?;
        let mut read = Vec::new();
        for row in rows {
            let (m, data, marked, folder) = row?;
            let Ok(card) = serde_json::from_str::<crate::vault::Card>(&data) else {
                continue;
            };
            read.push((m, folder, card, marked));
        }
        // A charge that failed is settled once the same sender sends a
        // receipt after it.
        let mut receipts: std::collections::HashMap<String, i64> = Default::default();
        for (m, _, card, _) in &read {
            if card.kind == crate::vault::Kind::Bill && card.paid && card.status.is_empty() {
                let at = receipts
                    .entry(m.from_name.trim().to_lowercase())
                    .or_default();
                *at = (*at).max(m.received_at);
            }
        }
        // One card per key, the newest; older emails about it add what
        // the newest leaves out (an order's total, its return window) and
        // the day it began.
        let mut seen: std::collections::HashMap<String, usize> = Default::default();
        let mut cards: Vec<(MessageSummary, Option<Folder>, crate::vault::Card)> = Vec::new();
        for (m, folder, mut card, marked) in read {
            if let Some(&at) = seen.get(&card.key) {
                let kept = &mut cards[at].2;
                if kept.amount.is_none() && card.amount.is_some() {
                    kept.amount = card.amount;
                    kept.currency = card.currency;
                }
                if kept.return_days == 0 {
                    kept.return_days = card.return_days;
                }
                kept.first = crate::vault::Day::local(m.received_at, 0).to_string();
                continue;
            }
            seen.insert(card.key.clone(), cards.len());
            card.first = crate::vault::Day::local(m.received_at, 0).to_string();
            card.paid |= marked;
            if card.status == "failed"
                && receipts
                    .get(&m.from_name.trim().to_lowercase())
                    .is_some_and(|&at| at > m.received_at)
            {
                card.paid = true;
            }
            // Cards made before a receipt read as paid follow at once.
            if card.kind == crate::vault::Kind::Bill && !card.paid {
                card.paid = crate::vault::says_paid(&m.subject, "");
            }
            crate::vault::mend(&mut card);
            cards.push((m, folder, card));
        }
        Ok(cards)
    }

    /// Marks a bill paid, or not, by its card key.
    pub fn set_paid(&self, key: &str, paid: bool, now: i64) -> Result<()> {
        if paid {
            self.conn.execute(
                "INSERT OR REPLACE INTO vault_paid (key, paid_at) VALUES (?1, ?2)",
                params![key, now],
            )?;
        } else {
            self.conn
                .execute("DELETE FROM vault_paid WHERE key = ?1", params![key])?;
        }
        Ok(())
    }

    /// Messages of a folder whose files are not listed yet, newest first.
    /// Mail you sent or drafted lists none: the board shows what came in.
    pub fn files_unchecked(
        &self,
        account: AccountId,
        mailbox: &str,
        limit: u32,
    ) -> Result<Vec<u32>> {
        self.conn.execute(
            "UPDATE message SET files_checked = 1
             WHERE account = ?1 AND mailbox = ?2 AND files_checked = 0
               AND folder IN ('sent', 'drafts')",
            params![account.0, mailbox],
        )?;
        let mut stmt = self.conn.prepare_cached(
            "SELECT uid FROM message
             WHERE account = ?1 AND mailbox = ?2 AND files_checked = 0
             ORDER BY received_at DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![account.0, mailbox, limit], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Mends up to `limit` previews made before they followed the reader,
    /// newest first: a message whose body is here is mended now. Returns
    /// the ones whose start has to be fetched again.
    pub fn previews_to_mend(
        &self,
        account: AccountId,
        mailbox: &str,
        limit: u32,
    ) -> Result<Vec<u32>> {
        let rows: Vec<(u32, bool)> = {
            let mut stmt = self.conn.prepare_cached(
                "SELECT m.uid, EXISTS (
                     SELECT 1 FROM message_body b WHERE b.account = m.account
                         AND b.mailbox = m.mailbox AND b.uid = m.uid AND b.format > 0)
                 FROM preview_stale p JOIN message m ON m.account = p.account
                     AND m.mailbox = p.mailbox AND m.uid = p.uid
                 WHERE p.account = ?1 AND p.mailbox = ?2
                 ORDER BY m.received_at DESC LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![account.0, mailbox, limit], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let mut here = Vec::new();
        let mut wanted = Vec::new();
        for (uid, cached) in rows {
            if cached {
                let body = self.full_body(account, mailbox, uid)?.unwrap_or_default();
                here.push((
                    uid,
                    crate::imap::reader_preview(&body.text, body.html.as_deref()),
                ));
            } else {
                wanted.push(uid);
            }
        }
        self.mend_previews(account, mailbox, &here)?;
        Ok(wanted)
    }

    /// Keeps previews made again; an empty one leaves the old in place.
    /// The messages are mended either way, so they aren't asked again.
    pub fn mend_previews(
        &self,
        account: AccountId,
        mailbox: &str,
        previews: &[(u32, String)],
    ) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for (uid, preview) in previews {
            if !preview.is_empty() {
                tx.execute(
                    "UPDATE message SET preview = ?4
                     WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                    params![account.0, mailbox, uid, preview],
                )?;
            }
            tx.execute(
                "DELETE FROM preview_stale WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Keeps the files listed from the server's outline of each message.
    /// A message whose body came meanwhile keeps the body's list.
    pub fn set_listed_files(
        &self,
        account: AccountId,
        mailbox: &str,
        listed: &[(u32, Vec<Attachment>)],
    ) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for (uid, files) in listed {
            let open = tx.execute(
                "UPDATE message SET files_checked = 1
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND files_checked = 0",
                params![account.0, mailbox, uid],
            )?;
            if open == 0 {
                continue;
            }
            for a in files {
                tx.execute(
                    "INSERT OR IGNORE INTO attachment
                         (account, mailbox, uid, part, name, mime, size, section, encoding)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![
                        account.0,
                        mailbox,
                        uid,
                        a.part,
                        a.name,
                        a.mime,
                        a.size as i64,
                        a.section,
                        a.encoding
                    ],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The files received in every account (or one), newest first, with
    /// the message each came with and the list it is in. Mail you sent
    /// or drafted is left out.
    pub fn files(
        &self,
        account: Option<AccountId>,
        limit: u32,
    ) -> Result<Vec<(MessageSummary, Option<Folder>, Attachment)>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT m.account, m.mailbox, m.uid, m.from_name, m.from_email, m.subject, m.preview,
                    m.received_at, m.flags, m.message_id, m.refs, m.reply_to, m.to_list,
                    a.part, a.name, a.mime, a.size, a.section, a.encoding, m.folder
             FROM attachment a
             JOIN message m USING (account, mailbox, uid)
             WHERE m.hidden = 0 AND m.folder NOT IN ('sent', 'drafts')
               AND (?1 IS NULL OR m.account = ?1)
             ORDER BY m.received_at DESC, m.account, m.uid DESC, a.part
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![account.map(|a| a.0), limit], |r| {
            Ok((
                row_to_summary(r)?,
                Folder::from_tag(&r.get::<_, String>(19)?),
                row_to_attachment(r, 13)?,
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// How many files a message has, and how many are pictures.
    pub fn file_count(&self, account: AccountId, mailbox: &str, uid: u32) -> Result<(u32, u32)> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(mime LIKE 'image/%'), 0) FROM attachment
             WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            params![account.0, mailbox, uid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }

    /// Whether a message carries an invite, as far as its cached body says.
    pub fn has_invite(&self, account: AccountId, mailbox: &str, uid: u32) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM message_body
             WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND calendar IS NOT NULL)",
            params![account.0, mailbox, uid],
            |r| r.get(0),
        )?)
    }

    /// The small preview kept for an attached picture.
    pub fn thumb(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        name: &str,
    ) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn
            .query_row(
                "SELECT data FROM attachment_thumb
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND name = ?4",
                params![account.0, mailbox, uid, name],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn set_thumb(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        name: &str,
        data: &[u8],
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO attachment_thumb (account, mailbox, uid, name, data)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![account.0, mailbox, uid, name, data],
        )?;
        Ok(())
    }

    /// Keeps when messages of a folder come back, as their keywords say.
    pub fn set_snooze_times(
        &self,
        account: AccountId,
        mailbox: &str,
        times: &[(u32, Option<i64>)],
    ) -> Result<()> {
        if times.is_empty() {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        for (uid, until) in times {
            tx.execute(
                "UPDATE message SET snooze_until = ?4 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid, until],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// When a message comes back from Snoozed, as this device knows.
    pub fn snooze_until(&self, account: AccountId, mailbox: &str, uid: u32) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row(
                "SELECT COALESCE(m.snooze_until, s.until) FROM message m
                 LEFT JOIN snooze s ON s.account = m.account AND s.message_id = m.message_id
                 WHERE m.account = ?1 AND m.mailbox = ?2 AND m.uid = ?3",
                params![account.0, mailbox, uid],
                |r| r.get(0),
            )
            .optional()?
            .flatten())
    }

    /// Snoozes messages: remembers when each comes back, by Message-ID
    /// (the move to Snoozed gives them new UIDs), and hides them until
    /// the move reaches the server.
    pub fn snooze(
        &self,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        until: i64,
    ) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for uid in uids {
            tx.execute(
                "INSERT OR REPLACE INTO snooze (account, message_id, until)
                 SELECT account, message_id, ?4 FROM message
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND message_id != ''",
                params![account.0, mailbox, uid, until],
            )?;
            tx.execute(
                "UPDATE message SET hidden = 1, snooze_until = ?4
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid, until],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Forgets when messages were to come back, as they do.
    pub fn forget_snoozes(&self, account: AccountId, mailbox: &str, uids: &[u32]) -> Result<()> {
        for uid in uids {
            self.conn.execute(
                "DELETE FROM snooze WHERE account = ?1 AND message_id IN (
                     SELECT message_id FROM message
                     WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND message_id != '')",
                params![account.0, mailbox, uid],
            )?;
        }
        Ok(())
    }

    /// Waits for a reply too: snoozed messages also come back as soon as
    /// someone else writes in their thread after `since`.
    pub fn snooze_unless_reply(
        &self,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        since: i64,
    ) -> Result<()> {
        for uid in uids {
            self.conn.execute(
                "UPDATE snooze SET unless_reply = ?4 WHERE account = ?1 AND message_id IN (
                     SELECT message_id FROM message
                     WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND message_id != '')",
                params![account.0, mailbox, uid, since],
            )?;
        }
        Ok(())
    }

    /// Queues the waking of the snoozed messages whose time has come, and
    /// hides them meanwhile. Returns how many.
    pub fn queue_wakes(&self, account: AccountId, now: i64) -> Result<usize> {
        let tx = self.conn.unchecked_transaction()?;
        let queued = tx.execute(
            &format!(
                "INSERT INTO pending_change (account, mailbox, uid, change, target)
             SELECT m.account, m.mailbox, m.uid, 'wake', COALESCE(m.snooze_until, s.until)
             FROM message m
             LEFT JOIN snooze s ON s.account = m.account AND s.message_id = m.message_id
             WHERE m.account = ?1 AND m.folder = 'snoozed' AND m.hidden = 0
               AND (COALESCE(m.snooze_until, s.until) <= ?2 OR {}) AND NOT EXISTS (
                   SELECT 1 FROM pending_change p
                   WHERE p.account = m.account AND p.mailbox = m.mailbox AND p.uid = m.uid)",
                REPLIED
            ),
            params![account.0, now],
        )?;
        tx.execute(
            "UPDATE message SET hidden = 1
             WHERE account = ?1 AND folder = 'snoozed' AND hidden = 0 AND EXISTS (
                 SELECT 1 FROM pending_change p
                 WHERE p.account = message.account AND p.mailbox = message.mailbox
                   AND p.uid = message.uid AND p.change = 'wake')",
            params![account.0],
        )?;
        tx.commit()?;
        Ok(queued)
    }

    /// When the watcher must look again on its own, mail or no mail: the
    /// next snoozed message coming back, the next mail sent later, or the
    /// next reminder after `now` (so a reply that came is known by then).
    pub fn next_due(&self, account: AccountId, now: i64) -> Result<Option<i64>> {
        let send: Option<i64> = self.conn.query_row(
            "SELECT MIN(send_at) FROM outbox WHERE account = ?1 AND state = 'queued'",
            params![account.0],
            |r| r.get(0),
        )?;
        let remind: Option<i64> = self.conn.query_row(
            "SELECT MIN(at) FROM reply_reminder WHERE account = ?1 AND at > ?2",
            params![account.0, now],
            |r| r.get(0),
        )?;
        // A change the server refused, tried again.
        let retry: Option<i64> = self.conn.query_row(
            "SELECT MIN(next_try_at) FROM pending_change WHERE account = ?1 AND next_try_at > 0",
            params![account.0],
            |r| r.get(0),
        )?;
        Ok([self.next_wake(account)?, send, remind, retry]
            .into_iter()
            .flatten()
            .min())
    }

    /// When the next snoozed message of an account comes back.
    pub fn next_wake(&self, account: AccountId) -> Result<Option<i64>> {
        // A reply that came brings its message back now.
        Ok(self.conn.query_row(
            &format!(
                "SELECT MIN(CASE WHEN {REPLIED} THEN 0 ELSE COALESCE(m.snooze_until, s.until) END)
                 FROM message m
                 LEFT JOIN snooze s ON s.account = m.account AND s.message_id = m.message_id
                 WHERE m.account = ?1 AND m.folder = 'snoozed' AND m.hidden = 0"
            ),
            params![account.0],
            |r| r.get(0),
        )?)
    }

    /// Snoozed messages of every account (or one), the soonest back
    /// first, with when they come back (None when no device knows).
    pub fn snoozed(
        &self,
        account: Option<AccountId>,
    ) -> Result<Vec<(MessageSummary, Option<i64>)>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT m.account, m.mailbox, m.uid, m.from_name, m.from_email, m.subject, m.preview,
                    m.received_at, m.flags, m.message_id, m.refs, m.reply_to, m.to_list,
                    COALESCE(m.snooze_until, s.until) AS until
             FROM message m
             LEFT JOIN snooze s ON s.account = m.account AND s.message_id = m.message_id
             WHERE m.folder = 'snoozed' AND m.hidden = 0 AND (?1 IS NULL OR m.account = ?1)
             ORDER BY until IS NULL, until, m.received_at DESC",
        )?;
        let rows = stmt.query_map(params![account.map(|a| a.0)], |r| {
            Ok((row_to_summary(r)?, r.get(13)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Waiting: mail you sent to people in the last [`WAITING_DAYS`] that
    /// is still the last word of its conversation, newest first. Mail to
    /// lists, machines or only yourself, short closers ("Thanks!") and
    /// mail you stopped waiting on are left out. Each keeps in
    /// `reply.recipients` only the people it waits on.
    pub fn waiting(&self, account: Option<AccountId>, now: i64) -> Result<Vec<MessageSummary>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT m.account, m.mailbox, m.uid, m.from_name, m.from_email, m.subject, m.preview,
                    m.received_at, m.flags, m.message_id, m.refs, m.reply_to, m.to_list,
                    m.recipients
             FROM message m
             WHERE m.folder = 'sent' AND m.hidden = 0 AND m.message_id != ''
               AND m.received_at >= ?2 AND (?1 IS NULL OR m.account = ?1)
               AND m.account NOT IN (SELECT account FROM account_removal)
               AND NOT EXISTS (SELECT 1 FROM waiting_done d
                   WHERE d.account = m.account AND d.message_id = m.message_id)
               AND NOT EXISTS (SELECT 1 FROM message n
                   WHERE n.account = m.account AND n.thread = m.thread AND m.thread != ''
                     AND n.hidden = 0
                     AND n.folder != 'drafts' AND n.message_id != m.message_id
                     AND (n.received_at > m.received_at
                          OR (n.received_at = m.received_at AND n.folder != 'sent')))
             ORDER BY m.received_at DESC, m.uid DESC",
        )?;
        let since = now - WAITING_DAYS * 86_400;
        let rows = stmt
            .query_map(params![account.map(|a| a.0), since], |r| {
                let mut m = row_to_summary(r)?;
                m.reply.recipients = r.get(13)?;
                Ok(m)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut own: HashMap<AccountId, Vec<String>> = HashMap::new();
        let mut out = Vec::new();
        for mut m in rows {
            if closer(&m.preview) || not_a_question(&m.subject) {
                continue;
            }
            if let std::collections::hash_map::Entry::Vacant(e) = own.entry(m.account) {
                e.insert(self.own_addresses(m.account)?);
            }
            let mine = &own[&m.account];
            let mut people = Vec::new();
            for a in m.reply.recipients.split_whitespace() {
                let a = a.to_lowercase();
                if !mine.contains(&a) && !machine_address(&a) && !self.is_list(&a)? {
                    people.push(a);
                }
            }
            if !people.is_empty() {
                m.reply.recipients = people.join(" ");
                out.push(m);
            }
        }
        Ok(out)
    }

    /// The address sends mail one can leave, a newsletter or a list, or
    /// is where a list takes requests to leave it.
    fn is_list(&self, email: &str) -> Result<bool> {
        // Both lookups use an index: the sender's own mail, and the
        // addresses lists take leave requests at (`list_mailto`).
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM message WHERE lower(from_email) = ?1
                 AND (newsletter = 1 OR unsubscribe != ''))
             OR EXISTS (SELECT 1 FROM list_mailto WHERE email = ?1)",
            params![email],
            |r| r.get(0),
        )?)
    }

    /// Leaves sent mail out of Waiting, and forgets its reminder; the mail
    /// itself stays in Sent.
    pub fn stop_waiting(&self, account: AccountId, message_id: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO waiting_done (account, message_id) VALUES (?1, ?2)",
            params![account.0, message_id],
        )?;
        self.set_reply_reminder(account, message_id, None)
    }

    /// "Remind me if nobody replies": sent mail `message_id` comes back to
    /// the top of the inbox at `at` (Unix seconds) if it still waits for a
    /// reply then. None forgets it. Kept on this device, as Waiting is;
    /// mail not sent yet can have one too, by the Message-ID it will go
    /// with.
    pub fn set_reply_reminder(
        &self,
        account: AccountId,
        message_id: &str,
        at: Option<i64>,
    ) -> Result<()> {
        match at {
            Some(at) => self.conn.execute(
                "INSERT OR REPLACE INTO reply_reminder (account, message_id, at, noticed)
                 VALUES (?1, ?2, ?3, 0)",
                params![account.0, message_id, at],
            )?,
            None => self.conn.execute(
                "DELETE FROM reply_reminder WHERE account = ?1 AND message_id = ?2",
                params![account.0, message_id],
            )?,
        };
        Ok(())
    }

    /// When each reminder of an account (or of all) comes back, by
    /// account and Message-ID.
    pub fn reply_reminders(
        &self,
        account: Option<AccountId>,
    ) -> Result<HashMap<(AccountId, String), i64>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT account, message_id, at FROM reply_reminder
             WHERE ?1 IS NULL OR account = ?1",
        )?;
        let rows = stmt.query_map(params![account.map(|a| a.0)], |r| {
            Ok(((AccountId(r.get(0)?), r.get(1)?), r.get(2)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Mail of Waiting whose reminder has come by `now`, with when: it is
    /// back at the top of the inbox, the latest back first. Mail someone
    /// answered is no longer in Waiting, so its reminder never shows.
    pub fn reminded(
        &self,
        account: Option<AccountId>,
        now: i64,
    ) -> Result<Vec<(MessageSummary, i64)>> {
        let times = self.reply_reminders(account)?;
        if times.is_empty() {
            return Ok(Vec::new());
        }
        let mut out: Vec<(MessageSummary, i64)> = self
            .waiting(account, now)?
            .into_iter()
            .filter_map(|m| {
                let at = *times.get(&(m.account, m.reply.message_id.clone()))?;
                (at <= now).then_some((m, at))
            })
            .collect();
        out.sort_by_key(|(m, at)| (std::cmp::Reverse(*at), std::cmp::Reverse(m.received_at)));
        Ok(out)
    }

    /// The reminders back by `now` that have had no notification yet,
    /// marked as given: each notifies once.
    pub fn take_reminded(&self, now: i64) -> Result<Vec<(MessageSummary, i64)>> {
        let mut out = Vec::new();
        for (m, at) in self.reminded(None, now)? {
            let marked = self.conn.execute(
                "UPDATE reply_reminder SET noticed = 1
                 WHERE account = ?1 AND message_id = ?2 AND noticed = 0",
                params![m.account.0, m.reply.message_id],
            )?;
            if marked > 0 {
                out.push((m, at));
            }
        }
        Ok(out)
    }

    /// Forgets the reminders of an account's sent mail that is no longer
    /// the last word of its conversation: someone replied, or you wrote
    /// again. Waiting leaves the same mail out. Returns how many.
    pub fn drop_answered_reminders(&self, account: AccountId) -> Result<usize> {
        Ok(self.conn.execute(
            "DELETE FROM reply_reminder WHERE account = ?1 AND EXISTS (
                 SELECT 1 FROM message m JOIN message n
                     ON n.account = m.account AND n.thread = m.thread
                 WHERE m.account = reply_reminder.account
                   AND m.message_id = reply_reminder.message_id
                   AND m.folder = 'sent' AND m.thread != '' AND n.hidden = 0
                   AND n.folder != 'drafts' AND n.message_id != m.message_id
                   AND (n.received_at > m.received_at
                        OR (n.received_at = m.received_at AND n.folder != 'sent')))",
            params![account.0],
        )?)
    }

    /// Messages matching a search, newest first, with how many match in
    /// all. Hidden messages are left out.
    pub fn search(&self, query: &Query, limit: u32) -> Result<Found> {
        if query.is_empty() {
            return Ok(Found::default());
        }
        let crate::search::Where { sql, args, fts } =
            query.sql(" FROM message m", &self.search_folders(query)?);
        let total: u32 = self.conn.query_row(
            &format!("SELECT COUNT(*){sql}"),
            rusqlite::params_from_iter(&args),
            |r| r.get(0),
        )?;
        // The page first, by rowid alone; then each row with its
        // snippet: snippet() for every match before the sort was most of
        // the time of a common word.
        let mut page_args = args.clone();
        page_args.push(limit.into());
        let rowids: Vec<i64> = {
            let mut stmt = self.conn.prepare(&format!(
                "SELECT m.rowid {sql}
                 ORDER BY m.received_at DESC, m.account, m.uid DESC
                 LIMIT ?{}",
                page_args.len()
            ))?;
            let rows = stmt.query_map(rusqlite::params_from_iter(&page_args), |r| r.get(0))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        let (snippet, from, at) = if fts {
            (
                "snippet(message_fts, 3, char(2), char(3), '…', 14)",
                " FROM message m JOIN message_fts ON message_fts.rowid = m.rowid
                  WHERE message_fts MATCH ?1 AND m.rowid = ?2",
                2,
            )
        } else {
            ("''", " FROM message m WHERE m.rowid = ?1", 1)
        };
        let mut stmt = self.conn.prepare(&format!(
            "SELECT m.account, m.mailbox, m.uid, m.from_name, m.from_email, m.subject, m.preview,
                    m.received_at, m.flags, m.message_id, m.refs, m.reply_to, m.to_list, {snippet},
                    EXISTS (SELECT 1 FROM attachment x
                            WHERE x.account = m.account AND x.mailbox = m.mailbox AND x.uid = m.uid)
             {from}"
        ))?;
        let mut hits = Vec::with_capacity(rowids.len());
        for rowid in rowids {
            let row = |r: &rusqlite::Row| {
                let snippet: String = r.get(13)?;
                Ok(Hit {
                    message: row_to_summary(r)?,
                    // A body snippet only says something when the body matched.
                    snippet: if snippet.contains('\u{2}') {
                        without_quote_marks(&snippet)
                    } else {
                        String::new()
                    },
                    files: r.get(14)?,
                })
            };
            let hit = if at == 2 {
                stmt.query_row(params![args[0], rowid], row)
            } else {
                stmt.query_row(params![rowid], row)
            }
            .optional()?;
            hits.extend(hit);
        }
        Ok(Found { total, hits })
    }

    /// The files of the messages a search finds, newest message first.
    pub fn search_files(
        &self,
        query: &Query,
        limit: u32,
    ) -> Result<Vec<(MessageSummary, Attachment)>> {
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let crate::search::Where { sql, mut args, .. } = query.sql(
            " FROM message m JOIN attachment a USING (account, mailbox, uid)",
            &self.search_folders(query)?,
        );
        args.push(limit.into());
        let mut stmt = self.conn.prepare(&format!(
            "SELECT m.account, m.mailbox, m.uid, m.from_name, m.from_email, m.subject, m.preview,
                    m.received_at, m.flags, m.message_id, m.refs, m.reply_to, m.to_list,
                    a.part, a.name, a.mime, a.size, a.section, a.encoding
             {sql}
             ORDER BY m.received_at DESC, m.account, m.uid DESC, a.part
             LIMIT ?{}",
            args.len()
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(&args), |r| {
            Ok((row_to_summary(r)?, row_to_attachment(r, 13)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Senders whose name or address matches the search's words, the ones
    /// with the most messages first.
    pub fn search_people(&self, query: &Query, limit: u32) -> Result<Vec<Person>> {
        let Some(expr) = query.people_fts() else {
            return Ok(Vec::new());
        };
        let mut stmt = self.conn.prepare(&format!(
            "SELECT MAX(m.from_name), lower(m.from_email), COUNT(*)
             FROM message m JOIN message_fts ON message_fts.rowid = m.rowid
             WHERE message_fts MATCH ?1 AND m.hidden = 0 AND {PEOPLE}
             GROUP BY lower(m.from_email)
             ORDER BY COUNT(*) DESC, MAX(m.received_at) DESC
             LIMIT ?2"
        ))?;
        let people = stmt
            .query_map(params![expr, limit], |r| {
                Ok(Person {
                    name: r.get(0)?,
                    email: r.get(1)?,
                    messages: r.get(2)?,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        Ok(people)
    }

    /// The people the person writes to most since `since` (Unix seconds),
    /// then the ones who write most, each with the account their newest
    /// message came to: the "Frequent contacts" of an empty search. Once
    /// anything sent is on the device, only people written to are listed,
    /// so shops and services that write often stay out.
    pub fn frequent_people(&self, since: i64, limit: u32) -> Result<Vec<(Person, AccountId)>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT MAX(m.from_name), lower(m.from_email), COUNT(*),
                    (SELECT n.account FROM message n WHERE lower(n.from_email) = lower(m.from_email)
                     ORDER BY n.received_at DESC LIMIT 1),
                    MAX(m.received_at)
             FROM message m
             WHERE m.hidden = 0 AND m.received_at >= ?1 AND {PEOPLE}
             GROUP BY lower(m.from_email)"
        ))?;
        let mut people = stmt
            .query_map(params![since], |r| {
                Ok((
                    Person {
                        name: r.get(0)?,
                        email: r.get(1)?,
                        messages: r.get(2)?,
                    },
                    AccountId(r.get(3)?),
                    r.get::<_, i64>(4)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut written: HashMap<String, u32> = HashMap::new();
        let mut stmt = self.conn.prepare(
            "SELECT recipients FROM message
             WHERE folder = 'sent' AND hidden = 0 AND received_at >= ?1",
        )?;
        for row in stmt.query_map(params![since], |r| r.get::<_, String>(0))? {
            for email in row?.split_whitespace() {
                *written.entry(email.to_lowercase()).or_default() += 1;
            }
        }
        let to = |p: &Person| written.get(&p.email).copied().unwrap_or(0);
        if people.iter().any(|(p, _, _)| to(p) > 0) {
            people.retain(|(p, _, _)| to(p) > 0);
        }
        people.sort_by(|(a, _, a_at), (b, _, b_at)| {
            (to(b), b.messages, b_at).cmp(&(to(a), a.messages, a_at))
        });
        Ok(people
            .into_iter()
            .take(limit as usize)
            .map(|(p, account, _)| (p, account))
            .collect())
    }

    /// The names and addresses of the people in the mail on this device,
    /// those who wrote most first, up to `limit`, then up to `limit` of
    /// the address books' cards: what a problem report's
    /// log must never carry ([`crate::feedback::set_known_people`]).
    pub fn known_people(&self, limit: u32) -> Result<(Vec<String>, Vec<String>)> {
        let mut stmt = self.conn.prepare(
            "SELECT MAX(from_name), lower(from_email) FROM message
             WHERE from_email IS NOT NULL AND from_email != ''
             GROUP BY lower(from_email) ORDER BY COUNT(*) DESC LIMIT ?1",
        )?;
        let mut names = Vec::new();
        let mut addresses = Vec::new();
        let mut seen_names: HashSet<String> = HashSet::new();
        let mut seen_addresses: HashSet<String> = HashSet::new();
        for row in stmt.query_map(params![limit], |r| {
            Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?))
        })? {
            let (name, email) = row?;
            if let Some(name) = name.filter(|n| !n.trim().is_empty()) {
                seen_names.insert(name.clone());
                names.push(name);
            }
            seen_addresses.insert(email.clone());
            addresses.push(email);
        }
        // The people in the address books, whose names and addresses are
        // just as private.
        let mut stmt = self.conn.prepare(
            "SELECT c.name, e.email FROM contact_card c
             LEFT JOIN contact_email e ON e.card = c.id
             ORDER BY c.id LIMIT ?1",
        )?;
        for row in stmt.query_map(params![limit], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })? {
            let (name, email) = row?;
            if !name.trim().is_empty() && seen_names.insert(name.clone()) {
                names.push(name);
            }
            if let Some(email) = email.filter(|e| seen_addresses.insert(e.clone())) {
                addresses.push(email);
            }
        }
        Ok((names, addresses))
    }

    /// The people to suggest while an address is typed, as on
    /// `ComposeSuggest`: whose name or address starts with `typed` (any word
    /// of the name, or of a contact's organization), first those written
    /// to, then the address books' contacts, then those who wrote, the
    /// most recent first (contacts by name). Mail machines, newsletters
    /// and the person's own addresses are left out; a contact's address is
    /// kept even when it looks like a machine's, since the person saved
    /// it. It reads the people the mail knows (`correspondent`) by what
    /// is typed, on their index, never the whole mailbox.
    pub fn suggest_recipients(&self, typed: &str, limit: usize) -> Result<Vec<Suggestion>> {
        let typed = typed.trim().to_lowercase();
        if typed.is_empty() {
            return Ok(Vec::new());
        }
        self.note_correspondents()?;
        let own: HashSet<String> = self
            .conn
            .prepare(
                "SELECT lower(email) FROM account UNION SELECT lower(email) FROM account_alias",
            )?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let words = |text: &str| -> bool {
            let text = text.to_lowercase();
            text.starts_with(&typed)
                || text
                    .split(|c: char| c.is_whitespace() || c == '.' || c == '-')
                    .any(|w| w.starts_with(&typed))
        };
        // Address -> (name, label) of the contacts that match, the
        // preferred address of a card first when two cards share one.
        let mut contacts: HashMap<String, (String, String)> = HashMap::new();
        let mut stmt = self.conn.prepare(CONTACTS_TO_SUGGEST)?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (email, name, org, label) = row?;
            if own.contains(&email) || contacts.contains_key(&email) {
                continue;
            }
            if email.starts_with(&typed) || words(&name) || (!org.is_empty() && words(&org)) {
                contacts.insert(email, (name, label));
            }
        }
        // Address -> (name, last written to, last wrote) of the people the
        // mail knows whose address or name starts with what is typed: read
        // in the order they are suggested in, each once across the
        // accounts, until `limit` of them (contacts aside) are in.
        let mut known: HashMap<String, (String, i64, i64)> = HashMap::new();
        let mut people = 0;
        let end = format!("{typed}{}", char::MAX);
        let mut matched = self.conn.prepare_cached(CORRESPONDENTS_TYPED)?;
        let mut is_person = self.conn.prepare_cached(&correspondent_is_person())?;
        let mut name_of = self.conn.prepare_cached(CORRESPONDENT_NAME)?;
        let mut rows = matched.query(params![typed, end])?;
        while people < limit {
            let Some(r) = rows.next()? else {
                break;
            };
            let (email, to, from): (String, i64, i64) = (r.get(0)?, r.get(1)?, r.get(2)?);
            let contact = contacts.contains_key(&email);
            // Written to, or a person who wrote (not a list or a machine,
            // which the person may have answered meanwhile).
            let keep = contact
                || (!own.contains(&email)
                    && !machine_address(&email)
                    && (to > 0 || is_person.query_row([&email], |r| r.get(0))?));
            if !keep {
                continue;
            }
            let name: String = name_of
                .query_row([&email], |r| r.get(0))
                .optional()?
                .unwrap_or_default();
            known.insert(email, (name, to, from));
            if !contact {
                people += 1;
            }
        }
        drop(rows);
        // The contacts the mail knows by another key (their card's name or
        // organization): written to, they are suggested with those written
        // to, and with the name in their mail when the card has none.
        let mut times = self.conn.prepare_cached(CORRESPONDENT_TIMES)?;
        for email in contacts.keys() {
            if !known.contains_key(email) {
                let (to, from): (i64, i64) =
                    times.query_row([email], |r| Ok((r.get(0)?, r.get(1)?)))?;
                let name: String = name_of
                    .query_row([email], |r| r.get(0))
                    .optional()?
                    .unwrap_or_default();
                known.insert(email.clone(), (name, to, from));
            }
        }
        let mut found: Vec<(String, (String, i64, i64))> = known.into_iter().collect();
        // Written to first, newest first; then contacts, by name; then who
        // wrote, newest first.
        let tier = |email: &str, at: &(String, i64, i64)| {
            if at.1 > 0 {
                2
            } else if contacts.contains_key(email) {
                1
            } else {
                0
            }
        };
        let contact_name = |email: &str| {
            contacts
                .get(email)
                .map(|(n, _)| n.to_lowercase())
                .unwrap_or_default()
        };
        found.sort_by(|(a_email, a), (b_email, b)| {
            let (ta, tb) = (tier(a_email, a), tier(b_email, b));
            tb.cmp(&ta)
                .then_with(|| match ta {
                    2 => b.1.cmp(&a.1),
                    1 => contact_name(a_email).cmp(&contact_name(b_email)),
                    _ => b.2.cmp(&a.2),
                })
                .then_with(|| a_email.cmp(b_email))
        });
        Ok(found
            .into_iter()
            .take(limit)
            .map(|(email, (name, written, _))| {
                let (from_contacts, contact_name, label) = match contacts.get(&email) {
                    Some((n, l)) => (true, n.clone(), l.clone()),
                    None => (false, String::new(), String::new()),
                };
                Suggestion {
                    // The name the person saved wins over the one in mail.
                    name: if contact_name.is_empty() {
                        name
                    } else {
                        contact_name
                    },
                    email,
                    written_to: written > 0,
                    from_contacts,
                    label,
                }
            })
            .collect())
    }

    /// What was searched lately, the newest first.
    pub fn recent_searches(&self) -> Result<Vec<String>> {
        Ok(self
            .setting(RECENT_SEARCHES)?
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(str::to_owned)
            .collect())
    }

    /// Keeps a search at the top of the recent ones (at most
    /// [`RECENT_SEARCHES_KEPT`]), or with `forget` takes it out.
    pub fn note_search(&self, query: &str, forget: bool) -> Result<()> {
        let query = query.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut recent = self.recent_searches()?;
        recent.retain(|q| *q != query);
        if !forget && !query.is_empty() {
            recent.insert(0, query);
        }
        recent.truncate(RECENT_SEARCHES_KEPT);
        self.set_setting(RECENT_SEARCHES, &recent.join("\n"))
    }

    /// Forgets every recent search.
    pub fn clear_searches(&self) -> Result<()> {
        self.set_setting(RECENT_SEARCHES, "")
    }

    /// How many messages on this device a search looks through: all of
    /// them, or one account's with `account:`, or one group's with `group:`.
    pub fn indexed(&self, query: &Query) -> Result<u32> {
        if query.account().is_none() && query.group().is_none() {
            // Every row, counted on the smallest index, less the ones
            // hidden for an undo from their own small one.
            return Ok(self.conn.query_row(
                "SELECT (SELECT COUNT(*) FROM message)
                      - (SELECT COUNT(*) FROM message WHERE hidden = 1)",
                [],
                |r| r.get(0),
            )?);
        }
        let group = query
            .group()
            .map_or(String::new(), |g| crate::groups::Within::Group(g).sql());
        Ok(self.conn.query_row(
            &format!(
                "SELECT COUNT(*) FROM message m
                 WHERE m.hidden IN (0, 2) AND (?1 IS NULL OR m.account IN
                    (SELECT id FROM account WHERE lower(name) = lower(?1) OR lower(email) = lower(?1))){group}"
            ),
            params![query.account()],
            |r| r.get(0),
        )?)
    }

    /// How much room the mail takes on this device: the database file,
    /// the part of it that is free for reuse, and per account the messages
    /// and the bytes of the whole messages and pictures kept for reading
    /// offline. Reads every cached body's length: call it off the thread
    /// that draws.
    pub fn storage(&self) -> Result<Storage> {
        let page = self
            .conn
            .pragma_query_value(None, "page_size", |r| r.get::<_, i64>(0))?
            .max(0) as u64;
        let pages = self
            .conn
            .pragma_query_value(None, "page_count", |r| r.get::<_, i64>(0))?
            .max(0) as u64;
        let free = self
            .conn
            .pragma_query_value(None, "freelist_count", |r| r.get::<_, i64>(0))?
            .max(0) as u64;
        let mut stmt = self.conn.prepare(
            "SELECT a.id,
                    (SELECT COUNT(*) FROM message m WHERE m.account = a.id),
                    (SELECT COALESCE(SUM(octet_length(b.text) + COALESCE(octet_length(b.html), 0)
                                         + COALESCE(octet_length(b.calendar), 0)), 0)
                     FROM message_body b WHERE b.account = a.id AND b.format >= 0),
                    (SELECT COALESCE(SUM(octet_length(i.data)), 0)
                     FROM inline_image i WHERE i.account = a.id)
                  + (SELECT COALESCE(SUM(octet_length(t.data)), 0)
                     FROM attachment_thumb t WHERE t.account = a.id)
             FROM account a WHERE a.id NOT IN (SELECT account FROM account_removal)
             ORDER BY a.id",
        )?;
        let accounts = stmt
            .query_map([], |r| {
                Ok(AccountStorage {
                    account: AccountId(r.get(0)?),
                    messages: r.get::<_, i64>(1)?.max(0) as u64,
                    bodies: r.get::<_, i64>(2)?.max(0) as u64,
                    pictures: r.get::<_, i64>(3)?.max(0) as u64,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Storage {
            file: page * pages,
            free: page * free,
            backup: self.update_backup_bytes(),
            accounts,
        })
    }

    /// How many days whole messages are kept for reading offline; None
    /// keeps them for good.
    pub fn keep_bodies_days(&self) -> Result<Option<u32>> {
        Ok(match self.setting(KEEP_BODIES)? {
            Some(days) => days.parse::<u32>().ok().filter(|d| *d > 0),
            None => Some(KEEP_BODIES_DAYS),
        })
    }

    /// Sets [`Self::keep_bodies_days`]; None keeps them for good.
    pub fn set_keep_bodies_days(&self, days: Option<u32>) -> Result<()> {
        self.set_setting(KEEP_BODIES, &days.unwrap_or(0).to_string())
    }

    /// Queues the daily clean-up, done by [`Self::maintain`]. First the
    /// mail a server search brought from outside what the sync covers,
    /// found more than [`KEEP_SERVER_FOUND_DAYS`] ago, goes whole (unless
    /// the person starred, labelled, snoozed or is changing it): searching
    /// again finds it on the server. Then the whole messages and pictures
    /// of mail older than [`Self::keep_bodies_days`] at `now` (Unix
    /// seconds) go; their list rows stay, and so does finding them by what
    /// they said; opening one fetches it from the server again.
    pub fn queue_body_clean_up(&self, now: i64) -> Result<()> {
        let before = match self.keep_bodies_days()? {
            Some(days) => now - i64::from(days) * 86_400,
            // Kept for good: only what a server search brought goes.
            None => i64::MIN,
        };
        self.conn.execute(
            "INSERT INTO maintenance (job, cursor) VALUES ('evict', ?1)
             ON CONFLICT (job) DO UPDATE SET cursor = excluded.cursor",
            [before],
        )?;
        Ok(())
    }

    /// Where each folder a search names with `in:` is.
    fn search_folders(&self, query: &Query) -> Result<crate::search::Folders> {
        let mut out = crate::search::Folders::new();
        for f in query.folders() {
            let places = self.folders_named(f)?;
            out.insert(
                crate::search::folder_key(f),
                places.into_iter().map(|(a, m)| (a.0, m)).collect(),
            );
        }
        Ok(out)
    }

    /// The folders an `in:` value names, in every account: a job (`inbox`,
    /// `sent`, `archive`, `drafts`, `snoozed`, `spam`), or a folder by its
    /// name, its path ("Clients/Acme") or its server name, in any case.
    pub fn folders_named(&self, value: &str) -> Result<Vec<(AccountId, String)>> {
        use crate::search::folder_key;
        let key = folder_key(value);
        let mut out: Vec<(AccountId, String)> = Vec::new();
        if key.is_empty() {
            return Ok(out);
        }
        let mut add = |a: AccountId, m: String| {
            if !out.iter().any(|(x, y)| *x == a && *y == m) {
                out.push((a, m));
            }
        };
        let accounts: Vec<AccountId> = self
            .conn
            .prepare("SELECT id FROM account ORDER BY id")?
            .query_map([], |r| Ok(AccountId(r.get(0)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut roles = self
            .conn
            .prepare("SELECT role, mailbox FROM folder_role WHERE account = ?1")?;
        for a in accounts {
            if key == "inbox" {
                add(a, "INBOX".into());
            }
            for row in roles.query_map(params![a.0], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })? {
                let (role, mailbox) = row?;
                if role == key || folder_key(&mailbox) == key {
                    add(a, mailbox);
                }
            }
            if let Some(junk) = self.junk_mailbox(a)? {
                if matches!(key.as_str(), "spam" | "junk") || folder_key(&junk) == key {
                    add(a, junk);
                }
            }
            let mut path: Vec<String> = Vec::new();
            for f in self.account_folders(a)? {
                path.truncate(f.depth as usize);
                path.push(f.name.clone());
                if f.selectable
                    && (folder_key(&path.join("/")) == key
                        || folder_key(&f.name) == key
                        || folder_key(&f.mailbox) == key)
                {
                    add(a, f.mailbox);
                }
            }
        }
        Ok(out)
    }

    /// The messages at these places as search hits, newest first; ones
    /// gone or hidden meanwhile are left out.
    pub fn search_hits_at(&self, at: &[(AccountId, String, u32)]) -> Result<Vec<Hit>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT m.account, m.mailbox, m.uid, m.from_name, m.from_email, m.subject, m.preview,
                    m.received_at, m.flags, m.message_id, m.refs, m.reply_to, m.to_list,
                    EXISTS (SELECT 1 FROM attachment x
                            WHERE x.account = m.account AND x.mailbox = m.mailbox AND x.uid = m.uid)
               FROM message m
              WHERE m.account = ?1 AND m.mailbox = ?2 AND m.uid = ?3 AND m.hidden IN (0, 2)
                {LIVE}"
        ))?;
        let mut hits: Vec<Hit> = Vec::new();
        for (account, mailbox, uid) in at {
            let hit = stmt
                .query_row(params![account.0, mailbox, uid], |r| {
                    Ok(Hit {
                        message: row_to_summary(r)?,
                        snippet: String::new(),
                        files: r.get(13)?,
                    })
                })
                .optional()?;
            if let Some(hit) = hit {
                let m = &hit.message;
                // One message in two folders (Gmail keeps it in the inbox
                // and All Mail) shows once: where it came first, and the
                // inbox comes first.
                let id = &m.reply.message_id;
                if !hits.iter().any(|h| {
                    h.message.account == m.account
                        && ((h.message.mailbox == m.mailbox && h.message.uid == m.uid)
                            || (!id.is_empty() && h.message.reply.message_id == *id))
                }) {
                    hits.push(hit);
                }
            }
        }
        hits.sort_by(|a, b| {
            (b.message.received_at, a.message.account, b.message.uid).cmp(&(
                a.message.received_at,
                b.message.account,
                a.message.uid,
            ))
        });
        Ok(hits)
    }

    /// Notes messages a server search brought to this device, with their
    /// folder's UIDVALIDITY (0 where ids don't change, as with JMAP): the
    /// database's growth rules can tell them from synced mail, and
    /// [`Self::forget_renumbered_found`] from mail of a renumbered folder.
    pub fn note_server_found(
        &self,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        uid_validity: u32,
    ) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO server_found (account, mailbox, uid, uid_validity, found_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (account, mailbox, uid) DO UPDATE SET
                    uid_validity = excluded.uid_validity, found_at = excluded.found_at",
            )?;
            let mut hide = tx.prepare_cached(&format!(
                "UPDATE message SET hidden = {OUTSIDE_SYNC}
                  WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND hidden = 0"
            ))?;
            let now = crate::pending::now();
            for uid in uids {
                stmt.execute(params![account.0, mailbox, uid, uid_validity, now])?;
                hide.execute(params![account.0, mailbox, uid])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Restarts the days kept ([`KEEP_SERVER_FOUND_DAYS`]) of messages a
    /// server search found again, already here as found mail: looked up
    /// just now, they aren't let go of days early. Messages the sync
    /// brought (not in `server_found`) are left as they are. Returns how
    /// many were found mail.
    pub fn refresh_server_found(
        &self,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
    ) -> Result<usize> {
        let tx = self.conn.unchecked_transaction()?;
        let mut refreshed = 0;
        {
            let mut stmt = tx.prepare_cached(
                "UPDATE server_found SET found_at = ?4
                  WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            )?;
            let now = crate::pending::now();
            for uid in uids {
                refreshed += stmt.execute(params![account.0, mailbox, uid, now])?;
            }
        }
        tx.commit()?;
        Ok(refreshed)
    }

    /// The messages of a folder a server search brought, not its sync.
    pub fn server_found_uids(&self, account: AccountId, mailbox: &str) -> Result<HashSet<u32>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT uid FROM server_found WHERE account = ?1 AND mailbox = ?2")?;
        let rows = stmt.query_map(params![account.0, mailbox], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// The newest message the sync of a folder brought (UID, received at),
    /// leaving out what a server search brought: past it is mail the next
    /// sync brings and announces, which a search must not take first.
    pub fn newest_synced(&self, account: AccountId, mailbox: &str) -> Result<Option<(u32, i64)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT MAX(uid), MAX(received_at) FROM message m
                  WHERE account = ?1 AND mailbox = ?2 AND NOT EXISTS
                    (SELECT 1 FROM server_found f
                      WHERE f.account = m.account AND f.mailbox = m.mailbox AND f.uid = m.uid)",
                params![account.0, mailbox],
                |r| Ok(r.get::<_, Option<u32>>(0)?.zip(r.get::<_, Option<i64>>(1)?)),
            )
            .optional()?
            .flatten())
    }

    /// The oldest message the sync of a folder brought, leaving out what
    /// a server search brought: the sync goes newest first, so from it up
    /// the folder is all here.
    pub fn lowest_synced(&self, account: AccountId, mailbox: &str) -> Result<Option<u32>> {
        Ok(self.conn.query_row(
            "SELECT MIN(uid) FROM message m
              WHERE account = ?1 AND mailbox = ?2 AND NOT EXISTS
                (SELECT 1 FROM server_found f
                  WHERE f.account = m.account AND f.mailbox = m.mailbox AND f.uid = m.uid)",
            params![account.0, mailbox],
            |r| r.get(0),
        )?)
    }

    /// Takes the messages a server search brought into a folder into its
    /// synced mail once the sync has reached them (`from` and newer: the
    /// sync goes newest first), or all of them when the whole folder is
    /// synced (`from` = 0). They then show in the folder's list like the
    /// rest, and the growth rules treat them as synced mail.
    pub fn adopt_server_found(
        &self,
        account: AccountId,
        mailbox: &str,
        from: u32,
    ) -> Result<usize> {
        self.adopt_found_where(account, mailbox, "uid >= ?3", from)
    }

    /// As [`Self::adopt_server_found`], for these messages (JMAP: those the
    /// sync of the folder listed).
    pub fn adopt_server_found_uids(
        &self,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
    ) -> Result<usize> {
        let mut n = 0;
        for uid in uids {
            n += self.adopt_found_where(account, mailbox, "uid = ?3", *uid)?;
        }
        Ok(n)
    }

    fn adopt_found_where(
        &self,
        account: AccountId,
        mailbox: &str,
        which: &str,
        value: u32,
    ) -> Result<usize> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            &format!(
                "UPDATE message SET hidden = 0
                  WHERE account = ?1 AND mailbox = ?2 AND hidden = {OUTSIDE_SYNC} AND uid IN
                    (SELECT uid FROM server_found WHERE account = ?1 AND mailbox = ?2 AND {which})"
            ),
            params![account.0, mailbox, value],
        )?;
        let n = tx.execute(
            &format!("DELETE FROM server_found WHERE account = ?1 AND mailbox = ?2 AND {which}"),
            params![account.0, mailbox, value],
        )?;
        tx.commit()?;
        Ok(n)
    }

    /// Forgets the messages a server search kept in a folder whose
    /// UIDVALIDITY changed since: their numbers name other messages now.
    /// Returns how many went.
    pub fn forget_renumbered_found(
        &self,
        account: AccountId,
        mailbox: &str,
        uid_validity: u32,
    ) -> Result<usize> {
        Ok(self.conn.execute(
            "DELETE FROM message WHERE account = ?1 AND mailbox = ?2 AND uid IN
                (SELECT uid FROM server_found
                  WHERE account = ?1 AND mailbox = ?2 AND uid_validity <> ?3)",
            params![account.0, mailbox, uid_validity],
        )?)
    }

    /// The saved searches, in the person's order.
    pub fn saved_searches(&self) -> Result<Vec<SavedSearch>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, uuid, name, query FROM saved_search ORDER BY position, id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(SavedSearch {
                id: r.get(0)?,
                uuid: r.get(1)?,
                name: r.get(2)?,
                query: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Saves a search under a name, last; a search already saved under
    /// that name (in any case) gets the new query instead. Returns its id.
    pub fn save_search(&self, name: &str, query: &str) -> Result<i64> {
        let name = name.trim();
        let query = query.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut uuid = [0u8; 16];
        getrandom::fill(&mut uuid).expect("the system has randomness");
        let uuid: String = uuid.iter().map(|b| format!("{b:02x}")).collect();
        Ok(self.conn.query_row(
            "INSERT INTO saved_search (uuid, name, query, position, updated_at)
             VALUES (?1, ?2, ?3, (SELECT COALESCE(MAX(position), 0) + 1 FROM saved_search), ?4)
             ON CONFLICT (name) DO UPDATE SET query = excluded.query, updated_at = excluded.updated_at
             RETURNING id",
            params![uuid, name, query, crate::pending::now()],
            |r| r.get(0),
        )?)
    }

    /// Renames a saved search. False when another one has that name.
    pub fn rename_saved_search(&self, id: i64, name: &str) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE saved_search SET name = ?2, updated_at = ?3
              WHERE id = ?1 AND NOT EXISTS
                (SELECT 1 FROM saved_search WHERE name = ?2 AND id <> ?1)",
            params![id, name.trim(), crate::pending::now()],
        )?;
        Ok(changed > 0)
    }

    /// Forgets a saved search.
    pub fn delete_saved_search(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM saved_search WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Queues letting go of every whole message and picture kept for an
    /// account, done by [`Self::maintain`]: "Clear cached mail". The mail
    /// a server search brought from outside what the sync covers goes
    /// first, rows and all, unless the person starred, labelled, snoozed
    /// or is changing it. The rest stays on the server and in the lists;
    /// drafts are kept.
    pub fn queue_clear_cached(&self, account: AccountId) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO maintenance (job) VALUES (?1)",
            [format!("clear:{}", account.0)],
        )?;
        // The copy from before the last update holds the same bodies.
        self.drop_update_backup();
        Ok(())
    }

    /// Whether giving room back first needs the database written anew
    /// once ([`Self::compact`]): until then it can't free pages a few at a
    /// time ([`Self::give_back_room`]).
    pub fn needs_compacting(&self) -> Result<bool> {
        let mode: i64 = self
            .conn
            .pragma_query_value(None, "auto_vacuum", |r| r.get(0))?;
        Ok(mode != 2)
    }

    /// Makes the database able to give room back to the system a few
    /// pages at a time ([`Self::give_back_room`], incremental
    /// auto_vacuum). That takes writing it anew once (VACUUM), which holds
    /// the database for as long as copying it takes and needs about twice
    /// its size free on the disk: refused ([`StoreError::NoRoom`]) when the
    /// disk hasn't that much, and a no-op once done. Before, messages get a
    /// column of their own for the number the search index keys on, since
    /// VACUUM may number rows again (see [`Self::give_messages_an_id`]).
    /// Run it in the background, when asked.
    pub fn compact(&mut self) -> Result<()> {
        if !self.needs_compacting()? {
            return Ok(());
        }
        if let Some(path) = self.conn.path().filter(|p| !p.is_empty()) {
            let path = Path::new(path);
            let size = std::fs::metadata(path).map_or(0, |m| m.len())
                + std::fs::metadata(beside(path, "-wal")).map_or(0, |m| m.len());
            // VACUUM writes a copy, then the copy goes through the log.
            let need = size.saturating_mul(2);
            if let Some(free) = path.parent().and_then(free_space) {
                if free < need {
                    return Err(StoreError::NoRoom { need, free });
                }
            }
        }
        self.give_messages_an_id()?;
        // 2: INCREMENTAL. It takes effect with the VACUUM below.
        self.conn.pragma_update(None, "auto_vacuum", 2)?;
        self.conn.execute_batch("VACUUM")?;
        self.checkpoint()?;
        *self.tally.borrow_mut() = None;
        Ok(())
    }

    /// Gives back up to `pages` free pages, when the database frees pages
    /// as it goes (after [`Self::compact`]); cheap otherwise. True while
    /// free pages are left to give back: call it again, a short write each
    /// time, so a sync gets the database in between.
    pub fn give_back_room(&self, pages: u32) -> Result<bool> {
        if self.needs_compacting()? {
            return Ok(false);
        }
        self.conn
            .execute_batch(&format!("PRAGMA incremental_vacuum({pages})"))?;
        let free: i64 = self
            .conn
            .pragma_query_value(None, "freelist_count", |r| r.get(0))?;
        Ok(free > 0)
    }

    /// Writes the log back into the database and cuts it to nothing, so
    /// the room given back shows on the disk.
    pub fn checkpoint(&self) -> Result<()> {
        self.conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }

    /// Makes `message`'s row number a column of its own (`id INTEGER
    /// PRIMARY KEY`), keeping every number: the search index keys on it,
    /// and VACUUM renumbers the rows of a table without one. (account,
    /// mailbox, uid) stays unique, so every lookup and foreign key is as
    /// before. Done once, before the first [`Self::compact`].
    fn give_messages_an_id(&mut self) -> Result<()> {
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

/// A search kept under a name, shown in the sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedSearch {
    pub id: i64,
    /// The same on every device, for the sync space to carry it later.
    pub uuid: String,
    pub name: String,
    /// What was typed, operators included.
    pub query: String,
}

/// The setting with how many days whole messages are kept; "0" for good.
const KEEP_BODIES: &str = "storage.keep_days";

/// How many days whole messages and their pictures are kept for reading
/// offline, unless the person picks otherwise in Settings → Storage.
pub const KEEP_BODIES_DAYS: u32 = 90;

/// Bodies let go of per step of a clean-up.
const LET_GO_ROWS: i64 = 500;

/// How many days mail a server search brought from outside what the sync
/// covers stays on this device after it was found, unless kept by the
/// person (see [`let_go_of_server_found`]). It goes before any body of
/// synced mail: searching again brings it back.
pub const KEEP_SERVER_FOUND_DAYS: u32 = 7;

/// Lets go of up to [`LET_GO_ROWS`] messages a server search brought from
/// outside what the sync covers (`server_found`, still hidden as
/// [`OUTSIDE_SYNC`]), found before `before` (of one account, or all): the
/// whole row goes, with its body, pictures, file previews and search
/// entry. Kept: what the person starred, labelled or snoozed (here, by its
/// keyword, or on another device: what sits in Snoozed), what has a
/// change waiting to reach the server (a move, a star, an action to undo),
/// and drafts. Returns how many went.
fn let_go_of_server_found(
    tx: &rusqlite::Transaction,
    account: Option<i64>,
    before: i64,
) -> Result<usize> {
    Ok(tx.execute(
        &format!(
            "DELETE FROM message WHERE rowid IN (
                 SELECT m.rowid FROM server_found f
                 JOIN message m USING (account, mailbox, uid)
                 WHERE (?1 IS NULL OR f.account = ?1) AND f.found_at < ?2
                   AND m.hidden = {OUTSIDE_SYNC} AND (m.flags & 2) = 0
                   AND m.snooze_until IS NULL AND m.folder NOT IN ('drafts', 'snoozed')
                   AND NOT EXISTS (SELECT 1 FROM message_labels l
                        WHERE l.account = m.account AND l.mailbox = m.mailbox
                          AND l.uid = m.uid AND l.labels <> '')
                   AND NOT EXISTS (SELECT 1 FROM pending_change p
                        WHERE p.account = m.account AND p.mailbox = m.mailbox
                          AND p.uid = m.uid)
                 LIMIT ?3)"
        ),
        params![account, before, LET_GO_ROWS],
    )?)
}

/// Lets go of up to [`LET_GO_ROWS`] cached bodies of messages received
/// before `before` (of one account, or all), their inline pictures and file
/// previews. Their words stay in the search index. The body's row stays,
/// emptied with format -1, so prefetching doesn't fetch it again and
/// whether its sender was verified is kept; opening the message fetches
/// it. Drafts are kept. Returns how many went.
fn let_go_of_bodies(
    tx: &rusqlite::Transaction,
    account: Option<i64>,
    before: i64,
) -> Result<usize> {
    let rows: Vec<(i64, String, u32)> = {
        let mut stmt = tx.prepare_cached(
            "SELECT b.account, b.mailbox, b.uid
             FROM message_body b INDEXED BY message_body_kept
             JOIN message m USING (account, mailbox, uid)
             WHERE b.format >= 0 AND (?1 IS NULL OR b.account = ?1)
               AND m.received_at < ?2 AND m.folder <> 'drafts'
             LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![account, before, LET_GO_ROWS], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (account, mailbox, uid) in &rows {
        let key = params![account, mailbox, uid];
        tx.execute(
            "UPDATE message_body SET text = '', html = NULL, calendar = NULL, format = -1
             WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            key,
        )?;
        tx.execute(
            "DELETE FROM inline_image WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            key,
        )?;
        tx.execute(
            "DELETE FROM attachment_thumb WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            key,
        )?;
        // Its words stay in the search index: local search still finds
        // an old message by what it said, and opening it downloads it.
    }
    Ok(rows.len())
}

/// How much room the mail takes on this device ([`Store::storage`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Storage {
    /// Bytes of the database file.
    pub file: u64,
    /// Of which free, waiting to be reused or given back.
    pub free: u64,
    /// Bytes of the copy kept before the last update, beside the file
    /// ([`Store::drop_update_backup`]); 0 when there is none.
    pub backup: u64,
    pub accounts: Vec<AccountStorage>,
}

/// One account's part of [`Storage`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountStorage {
    pub account: AccountId,
    pub messages: u64,
    /// Bytes of the whole messages kept for reading offline.
    pub bodies: u64,
    /// Bytes of their pictures and file previews.
    pub pictures: u64,
}

/// A search's answer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    /// How many messages match in all; `hits` holds the newest of them.
    pub total: u32,
    pub hits: Vec<Hit>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub message: MessageSummary,
    /// Where the body matched, with each match between `\u{2}` and
    /// `\u{3}`. Empty when the body didn't match.
    pub snippet: String,
    /// Whether it came with files.
    pub files: bool,
}

/// Someone who wrote to the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    pub email: String,
    pub messages: u32,
}

/// Why an email's sender isn't who they say: see
/// [`Store::sender_warning`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SenderWarning {
    pub kind: WarningKind,
    /// The domain in From, as written.
    pub domain: String,
    pub dmarc_failed: bool,
    /// What its Details list: whose signature passed, and the server that
    /// sent it.
    pub signed_by: Option<String>,
    pub sent_by: Option<String>,
}

/// The band's one line, most telling first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WarningKind {
    /// "paypa1.com looks like paypal.com", which sent `count` emails.
    LooksLike { like: String, count: u32 },
    /// "The name says PayPal, but the address is at …".
    Brand { brand: String },
    /// "This email says it's from paypal.com, but paypal.com didn't send
    /// it."
    DmarcFailed,
}

/// Someone suggested while an address is typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub name: String,
    /// The address, lowercase.
    pub email: String,
    /// Written to from here ("Wrote to"), or only wrote ("Wrote to you").
    pub written_to: bool,
    /// In one of the person's address books ("Contact").
    pub from_contacts: bool,
    /// The address book's label for this address ("work", "home"), or
    /// empty.
    pub label: String,
}

/// One address a sender writes from, for their card's Addresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SenderAddress {
    /// Lowercase.
    pub email: String,
    /// The account most of its emails arrived in.
    pub account: AccountId,
    pub emails: u32,
    /// A server vouched for at least one of its emails.
    pub verified: bool,
}

/// A conversation as a list shows it: its newest message in the folder
/// and how many messages it has in all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    pub latest: MessageSummary,
    /// The thread's key: what [`Store::conversation`] takes.
    pub thread: String,
    pub messages: u32,
}

/// Keeps `m` (aliased) only when no newer message of its thread is in the
/// same folder.
const NEWEST_IN_THREAD: &str = "NOT EXISTS (
    SELECT 1 FROM message n
    WHERE n.account = m.account AND n.thread = m.thread AND n.folder = m.folder
      AND n.hidden = 0
      AND (n.received_at > m.received_at
           OR (n.received_at = m.received_at AND n.uid > m.uid)))";

/// Like [`NEWEST_IN_THREAD`], within one server folder.
const NEWEST_IN_MAILBOX: &str = "NOT EXISTS (
    SELECT 1 FROM message n
    WHERE n.account = m.account AND n.thread = m.thread AND n.mailbox = m.mailbox
      AND n.hidden = 0
      AND (n.received_at > m.received_at
           OR (n.received_at = m.received_at AND n.uid > m.uid)))";

/// The thread a message belongs to: the thread of the first message it
/// refers to that is already stored, else the first id it refers to (the
/// start of the thread), else its own id.
/// How far back Waiting looks in Sent.
pub const WAITING_DAYS: i64 = 30;

/// Whether sent text only closes a conversation ("Thanks!", "Ok, great"):
/// a few words, all of them thanks or agreement.
fn closer(preview: &str) -> bool {
    const WORDS: &[&str] = &[
        "thanks",
        "thank",
        "you",
        "thx",
        "ty",
        "many",
        "a",
        "lot",
        "so",
        "much",
        "ok",
        "okay",
        "great",
        "perfect",
        "cheers",
        "got",
        "it",
        "sounds",
        "good",
        "noted",
        "will",
        "do",
        "grazie",
        "mille",
        "ottimo",
        "perfetto",
        "va",
        "bene",
        "benissimo",
        "ricevuto",
        "certo",
        "👍",
        "🙏",
        "best",
        "regards",
    ];
    // Previews are one line and keep the "On …, Luca wrote:" line of a
    // quote: the words before it are the reply's own.
    let mut first = preview.lines().next().unwrap_or("");
    if let Some(at) = ["wrote:", "scritto:"]
        .iter()
        .filter_map(|w| first.find(w))
        .min()
    {
        let head = &first[..at];
        let start = [" On ", " Il ", " Le "]
            .iter()
            .filter_map(|w| head.rfind(w))
            .max()
            .unwrap_or(0);
        first = &first[..start];
    }
    if let Some(at) = first.find("-- ") {
        first = &first[..at];
    }
    let words: Vec<String> = first
        .split(|c: char| c.is_whitespace() || c == ',')
        .map(|w| {
            w.trim_matches(|c: char| c.is_ascii_punctuation())
                .to_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect();
    !words.is_empty() && words.len() <= 5 && words.iter().all(|w| WORDS.contains(&w.as_str()))
}

/// Sent mail that asks nobody anything: a request to leave a list, or a
/// forward passing something on.
fn not_a_question(subject: &str) -> bool {
    let s = subject.trim().to_lowercase();
    forwarded(&s)
        || ["unsubscribe", "disiscri", "cancellami"]
            .iter()
            .any(|w| s.contains(w))
}

/// Whether a subject says a person passed something on.
fn forwarded(subject: &str) -> bool {
    let s = subject.trim_start().to_lowercase();
    ["fwd:", "fw:", "i:", "inoltro:", "tr:", "wg:", "rv:", "enc:"]
        .iter()
        .any(|p| s.starts_with(p))
}

/// How far back a reply without References looks for its conversation.
const SUBJECT_THREAD_DAYS: i64 = 60;

/// A reply's subject without "Re:", when it is a reply and says nothing
/// of what it answers: no References or In-Reply-To.
fn bare_reply(m: &MessageSummary) -> Option<String> {
    if !m.reply.references.trim().is_empty() {
        return None;
    }
    let subject = m.subject.trim();
    let lower = subject.to_lowercase();
    let reply = ["re:", "r:", "rif:", "aw:", "sv:", "antw:"]
        .iter()
        .any(|p| lower.starts_with(p));
    let bare = crate::brief::bare_subject(subject);
    (reply && !bare.is_empty()).then_some(bare)
}

/// Whether [m] and a message from [from] to [to] (addresses, space
/// separated) share someone besides the account itself ([own]).
fn talked(m: &MessageSummary, from: &str, to: &str, own: &[String]) -> bool {
    let people = |from: &str, to: &str| -> HashSet<String> {
        std::iter::once(from)
            .chain(to.split_whitespace())
            .map(str::to_lowercase)
            .filter(|a| !a.is_empty() && !own.contains(a))
            .collect()
    };
    let theirs = people(from, to);
    people(&m.from_email, &m.reply.recipients)
        .iter()
        .any(|a| theirs.contains(a))
}

fn thread_of(
    m: &MessageSummary,
    mut known: impl FnMut(&str) -> rusqlite::Result<Option<String>>,
) -> Result<String> {
    let refs: Vec<&str> = m.reply.references.split_whitespace().collect();
    for id in &refs {
        if let Some(thread) = known(id)? {
            return Ok(thread);
        }
    }
    Ok(match (refs.first(), m.reply.message_id.as_str()) {
        (Some(first), _) => (*first).to_owned(),
        (None, "") => format!("{}/{}/{}", m.account.0, m.mailbox, m.uid),
        (None, id) => id.to_owned(),
    })
}

/// An attachment from `part, name, mime, size, section, encoding` at
/// column `at`.
fn row_to_attachment(r: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<Attachment> {
    Ok(Attachment {
        part: r.get(at)?,
        name: r.get(at + 1)?,
        mime: r.get(at + 2)?,
        size: r.get::<_, i64>(at + 3)? as u64,
        section: r.get(at + 4)?,
        encoding: r.get(at + 5)?,
    })
}

fn row_to_summary(r: &rusqlite::Row<'_>) -> rusqlite::Result<MessageSummary> {
    Ok(MessageSummary {
        account: AccountId(r.get(0)?),
        mailbox: r.get(1)?,
        uid: r.get(2)?,
        from_name: r.get(3)?,
        from_email: r.get(4)?,
        subject: r.get(5)?,
        preview: r.get(6)?,
        received_at: r.get(7)?,
        flags: Flags::from_bits(r.get(8)?),
        reply: ReplyInfo {
            message_id: r.get(9)?,
            references: r.get(10)?,
            reply_to: r.get(11)?,
            recipients: String::new(),
            envelope: None,
        },
        to: r.get(12)?,
        list: ListInfo::default(),
    })
}

/// Folders in tree order, each run of siblings sorted by the rank the
/// person gave them (unranked ones after, in the server's order), every
/// folder still followed by its subfolders.
fn arrange(rows: &[(AccountFolder, Option<i64>)]) -> Vec<AccountFolder> {
    let mut out = Vec::with_capacity(rows.len());
    arrange_into(rows, &mut out);
    out
}

fn arrange_into(rows: &[(AccountFolder, Option<i64>)], out: &mut Vec<AccountFolder>) {
    let Some(top) = rows.iter().map(|(f, _)| f.depth).min() else {
        return;
    };
    // Each sibling with the folders under it, up to the next sibling.
    let mut blocks: Vec<&[(AccountFolder, Option<i64>)]> = Vec::new();
    let mut start = 0;
    for i in 1..=rows.len() {
        if i == rows.len() || rows[i].0.depth <= top {
            blocks.push(&rows[start..i]);
            start = i;
        }
    }
    blocks.sort_by_key(|b| b[0].1.map_or((1, 0), |rank| (0, rank)));
    for block in blocks {
        out.push(block[0].0.clone());
        arrange_into(&block[1..], out);
    }
}

/// A body snippet without the `>` that mark quoted replies: the body is
/// indexed as one run of words, so they show as "you! > > > >".
fn without_quote_marks(snippet: &str) -> String {
    snippet
        .split(' ')
        .filter(|w| w.is_empty() || !w.chars().all(|c| c == '>'))
        .collect::<Vec<_>>()
        .join(" ")
}

impl Store {
    /// An account's away message, as last set on this device.
    pub fn away_message(&self, account: AccountId) -> Result<Option<crate::away::Stored>> {
        Ok(self
            .away_messages()?
            .into_iter()
            .find(|(a, _)| *a == account)
            .map(|(_, s)| s))
    }

    /// Every account's away message, by account.
    pub fn away_messages(&self) -> Result<Vec<(AccountId, crate::away::Stored)>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT account, enabled, start_day, end_day, subject, body, zone, placed, device_dates
             FROM away_message ORDER BY account",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                AccountId(r.get(0)?),
                crate::away::Stored {
                    message: crate::away::AwayMessage {
                        on: r.get(1)?,
                        start: r.get(2)?,
                        end: r.get(3)?,
                        subject: r.get(4)?,
                        body: r.get(5)?,
                    },
                    zone: r.get(6)?,
                    placed: r.get(7)?,
                    device_dates: r.get(8)?,
                },
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_away_message(&self, account: AccountId, s: &crate::away::Stored) -> Result<()> {
        let m = &s.message;
        self.conn.execute(
            "INSERT OR REPLACE INTO away_message
                (account, enabled, start_day, end_day, subject, body, zone, placed, device_dates)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                account.0,
                m.on,
                m.start,
                m.end,
                m.subject,
                m.body,
                s.zone,
                s.placed,
                s.device_dates
            ],
        )?;
        Ok(())
    }
}

/// Writes a message into the outbox, within the caller's transaction.
fn insert_outgoing(tx: &rusqlite::Transaction, out: &Outgoing, queued_at: i64) -> Result<i64> {
    let json = |v: &Vec<String>| serde_json::to_string(v).unwrap_or_default();
    let d = &out.draft;
    tx.execute(
        "INSERT INTO outbox (account, from_name, from_email, to_list, cc_list, bcc_list,
             subject, body, in_reply_to, refs, signature, message_id, mail_from,
             recipients, raw, saved_mailbox, saved_uid, queued_at, send_at, marks, undo,
             plain_text, read_receipt, high_priority, redirect)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
             ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)",
        params![
            out.account.0,
            d.from_name,
            d.from_email,
            json(&d.to),
            json(&d.cc),
            json(&d.bcc),
            d.subject,
            d.body,
            d.in_reply_to,
            json(&d.references),
            d.signature.as_ref().map(|s| s.id),
            out.ready.message_id,
            out.ready.from,
            json(&out.ready.recipients),
            out.ready.raw,
            out.saved.as_ref().map(|s| s.0.as_str()),
            out.saved.as_ref().map(|s| s.1),
            queued_at,
            out.send_at,
            crate::rich::encode(&d.marks).unwrap_or_default(),
            out.undo,
            d.plain_text,
            d.read_receipt,
            d.high_priority,
            out.redirect,
        ],
    )?;
    let id = tx.last_insert_rowid();
    for (i, f) in d.files.iter().enumerate() {
        tx.execute(
            "INSERT INTO outbox_file (outbox, position, name, mime, data)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, i as i64, f.name, f.mime, f.data],
        )?;
    }
    for (i, image) in d.images.iter().enumerate() {
        tx.execute(
            "INSERT INTO outbox_image (outbox, position, cid, name, mime, data)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, i as i64, image.cid, image.name, image.mime, image.data],
        )?;
    }
    Ok(id)
}

#[cfg(test)]
mod tests {

    #[test]
    fn body_media_remain_files_after_full_body_refresh() {
        let image = "Content-Type: image/jpeg; name=IMG_0001.jpg\r\nContent-Disposition: inline; filename=IMG_0001.jpg\r\n\r\nphoto";
        let unnamed = "Content-Type: image/jpeg\r\n\r\nphoto";
        let mixed = |media: &str| {
            format!("Content-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\nBefore\r\n--x\r\n{media}\r\n--x\r\nContent-Type: text/plain\r\n\r\nAfter\r\n--x--\r\n")
        };
        for raw in [
            mixed(image),
            mixed(unnamed),
            "Content-Type: image/png\r\n\r\nphoto".into(),
        ] {
            let mut store = Store::open_in_memory().unwrap();
            let a = store
                .add_account(&imap_account("Work", "me@example.org", "#2F8F83"))
                .unwrap();
            store.upsert_messages(&[msg(a, 1, 100, true)]).unwrap();
            let body = crate::imap::parse_body(raw.as_bytes());
            assert_eq!(body.attachments.len(), 1, "{raw}");
            store.set_full_body(a, "INBOX", 1, &body).unwrap();
            let files = store.attachments(a, "INBOX", 1).unwrap();
            assert_eq!(files, body.attachments);
            assert_eq!(
                crate::imap::attachment_data(raw.as_bytes(), files[0].part).unwrap(),
                b"photo"
            );
            let legacy = crate::imap::LEGACY_PART_ID
                | if raw.starts_with("Content-Type: multipart") {
                    2
                } else {
                    0
                };
            assert_eq!(
                crate::imap::attachment_data(raw.as_bytes(), legacy).unwrap(),
                b"photo"
            );
        }
    }

    #[test]
    fn historical_download_preserves_siblings_and_remembers_gone() {
        let raw = b"Content-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=one.pdf\r\n\r\none\r\n--x\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=two.pdf\r\n\r\ntwo\r\n--x--\r\n";
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "me@example.org", "#2F8F83"))
            .unwrap();
        store.upsert_messages(&[msg(a, 1, 100, true)]).unwrap();
        let mut body = crate::imap::parse_body(raw);
        for f in &mut body.attachments {
            f.part |= crate::imap::LEGACY_PART_ID;
        }
        store.set_full_body(a, "INBOX", 1, &body).unwrap();
        // A cache write would now fail. Downloading does not need one.
        store.conn.execute_batch("CREATE TRIGGER refuse_body BEFORE INSERT ON message_body BEGIN SELECT RAISE(FAIL, 'cache unavailable'); END;").unwrap();
        assert!(store.set_full_body(a, "INBOX", 1, &body).is_err());
        for (file, expected) in body.attachments.iter().zip([b"one", b"two"]) {
            let held = store.attachment(a, "INBOX", 1, file.part).unwrap().unwrap();
            assert_eq!(
                crate::remote::resolve_historical_attachment(&store, a, "INBOX", 1, &held, raw)
                    .unwrap(),
                expected
            );
        }
        assert_eq!(store.attachments(a, "INBOX", 1).unwrap(), body.attachments);
        let mut wrong = body.attachments[0].clone();
        wrong.name = "different.pdf".into();
        assert!(
            crate::remote::resolve_historical_attachment(&store, a, "INBOX", 1, &wrong, raw)
                .is_err()
        );
        assert!(store
            .attachment_unavailable(a, "INBOX", 1, wrong.part)
            .unwrap());
        let mut wrong_mime = body.attachments[1].clone();
        wrong_mime.mime = "message/rfc822".into();
        assert!(crate::remote::resolve_historical_attachment(
            &store,
            a,
            "INBOX",
            1,
            &wrong_mime,
            raw
        )
        .is_err());
        // Missing parts also leave a persistent tombstone.
        assert!(crate::remote::resolve_historical_attachment(
            &store,
            a,
            "INBOX",
            1,
            &body.attachments[1],
            b"Subject: no files\r\n\r\ntext"
        )
        .is_err());
        assert!(store
            .attachment_unavailable(a, "INBOX", 1, body.attachments[1].part)
            .unwrap());
        store
            .conn
            .execute_batch("DROP TRIGGER refuse_body")
            .unwrap();
        store
            .set_full_body(a, "INBOX", 1, &crate::imap::parse_body(raw))
            .unwrap();
        assert!(!store
            .attachment_unavailable(a, "INBOX", 1, body.attachments[1].part)
            .unwrap());
    }

    #[test]
    fn blank_forward_subject_keeps_outline_section() {
        let raw = b"Content-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: message/rfc822\r\n\r\nSubject:   \r\n\r\nForwarded\r\n--x--\r\n";
        let body = crate::imap::parse_body(raw);
        assert_eq!(body.attachments[0].name, "message.eml");
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "me@example.org", "#2F8F83"))
            .unwrap();
        store.upsert_messages(&[msg(a, 1, 100, true)]).unwrap();
        let mut outline = body.clone();
        outline.attachments[0].section = Some("1".into());
        store.set_full_body(a, "INBOX", 1, &outline).unwrap();
        // Seed the address normally supplied by BODYSTRUCTURE.
        store
            .conn
            .execute("UPDATE attachment SET section = '1'", [])
            .unwrap();
        store.set_full_body(a, "INBOX", 1, &body).unwrap();
        assert_eq!(
            store.attachments(a, "INBOX", 1).unwrap()[0]
                .section
                .as_deref(),
            Some("1")
        );
    }
    #[test]
    fn attachment_id_migration_preserves_cached_and_uncached_forwards() {
        let raw = include_bytes!("../tests/fixtures/forward-before-pdf.eml");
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
    fn snippets_drop_quote_marks() {
        assert_eq!(
            without_quote_marks("Thank \u{2}you\u{3}! > > >> See you"),
            "Thank \u{2}you\u{3}! See you"
        );
    }
    use super::*;
    use std::collections::HashSet;
    use std::sync::Mutex;

    #[test]
    fn sender_pictures_are_kept_per_domain() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
            .unwrap();
        store.upsert_messages(&[msg(a, 1, 100, false)]).unwrap();
        assert!(!store.domain_verified("bank.example").unwrap());
        let raw =
            b"Authentication-Results: mx.example.org; dmarc=pass header.from=bank.example\r\n\
From: <help@bank.example>\r\nSubject: x\r\n\r\nHi\r\n";
        store
            .set_full_body(a, "INBOX", 1, &crate::imap::parse_body(raw))
            .unwrap();
        let from = store
            .conn
            .query_row("SELECT from_email FROM message WHERE uid = 1", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap();
        let domain = from.rsplit_once('@').unwrap().1.to_ascii_lowercase();
        assert!(store.domain_verified(&domain).unwrap());
        assert!(!store.domain_verified("other.example").unwrap());

        assert_eq!(store.sender_picture("bank.example").unwrap(), None);
        let logo = crate::pictures::Picture {
            kind: crate::pictures::Kind::Logo,
            png: vec![1, 2, 3],
        };
        store
            .set_sender_picture("bank.example", &logo, 500)
            .unwrap();
        store
            .set_sender_picture("shop.example", &crate::pictures::Picture::none(), 600)
            .unwrap();
        assert_eq!(
            store.sender_picture("bank.example").unwrap(),
            Some((logo, 500))
        );
        assert_eq!(
            store
                .sender_picture("shop.example")
                .unwrap()
                .unwrap()
                .0
                .kind,
            crate::pictures::Kind::None
        );
        store.clear_sender_pictures().unwrap();
        assert_eq!(store.sender_picture("bank.example").unwrap(), None);
    }

    #[test]
    fn a_body_keeps_whether_its_sender_is_verified() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
            .unwrap();
        store
            .upsert_messages(&[msg(a, 1, 100, false), msg(a, 2, 200, false)])
            .unwrap();
        let raw =
            b"Authentication-Results: mx.example.org; dmarc=pass header.from=bank.example\r\n\
From: <help@bank.example>\r\nSubject: x\r\n\r\nHi\r\n";
        store
            .set_full_body(a, "INBOX", 1, &crate::imap::parse_body(raw))
            .unwrap();
        assert!(store.sender_verified(a, "INBOX", 1).unwrap());
        // Without the server's word, or for a message not here, no mark.
        store
            .set_full_body(
                a,
                "INBOX",
                2,
                &crate::imap::parse_body(b"From: <x@bank.example>\r\n\r\nHi"),
            )
            .unwrap();
        assert!(!store.sender_verified(a, "INBOX", 2).unwrap());
        assert!(!store.sender_verified(a, "INBOX", 3).unwrap());
    }

    #[test]
    fn the_domains_known_follow_hiding_and_verification() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
            .unwrap();
        let from = |uid: u32, email: &str| MessageSummary {
            from_name: "Luca".into(),
            from_email: email.into(),
            ..msg(a, uid, uid as i64 * 100, false)
        };
        store
            .upsert_messages(&[
                from(1, "anna@ferramentabianchi.it"),
                from(2, "luca@ferramentabianchi.it"),
                from(3, "luca@ferramentabianci.it"),
                from(4, "sara@ferramentabianchi.it"),
            ])
            .unwrap();
        let body = |raw: &str| crate::imap::parse_body(raw.as_bytes());
        let pass = "Authentication-Results: mx.example.org; dmarc=pass header.from=ferramentabianchi.it\r\n\
From: <anna@ferramentabianchi.it>\r\n\r\nHi";
        store.set_full_body(a, "INBOX", 1, &body(pass)).unwrap();
        store
            .set_full_body(a, "INBOX", 3, &body("From: <x@y.example>\r\n\r\nHi"))
            .unwrap();
        let kind = |store: &Store| store.sender_warning(a, "INBOX", 3).unwrap().map(|w| w.kind);
        let looks_like = |count| {
            Some(WarningKind::LooksLike {
                like: "ferramentabianchi.it".into(),
                count,
            })
        };
        assert_eq!(kind(&store), looks_like(3));
        // Mail hidden inside its Undo window still came from there.
        store.set_hidden(a, "INBOX", 2, true).unwrap();
        assert_eq!(kind(&store), looks_like(3));
        // The only verified body kept again without the server's word:
        // the domain is no longer one the person gets verified mail from.
        store
            .set_full_body(
                a,
                "INBOX",
                1,
                &body("From: <anna@ferramentabianchi.it>\r\n\r\nHi"),
            )
            .unwrap();
        assert_eq!(kind(&store), None);
    }

    #[test]
    fn senders_who_arent_who_they_say_get_a_warning() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
            .unwrap();
        let from = |uid: u32, name: &str, email: &str| MessageSummary {
            from_name: name.into(),
            from_email: email.into(),
            ..msg(a, uid, uid as i64 * 100, false)
        };
        store
            .upsert_messages(&[
                from(1, "Studio", "anna@ferramentabianchi.it"),
                from(2, "Studio", "luca@ferramentabianchi.it"),
                from(3, "Studio", "luca@ferramentabianchi.it"),
                from(4, "PayPal", "service@paypa1.com"),
                from(5, "PayPal", "help@fastpay-secure.example"),
                from(6, "Luca", "luca@ferramentabianci.it"),
                from(7, "Bank", "help@bank.example"),
                from(8, "PayPal", "a.friend@gmail.com"),
                from(9, "Me", "a@example.org"),
            ])
            .unwrap();
        let body = |raw: &str| crate::imap::parse_body(raw.as_bytes());
        let pass = "Authentication-Results: mx.example.org; dmarc=pass header.from=ferramentabianchi.it\r\n\
From: <luca@ferramentabianchi.it>\r\n\r\nHi";
        store.set_full_body(a, "INBOX", 1, &body(pass)).unwrap();
        // Nothing to say about the real one.
        assert_eq!(store.sender_warning(a, "INBOX", 1).unwrap(), None);
        // Nor before the body is here.
        assert_eq!(store.sender_warning(a, "INBOX", 4).unwrap(), None);
        let plain = "From: <x@y.example>\r\n\r\nHi";
        for uid in [4, 5, 6, 8] {
            store.set_full_body(a, "INBOX", uid, &body(plain)).unwrap();
        }
        let kind = |uid| {
            store
                .sender_warning(a, "INBOX", uid)
                .unwrap()
                .map(|w| w.kind)
        };
        assert_eq!(
            kind(4),
            Some(WarningKind::LooksLike {
                like: "paypal.com".into(),
                count: 0
            })
        );
        assert_eq!(
            kind(5),
            Some(WarningKind::Brand {
                brand: "PayPal".into()
            })
        );
        assert_eq!(
            kind(6),
            Some(WarningKind::LooksLike {
                like: "ferramentabianchi.it".into(),
                count: 3
            })
        );
        assert_eq!(
            kind(8),
            Some(WarningKind::Brand {
                brand: "PayPal".into()
            })
        );
        // Someone written to borrows nothing, even at a shared domain; the
        // others at a shared domain still do.
        store
            .conn
            .execute(
                "UPDATE message SET folder = 'sent', recipients = 'luca@ferramentabianci.it'
                 WHERE uid = 9",
                [],
            )
            .unwrap();
        assert_eq!(kind(6), None);
        // A failed DMARC check, from the account's own server.
        let fail =
            "Authentication-Results: mx.example.org; dmarc=fail header.from=bank.example\r\n\
Received: from mail.elsewhere.example (mail.elsewhere.example [203.0.113.9]) by mx.example.org\r\n\
From: <help@bank.example>\r\n\r\nHi";
        store.set_full_body(a, "INBOX", 7, &body(fail)).unwrap();
        let w = store.sender_warning(a, "INBOX", 7).unwrap().unwrap();
        assert_eq!(w.kind, WarningKind::DmarcFailed);
        assert_eq!(w.domain, "bank.example");
        assert_eq!(w.sent_by.as_deref(), Some("mail.elsewhere.example"));
        assert_eq!(w.signed_by, None);
        // A message cached before sender_check existed, or with a generic
        // "Servizio Clienti" sender and an Aruba banner in the body, is
        // still checked.
        store
            .upsert_messages(&[MessageSummary {
                subject: "⚠️ Ultimo avviso! Il tuo dominio sta per essere sospeso".into(),
                from_name: "Servizio Clienti".into(),
                from_email: "info@rinnovo-domini.example".into(),
                ..msg(a, 10, 1000, false)
            }])
            .unwrap();
        let phishing = "From: Servizio Clienti <info@rinnovo-domini.example>\r\n\r\naruba.it\nIl tuo dominio è stato sospeso";
        store
            .set_full_body(a, "INBOX", 10, &body(phishing))
            .unwrap();
        store
            .conn
            .execute("DELETE FROM sender_check WHERE uid = 10", [])
            .unwrap();
        assert_eq!(
            store
                .sender_warning(a, "INBOX", 10)
                .unwrap()
                .map(|w| w.kind),
            Some(WarningKind::Brand {
                brand: "Aruba".into()
            })
        );
    }

    #[test]
    fn previews_stored_before_are_cleaned_once() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
            .unwrap();
        let pad = "\u{034F} \u{200C} ".repeat(20);
        let mut padded = msg(a, 1, 100, false);
        padded.preview = format!("Guarda le scelte degli altri {pad}...");
        let mut css = msg(a, 2, 200, false);
        css.preview = "blockquote:before { content: none !important; } q:befor...".into();
        store
            .upsert_messages(&[padded, css, msg(a, 3, 300, false)])
            .unwrap();
        store
            .conn
            .pragma_update(None, "user_version", (CLEAN_PREVIEWS - 1) as i64)
            .unwrap();
        store.migrate().unwrap();
        // Cleaned in the background, not inside the migration.
        store.maintain_all().unwrap();
        let preview = |uid: u32| -> String {
            store
                .conn
                .query_row("SELECT preview FROM message WHERE uid = ?1", [uid], |r| {
                    r.get(0)
                })
                .unwrap()
        };
        assert_eq!(preview(1), "Guarda le scelte degli altri");
        assert_eq!(preview(2), "");
        assert_eq!(preview(3), "Here is the updated version");
        assert_eq!(store.schema_version().unwrap(), MIGRATIONS.len());
    }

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
    fn a_sender_writes_from_the_addresses_with_their_name() {
        let mut store = Store::open_in_memory().unwrap();
        let work = store
            .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
            .unwrap();
        let home = store
            .add_account(&imap_account("Personal", "matteo@posta.it", "#E0782F"))
            .unwrap();
        let from = |account, uid, name: &str, email: &str| MessageSummary {
            from_name: name.into(),
            from_email: email.into(),
            ..msg(account, uid, 100 + uid as i64, true)
        };
        store
            .upsert_messages(&[
                from(work, 1, "Luca Bianchi", "luca@ferramenta.it"),
                from(work, 2, "Luca Bianchi", "Luca@Ferramenta.it"),
                from(home, 3, "Luca Bianchi", "luca@ferramenta.it"),
                from(home, 4, "luca bianchi", "luca.bianchi@posta.it"),
                // One word is too common to tell people apart.
                from(home, 5, "Luca", "luca@other.example"),
            ])
            .unwrap();
        let found = store.sender_addresses("LUCA@ferramenta.it").unwrap();
        assert_eq!(
            found,
            [
                SenderAddress {
                    email: "luca@ferramenta.it".into(),
                    account: work,
                    emails: 3,
                    verified: false,
                },
                SenderAddress {
                    email: "luca.bianchi@posta.it".into(),
                    account: home,
                    emails: 1,
                    verified: false,
                },
            ]
        );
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
    fn senders_moved_often_suggest_a_rule() {
        use crate::rules::{self, Action, Field, Op, Rule};
        let store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
            .unwrap();
        let day = 86_400;
        let now = 100 * day;
        let rail = [(
            "Info@Ferrovia.example".to_string(),
            "Ferrovia Rapida".to_string(),
        )];
        let luca = [("luca@studio.it".to_string(), "Luca".to_string())];
        // Four moves are not enough; old ones don't count.
        store.log_moves(a, &rail, "Travel", now - 40 * day).unwrap();
        for i in 0..4 {
            store.log_moves(a, &rail, "Travel", now - i * day).unwrap();
            store.log_moves(a, &luca, "Clients", now - i * day).unwrap();
        }
        assert_eq!(rules::suggestion(&store, now).unwrap(), None);
        store.log_moves(a, &rail, "Travel", now).unwrap();
        let s = rules::suggestion(&store, now).unwrap().unwrap();
        assert_eq!(
            (
                s.sender.as_str(),
                s.name.as_str(),
                s.target.as_str(),
                s.moves
            ),
            ("info@ferrovia.example", "Ferrovia Rapida", "Travel", 5)
        );

        // Not now, and the next one shows.
        store.log_moves(a, &luca, "Clients", now).unwrap();
        rules::dismiss_suggestion(&store, &s).unwrap();
        let next = rules::suggestion(&store, now).unwrap().unwrap();
        assert_eq!(next.sender, "luca@studio.it");

        // A rule on the sender covers it.
        store
            .save_rule(&Rule {
                id: 0,
                account: None,
                field: Field::Sender,
                op: Op::Contains,
                value: "@studio.it".into(),
                action: Action::MoveTo("Clients".into()),
                enabled: true,
                last_run: None,
                matched: 0,
            })
            .unwrap();
        assert_eq!(rules::suggestion(&store, now).unwrap(), None);

        // Moves older than 60 days are let go.
        store.log_moves(a, &[], "Travel", now + 61 * day).unwrap();
        assert!(store.frequent_moves(0, 1).unwrap().is_empty());
    }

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
    fn aliases_and_what_sent_mail_suggests() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
            .unwrap();
        store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
        let sent = |uid, from: &str| MessageSummary {
            mailbox: "Sent".into(),
            from_email: from.into(),
            ..msg(a, uid, 100, true)
        };
        store
            .upsert_messages(&[
                sent(1, "Matteo@studio.it"),
                sent(2, "info@studio.it"),
                sent(3, "fatture@studio.it"),
                sent(4, "Fatture@studio.it"),
            ])
            .unwrap();
        assert_eq!(
            store.alias_suggestions(a).unwrap(),
            ["fatture@studio.it", "info@studio.it"]
        );
        store.add_alias(a, " Fatture@studio.it").unwrap();
        store.add_alias(a, "matteo@studio.it").unwrap();
        assert_eq!(store.aliases(a).unwrap(), ["fatture@studio.it"]);
        assert_eq!(store.alias_suggestions(a).unwrap(), ["info@studio.it"]);
        assert_eq!(
            store.own_addresses(a).unwrap(),
            ["matteo@studio.it", "fatture@studio.it"]
        );

        let g = store
            .save_address_group(&AddressGroup {
                name: "Work".into(),
                color: "#2F8F83".into(),
                separate_inbox: true,
                notify: true,
                addresses: vec![
                    GroupAddress {
                        account: a,
                        email: "matteo@studio.it".into(),
                    },
                    GroupAddress {
                        account: a,
                        email: "fatture@studio.it".into(),
                    },
                ],
                ..Default::default()
            })
            .unwrap();
        store.remove_alias(a, "fatture@studio.it").unwrap();
        assert!(store.aliases(a).unwrap().is_empty());
        assert_eq!(store.address_groups().unwrap()[0].addresses.len(), 1);
        assert_eq!(store.group_of("MATTEO@studio.it").unwrap(), Some(g));
    }

    #[test]
    fn an_address_is_in_one_group_at_most() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
            .unwrap();
        let b = store
            .add_account(&imap_account("Lumen", "matteo@lumen.design", "#C2417A"))
            .unwrap();
        let addr = |account, e: &str| GroupAddress {
            account,
            email: e.into(),
        };
        let work = AddressGroup {
            name: "Work".into(),
            color: "#2F8F83".into(),
            send_from: "matteo@lumen.design".into(),
            addresses: vec![addr(a, "matteo@studio.it"), addr(b, "matteo@lumen.design")],
            ..Default::default()
        };
        let w = store.save_address_group(&work).unwrap();
        let p = store
            .save_address_group(&AddressGroup {
                name: "Projects".into(),
                color: "#C2417A".into(),
                addresses: vec![addr(b, "matteo@lumen.design")],
                ..Default::default()
            })
            .unwrap();
        let groups = store.address_groups().unwrap();
        assert_eq!(groups.iter().map(|g| g.id).collect::<Vec<_>>(), [w, p]);
        assert_eq!(groups[0].addresses, [addr(a, "matteo@studio.it")]);
        assert_eq!(groups[0].send_from, "matteo@lumen.design");
        assert_eq!(groups[0].sender().unwrap().email, "matteo@studio.it");
        store
            .save_address_group(&AddressGroup {
                id: w,
                name: "Studio".into(),
                ..work.clone()
            })
            .unwrap();
        let groups = store.address_groups().unwrap();
        assert_eq!(groups[0].name, "Studio");
        assert!(groups[1].addresses.is_empty());
        store.delete_address_group(w).unwrap();
        assert_eq!(store.address_groups().unwrap().len(), 1);
        assert_eq!(store.group_of("matteo@studio.it").unwrap(), None);
    }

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
        assert!(
            MIGRATIONS[CORRESPONDENTS - 1].contains("CREATE TABLE IF NOT EXISTS correspondent (")
        );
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
    fn a_group_lists_the_mail_written_to_its_addresses() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
            .unwrap();
        let b = store
            .add_account(&imap_account("Home", "teo@posta.it", "#E0782F"))
            .unwrap();
        store.add_alias(a, "fatture@studio.it").unwrap();
        store.add_alias(a, "info@studio.it").unwrap();
        let to = |account, uid, recipients: &str| {
            let mut m = msg(account, uid, 100 + uid as i64, false);
            m.reply.recipients = recipients.into();
            m
        };
        store
            .upsert_messages(&[
                to(a, 1, "matteo@studio.it"),
                to(a, 2, "fatture@studio.it luca@studio.it"),
                to(a, 3, "info@studio.it"),
                to(a, 4, ""),
                to(b, 5, "teo@posta.it"),
            ])
            .unwrap();
        let addr = |account, e: &str| GroupAddress {
            account,
            email: e.into(),
        };
        let g = store
            .save_address_group(&AddressGroup {
                name: "Work".into(),
                color: "#2F8F83".into(),
                addresses: vec![addr(a, "Matteo@studio.it"), addr(a, "fatture@studio.it")],
                notify: true,
                ..Default::default()
            })
            .unwrap();
        let uids = |within: Within| {
            let mut v: Vec<u32> = store
                .conversations_page(Folder::Inbox, within, Section::All, 0, 10)
                .unwrap()
                .into_iter()
                .map(|c| c.latest.uid)
                .collect();
            v.sort();
            v
        };
        // The account's own address has what went to none of its aliases.
        assert_eq!(uids(Within::Group(g)), [1, 2, 4]);
        assert_eq!(
            uids(Within::Address {
                group: g,
                email: "fatture@studio.it".into()
            }),
            [2]
        );
        assert_eq!(
            uids(Within::Address {
                group: g,
                email: "matteo@studio.it".into()
            }),
            [1, 4]
        );
        assert_eq!(
            uids(Within::Address {
                group: g,
                email: "o'brien@studio.it".into()
            }),
            Vec::<u32>::new()
        );
        assert_eq!(
            store
                .unread_count(Folder::Inbox, Within::Group(g), Section::All)
                .unwrap(),
            3
        );
        assert_eq!(
            store
                .conversation_count(Folder::Inbox, Within::Group(g), Section::All)
                .unwrap(),
            3
        );
        // Search narrows to the group the same way.
        let found = |q: &str| {
            let mut v: Vec<u32> = store
                .search(&Query::parse(q), 10)
                .unwrap()
                .hits
                .into_iter()
                .map(|h| h.message.uid)
                .collect();
            v.sort();
            v
        };
        assert_eq!(found(&format!("group:{g}")), [1, 2, 4]);
        assert_eq!(
            store.indexed(&Query::parse(&format!("group:{g}"))).unwrap(),
            3
        );

        // A group with notices off keeps its mail quiet.
        assert!(store.notifies(a, "fatture@studio.it").unwrap());
        let mut work = store.address_groups().unwrap().remove(0);
        work.notify = false;
        store.save_address_group(&work).unwrap();
        assert!(!store.notifies(a, "fatture@studio.it").unwrap());
        assert!(!store.notifies(a, "").unwrap());
        assert!(store.notifies(a, "info@studio.it").unwrap());
        assert!(store.notifies(b, "teo@posta.it").unwrap());
    }

    /// Rows as the space carries them.
    fn space_rows_of(s: &Store) -> crate::space_merge::Tables {
        s.space_rows(&[], false).unwrap().0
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
        b.observe(&a.doc);
        let mut merged = b.doc.clone();
        let won = space_merge::merge(&mut merged, &a.doc);
        to.space_apply(&mut b, &merged, &won, None, &digest)
            .unwrap();
        b.doc = merged;
        b.started = true;
        to.set_space_local(&b).unwrap();
    }

    #[test]
    fn the_space_tables_go_from_one_store_to_another() {
        let mut mac = Store::open_in_memory().unwrap();
        let w = mac
            .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
            .unwrap();
        mac.add_alias(w, "fatture@studio.it").unwrap();
        mac.set_setting("notify.mode", "all").unwrap();
        mac.set_setting("hint.swipe_played", "1").unwrap();
        mac.save_address_group(&AddressGroup {
            name: "Work".into(),
            color: "#2F8F83".into(),
            notify: true,
            addresses: vec![GroupAddress {
                account: w,
                email: "fatture@studio.it".into(),
            }],
            ..Default::default()
        })
        .unwrap();
        let json = format!("{:?}", serde_json::to_string(&space_rows_of(&mac)));
        assert!(!json.contains("swipe_played"));

        // The phone already has another account, so ids differ.
        let mut phone = Store::open_in_memory().unwrap();
        let p = phone
            .add_account(&imap_account("Home", "teo@posta.it", "#E0782F"))
            .unwrap();
        carry(&mut mac, &mut phone);
        let here = phone
            .accounts()
            .unwrap()
            .into_iter()
            .find(|a| a.email == "matteo@studio.it")
            .unwrap()
            .id;
        assert_ne!(here, w);
        assert_eq!(phone.accounts().unwrap().len(), 2);
        assert_eq!(phone.account(p).unwrap().unwrap().email, "teo@posta.it");
        assert_eq!(phone.aliases(here).unwrap(), ["fatture@studio.it"]);
        let groups = phone.address_groups().unwrap();
        assert_eq!(groups[0].addresses[0].account, here);
        assert_eq!(
            phone.setting("notify.mode").unwrap().as_deref(),
            Some("all")
        );
        // Taken in twice, nothing doubles.
        carry(&mut mac, &mut phone);
        assert_eq!(phone.accounts().unwrap().len(), 2);
        assert_eq!(phone.address_groups().unwrap().len(), 1);
        // The phone's own account stays: absence removes nothing.
        assert!(phone.account(p).unwrap().is_some());
    }

    /// An account of a kind a newer build added (POP3, design/proposals/
    /// pop3-accounts.md § 5 "Older builds and the sync space") neither
    /// breaks the list nor goes in here: it stays in the space, its rows
    /// wait, and it is taken once this build can read it.
    #[test]
    fn an_account_of_an_unknown_kind_is_left_in_the_space() {
        use crate::space_merge::{self, Local};
        let mut mac = Store::open_in_memory().unwrap();
        let w = mac
            .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
            .unwrap();
        let h = mac
            .add_account(&imap_account("Home", "teo@posta.it", "#E0782F"))
            .unwrap();
        mac.add_alias(h, "casa@posta.it").unwrap();
        // A rule for its mail only, and a group whose signature is its own.
        mac.save_rule(&Rule {
            id: 0,
            account: Some(h),
            field: RuleField::Sender,
            op: RuleOp::Contains,
            value: "@club.it".into(),
            action: RuleAction::MoveTo("Club".into()),
            enabled: true,
            last_run: None,
            matched: 0,
        })
        .unwrap();
        let sig = mac
            .save_signature(&Signature {
                account: h,
                label: "Home".into(),
                ..Default::default()
            })
            .unwrap();
        mac.save_address_group(&AddressGroup {
            name: "Family".into(),
            color: "#E0782F".into(),
            signature: Some(sig),
            ..Default::default()
        })
        .unwrap();
        mac.conn
            .execute("UPDATE account SET kind = 'pop3' WHERE id = ?1", [h.0])
            .unwrap();
        // The list leaves it out instead of failing.
        let listed: Vec<AccountId> = mac.accounts().unwrap().iter().map(|a| a.id).collect();
        assert_eq!(listed, [w]);
        assert!(mac.account(h).unwrap().is_none());

        let mut phone = Store::open_in_memory().unwrap();
        carry(&mut mac, &mut phone);
        let emails: Vec<String> = phone
            .accounts()
            .unwrap()
            .into_iter()
            .map(|a| a.email)
            .collect();
        assert_eq!(emails, ["matteo@studio.it"]);
        let n: u32 = phone
            .conn
            .query_row("SELECT COUNT(*) FROM account", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
        let gid = space_merge::account_id("teo@posta.it");
        let local = phone.space_local().unwrap();
        let row = &local.doc["account"][&gid];
        assert!(!row.del);
        assert_eq!(row.v["kind"], "pop3");
        assert!(!local.here.contains(&Local::key("account", &gid)));
        // What points at it waits too: a rule left for every account, or a
        // group without its signature, would be written back everywhere.
        assert!(phone.rules().unwrap().is_empty());
        assert!(phone.signatures().unwrap().is_empty());
        assert!(phone.address_groups().unwrap().is_empty());

        // A later look here neither removes it nor writes it again.
        let mut local = phone.space_local().unwrap();
        let digest = |g: &str, v: &str| format!("{g}:{v}");
        let changed = phone
            .space_scan(
                &mut local,
                &[],
                &digest,
                "to",
                space_merge::now_ms(),
                None,
                None,
            )
            .unwrap();
        assert!(!changed);
        assert!(!local.doc["account"][&gid].del);

        // Once it can be read, it goes in with what waited for it. (As a
        // newer build would write it: this one, on the mac, keeps its own
        // account from being written over one it can't read.)
        mac.conn
            .execute("UPDATE account SET kind = 'imap' WHERE id = ?1", [h.0])
            .unwrap();
        let mut theirs = mac.space_local().unwrap();
        let s = theirs.tick("from", space_merge::now_ms());
        let row = theirs
            .doc
            .get_mut("account")
            .unwrap()
            .get_mut(&gid)
            .unwrap();
        row.v.insert("kind".into(), "imap".into());
        row.s = s;
        mac.set_space_local(&theirs).unwrap();
        carry(&mut mac, &mut phone);
        let home = phone
            .accounts()
            .unwrap()
            .into_iter()
            .find(|a| a.email == "teo@posta.it")
            .unwrap()
            .id;
        assert_eq!(phone.aliases(home).unwrap(), ["casa@posta.it"]);
        let rules = phone.rules().unwrap();
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].account, Some(home));
        let groups = phone.address_groups().unwrap();
        let sigs = phone.signatures().unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(sigs.len(), 1);
        assert_eq!(groups[0].signature, Some(sigs[0].id));
    }

    /// An account here whose address another device's newer build turned
    /// into a kind this one can't read (POP3): the account here is not
    /// written over it, nor its password, nor removed from the space when
    /// it goes; a removal waiting here is called off, as for any account
    /// written again.
    #[test]
    fn an_account_turned_into_an_unknown_kind_is_not_written_back() {
        use crate::space_merge::{self, Local};
        let digest = |g: &str, v: &str| format!("{g}:{v}");
        let scan = |store: &mut Store, secrets: &[(String, String)]| {
            let mut local = store.space_local().unwrap();
            let changed = store
                .space_scan(
                    &mut local,
                    secrets,
                    &digest,
                    "to",
                    space_merge::now_ms(),
                    None,
                    None,
                )
                .unwrap();
            store.set_space_local(&local).unwrap();
            changed
        };
        let mut mac = Store::open_in_memory().unwrap();
        let h = mac
            .add_account(&imap_account("Home", "teo@posta.it", "#E0782F"))
            .unwrap();
        let mut phone = Store::open_in_memory().unwrap();
        carry(&mut mac, &mut phone);
        let mine = phone.accounts().unwrap()[0].id;
        let gid = space_merge::account_id("teo@posta.it");
        assert!(phone
            .space_local()
            .unwrap()
            .here
            .contains(&Local::key("account", &gid)));
        // The space removed it; the removal waits here.
        let mut local = phone.space_local().unwrap();
        local.removing.insert(gid.clone());
        phone.set_space_local(&local).unwrap();

        mac.conn
            .execute("UPDATE account SET kind = 'pop3' WHERE id = ?1", [h.0])
            .unwrap();
        carry(&mut mac, &mut phone);
        let local = phone.space_local().unwrap();
        assert!(local.removing.is_empty());
        assert_eq!(local.doc["account"][&gid].v["kind"], "pop3");
        // The account here stays as it is, and is not written over it.
        assert_eq!(phone.accounts().unwrap()[0].id, mine);
        let secrets = [("teo@posta.it".to_owned(), "imap-pw".to_owned())];
        assert!(!scan(&mut phone, &secrets));
        let local = phone.space_local().unwrap();
        assert_eq!(local.doc["account"][&gid].v["kind"], "pop3");
        assert!(!local
            .doc
            .get(space_merge::SECRETS)
            .is_some_and(|t| t.contains_key(&gid)));
        // Removed here: the space keeps it.
        phone.remove_account(mine).unwrap();
        assert!(!scan(&mut phone, &[]));
        assert!(!phone.space_local().unwrap().doc["account"][&gid].del);
    }

    /// Away since before the horizon, a device takes the space's word for
    /// rows it doesn't have here either: an account of a kind it can't read
    /// (and its rows) removed meanwhile, their tombstones dropped since, go
    /// instead of coming back.
    #[test]
    fn an_unknown_kind_removed_while_away_does_not_come_back() {
        use crate::space_merge;
        let mut mac = Store::open_in_memory().unwrap();
        mac.add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
            .unwrap();
        let h = mac
            .add_account(&imap_account("Home", "teo@posta.it", "#E0782F"))
            .unwrap();
        mac.add_alias(h, "casa@posta.it").unwrap();
        mac.conn
            .execute("UPDATE account SET kind = 'pop3' WHERE id = ?1", [h.0])
            .unwrap();
        let mut phone = Store::open_in_memory().unwrap();
        carry(&mut mac, &mut phone);
        let gid = space_merge::account_id("teo@posta.it");
        let mut local = phone.space_local().unwrap();
        let stamp = local.doc["account"][&gid].s.t;
        local.last_merge = stamp;
        // The space as it is now: the account and its alias gone, with
        // no tombstones left.
        let mut remote = local.doc.clone();
        remote.get_mut("account").unwrap().remove(&gid);
        let aliases: Vec<String> = local.doc["account_alias"].keys().cloned().collect();
        assert_eq!(aliases.len(), 1);
        remote.remove("account_alias");
        let digest = |g: &str, v: &str| format!("{g}:{v}");
        phone
            .space_scan(
                &mut local,
                &[],
                &digest,
                "to",
                space_merge::now_ms(),
                Some(&remote),
                Some(stamp + 1),
            )
            .unwrap();
        assert!(local.doc["account"][&gid].del);
        assert!(local.doc["account_alias"][&aliases[0]].del);
        assert!(local
            .doc
            .get("account")
            .unwrap()
            .iter()
            .any(|(g, r)| g != &gid && !r.del));
    }

    /// An account kind that isn't a string is one this build can't read
    /// either: left in the space, not taken as text.
    #[test]
    fn an_account_kind_that_is_not_a_string_is_left_in_the_space() {
        use crate::space_merge;
        let digest = |g: &str, v: &str| format!("{g}:{v}");
        let now = space_merge::now_ms();
        let mut mac = Store::open_in_memory().unwrap();
        mac.add_account(&imap_account("Home", "teo@posta.it", "#E0782F"))
            .unwrap();
        let mut a = mac.space_local().unwrap();
        mac.space_scan(&mut a, &[], &digest, "from", now, None, None)
            .unwrap();
        let gid = space_merge::account_id("teo@posta.it");
        a.doc
            .get_mut("account")
            .unwrap()
            .get_mut(&gid)
            .unwrap()
            .v
            .insert("kind".into(), 7.into());
        let mut phone = Store::open_in_memory().unwrap();
        let mut b = phone.space_local().unwrap();
        b.observe(&a.doc);
        let mut merged = b.doc.clone();
        let won = space_merge::merge(&mut merged, &a.doc);
        phone
            .space_apply(&mut b, &merged, &won, None, &digest)
            .unwrap();
        b.doc = merged;
        b.started = true;
        let n: u32 = phone
            .conn
            .query_row("SELECT COUNT(*) FROM account", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
        assert!(!phone
            .space_scan(&mut b, &[], &digest, "to", now, None, None)
            .unwrap());
        assert_eq!(b.doc["account"][&gid].v["kind"], 7);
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
    fn keeps_an_away_message_per_account() {
        let store = Store::open_in_memory().unwrap();
        let id = store
            .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
            .unwrap();
        assert_eq!(store.away_message(id).unwrap(), None);
        let mut s = crate::away::Stored {
            message: crate::away::AwayMessage {
                on: true,
                start: Some(20_388),
                end: None,
                subject: "Away".into(),
                body: "Back soon".into(),
            },
            zone: 60,
            placed: true,
            device_dates: false,
        };
        store.set_away_message(id, &s).unwrap();
        assert_eq!(store.away_message(id).unwrap(), Some(s.clone()));
        s.message.on = false;
        s.placed = false;
        store.set_away_message(id, &s).unwrap();
        assert_eq!(store.away_messages().unwrap(), [(id, s)]);
        store.remove_account(id).unwrap();
        assert!(store.away_messages().unwrap().is_empty());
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
    fn accounts_round_trip() {
        let store = Store::open_in_memory().unwrap();
        let a = imap_account("Work", "a@example.org", "#2F8F83");
        let id = store.add_account(&a).unwrap();
        let jmap = Account {
            id: AccountId(0),
            name: "Fastmail".into(),
            email: "b@example.org".into(),
            sender_name: String::new(),
            color: "#8B5CD6".into(),
            kind: AccountKind::Jmap {
                session_url: "https://api.example.org/jmap/session".into(),
                username: String::new(),
            },
        };
        store.add_account(&jmap).unwrap();

        let all = store.accounts().unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0], Account { id, ..a });
        assert_eq!(all[1].kind, jmap.kind);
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
    fn sender_stats_count_what_came_and_was_opened() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
            .unwrap();
        let letter = |uid, at, seen| MessageSummary {
            from_email: "News@Lume.example".into(),
            list: ListInfo {
                newsletter: true,
                ..ListInfo::default()
            },
            ..msg(a, uid, at, seen)
        };
        store
            .upsert_messages(&[
                letter(1, 100, true),
                letter(2, 200, false),
                letter(3, 10, true),
            ])
            .unwrap();
        assert_eq!(
            store.sender_stats("news@lume.example", 50).unwrap(),
            (2, 1, true)
        );
        assert_eq!(store.sender_stats("x@y.z", 0).unwrap(), (0, 0, false));
    }

    #[test]
    fn pec_receipts_leave_the_inbox_for_the_vault() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store.add_account(&pec_account()).unwrap();
        let receipt = |uid, at, kind, to: &str| MessageSummary {
            from_email: "posta-certificata@pec.aruba.it".into(),
            subject: "CONSEGNA: Lease renewal".into(),
            list: ListInfo {
                receipt: Some(pec::Receipt {
                    kind,
                    refers: "<lease@pec.it>".into(),
                    recipients: vec![to.into()],
                    reason: String::new(),
                }),
                ..ListInfo::default()
            },
            ..msg(a, uid, at, true)
        };
        store
            .upsert_messages(&[
                msg(a, 1, 100, false),
                receipt(2, 200, pec::Kind::Accepted, "x@pec.it"),
                receipt(3, 210, pec::Kind::Delivered, "x@pec.it"),
            ])
            .unwrap();
        assert_eq!(store.count(Folder::Inbox).unwrap(), 1);
        let sent = store.pec_sent(None).unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].subject, "Lease renewal");
        assert_eq!(sent[0].stage, pec::Stage::Delivered);
        assert_eq!(sent[0].proofs, [("INBOX".to_owned(), 3)]);
        // Headers alone: the stage is not proof yet.
        assert!(!sent[0].verified);
        // Once the delivery's body is kept with its provider's signature
        // checked, it is.
        let signed = Body {
            text: "consegnato".into(),
            receipt_signed: true,
            ..Body::default()
        };
        store.set_full_body(a, "INBOX", 3, &signed).unwrap();
        assert!(store.pec_sent(None).unwrap()[0].verified);
        // Listed again (a resync, marked read): still the proof it was.
        store
            .upsert_messages(&[receipt(3, 210, pec::Kind::Delivered, "x@pec.it")])
            .unwrap();
        assert!(store.pec_sent(None).unwrap()[0].verified);
        // Read again after its certificate expired: still the proof it was.
        let later = Body {
            receipt_signed: false,
            ..signed
        };
        store.set_full_body(a, "INBOX", 3, &later).unwrap();
        assert!(store.pec_sent(None).unwrap()[0].verified);
        // A receipt deleted on the server goes from the card too.
        store.remove_messages(a, "INBOX", &[3]).unwrap();
        assert_eq!(
            store.pec_sent(Some(a)).unwrap()[0].stage,
            pec::Stage::Accepted
        );
    }

    fn pec_account() -> Account {
        let mut a = imap_account("PEC", "matteo@pec.it", "#E0782F");
        if let AccountKind::Imap { imap, .. } = &mut a.kind {
            imap.host = "imaps.pec.aruba.it".into();
        }
        a
    }

    #[test]
    fn receipt_headers_on_an_ordinary_mailbox_stay_in_the_inbox() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "matteo@example.org", "#E0782F"))
            .unwrap();
        let forged = MessageSummary {
            from_email: "posta-certificata@pec.aruba.it".into(),
            subject: "CONSEGNA: Contract".into(),
            list: ListInfo {
                receipt: Some(pec::Receipt {
                    kind: pec::Kind::Delivered,
                    refers: "<contract@example.org>".into(),
                    recipients: vec!["x@pec.it".into()],
                    reason: String::new(),
                }),
                ..ListInfo::default()
            },
            ..msg(a, 1, 100, false)
        };
        store.upsert_messages(&[forged]).unwrap();
        assert_eq!(store.count(Folder::Inbox).unwrap(), 1);
        assert!(store.pec_sent(None).unwrap().is_empty());
    }

    #[test]
    fn a_logo_follows_the_message_not_the_domain() {
        use crate::sender_auth::{Method, Step, Trail};
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "matteo@example.org", "#E0782F"))
            .unwrap();
        let from = |uid| MessageSummary {
            from_email: "news@bank.example".into(),
            ..msg(a, uid, 100 + uid as i64, false)
        };
        store.upsert_messages(&[from(1), from(2), from(3)]).unwrap();
        // The account's server vouched for message 1 with DMARC.
        let checked = |result: &str, name: &str| Body {
            text: "Hello".into(),
            auth: Trail {
                from_domain: "bank.example".into(),
                steps: vec![Step::Results {
                    id: "mx.example.org".into(),
                    methods: vec![Method {
                        name: name.into(),
                        result: result.into(),
                        props: vec![("header.from".into(), "bank.example".into())],
                    }],
                }],
                signatures: vec![],
            },
            ..Body::default()
        };
        store
            .set_full_body(a, "INBOX", 1, &checked("pass", "dmarc"))
            .unwrap();
        // Message 2 claims the same From, with nothing to show for it.
        store
            .set_full_body(a, "INBOX", 2, &Body::default())
            .unwrap();
        // Message 3 is verified only by a DKIM signature: no DMARC pass.
        let mut dkim = checked("pass", "dkim");
        if let Step::Results { methods, .. } = &mut dkim.auth.steps[0] {
            methods[0].props = vec![("header.d".into(), "bank.example".into())];
        }
        store.set_full_body(a, "INBOX", 3, &dkim).unwrap();
        assert!(store.sender_verified(a, "INBOX", 1).unwrap());
        assert!(store.logo_allowed(a, "INBOX", 1, true).unwrap());
        assert!(!store.logo_allowed(a, "INBOX", 2, false).unwrap());
        assert!(store.sender_verified(a, "INBOX", 3).unwrap());
        assert!(!store.logo_allowed(a, "INBOX", 3, false).unwrap());
        // Not kept yet: nothing proven.
        assert!(!store.logo_allowed(a, "INBOX", 9, false).unwrap());
    }

    #[test]
    fn newsletters_have_their_own_list() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
            .unwrap();
        let letter = |uid, at, seen| MessageSummary {
            from_email: "Issue@Forma.example".into(),
            list: ListInfo {
                newsletter: true,
                unsubscribe: "https://forma.example/u".into(),
                one_click: true,
                bulk: false,
                receipt: None,
            },
            ..msg(a, uid, at, seen)
        };
        let mut archived = letter(9, 50, true);
        archived.mailbox = "Archive".into();
        store
            .upsert_messages(&[
                msg(a, 1, 100, false),
                letter(2, 200, false),
                letter(3, 10, true),
                archived,
            ])
            .unwrap();
        assert_eq!(store.count(Folder::Inbox).unwrap(), 1);
        assert_eq!(store.count(Folder::Newsletters).unwrap(), 2);
        assert_eq!(
            store
                .unread_count(Folder::Newsletters, None, Section::All)
                .unwrap(),
            1
        );
        assert_eq!(
            store.list_info(a, "INBOX", 2).unwrap().unsubscribe,
            "https://forma.example/u"
        );
        // The reading time comes with the body.
        assert_eq!(store.newsletters_page(None, 0, 10).unwrap()[0].1, 0);
        store.set_body(a, "INBOX", 2, &"word ".repeat(500)).unwrap();
        let page = store.newsletters_page(Some(a), 0, 10).unwrap();
        assert_eq!(
            page.iter()
                .map(|(m, min)| (m.uid, *min))
                .collect::<Vec<_>>(),
            [(2, 3), (3, 0)]
        );
        assert_eq!(
            store.newsletters_without_body(a, 10).unwrap(),
            [("INBOX".into(), 3)]
        );
        // Newsletters aren't Inbox mail to fetch ahead.
        assert!(store
            .inbox_without_body(a, "INBOX", 10)
            .unwrap()
            .iter()
            .all(|u| *u != 3));

        // Read ones older than the cut leave for Archive, once.
        assert_eq!(store.queue_newsletter_archive(a, 100, true).unwrap(), 1);
        assert_eq!(store.queue_newsletter_archive(a, 100, true).unwrap(), 0);
        assert_eq!(store.count(Folder::Newsletters).unwrap(), 1);
        assert_eq!(store.pending_changes(a).unwrap()[0].uid, 3);

        // A sender moved to the inbox stays there, whatever comes next.
        store
            .set_sender_zone("issue@forma.example", Folder::Inbox)
            .unwrap();
        assert_eq!(store.count(Folder::Newsletters).unwrap(), 0);
        store.upsert_messages(&[letter(4, 300, false)]).unwrap();
        assert_eq!(store.count(Folder::Inbox).unwrap(), 3);
        // And one moved the other way follows.
        store
            .set_sender_zone("julia@example.org", Folder::Newsletters)
            .unwrap();
        assert_eq!(store.count(Folder::Newsletters).unwrap(), 1);

        // Unopened ones leave by their own cut.
        assert_eq!(store.queue_newsletter_archive(a, 50, false).unwrap(), 0);
        assert_eq!(store.queue_newsletter_archive(a, 150, false).unwrap(), 1);
        assert_eq!(store.count(Folder::Newsletters).unwrap(), 0);
    }

    #[test]
    fn a_failed_charge_is_settled_by_a_later_receipt() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
            .unwrap();
        let now = 1_792_060_200;
        let mail = |uid, at, subject: &str| MessageSummary {
            from_name: "Acme".into(),
            subject: subject.into(),
            reply: ReplyInfo {
                message_id: format!("<{uid}@acme.example>"),
                ..ReplyInfo::default()
            },
            ..msg(a, uid, at, false)
        };
        store
            .upsert_messages(&[
                mail(
                    1,
                    now - 3000,
                    "There was a problem with your recent payment for Acme",
                ),
                mail(2, now - 2000, "Your payment failed"),
            ])
            .unwrap();
        for uid in [1, 2] {
            store
                .set_body(
                    a,
                    "INBOX",
                    uid,
                    "Your recent Acme payment has failed. Update your card.",
                )
                .unwrap();
        }
        store.vault_unchecked(a, "INBOX", now, 100).unwrap();
        let cards = store.vault_cards(None, 0).unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!((cards[0].0.uid, cards[0].2.status.as_str()), (2, "failed"));
        assert!(!cards[0].2.paid);

        store
            .upsert_messages(&[mail(3, now - 1000, "Your Acme receipt")])
            .unwrap();
        store
            .set_body(a, "INBOX", 3, "Thank you for your payment.\nTotal: €9.99")
            .unwrap();
        store.vault_unchecked(a, "INBOX", now, 100).unwrap();
        let cards = store.vault_cards(None, 0).unwrap();
        assert_eq!(cards.len(), 2);
        assert!(cards.iter().all(|(_, _, c)| c.paid));
    }

    #[test]
    fn features_turned_off_stop_and_pick_up_again() {
        use crate::features::{NEWSLETTERS, VAULT};
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
            .unwrap();
        let now = 1_792_060_200;
        let letter = MessageSummary {
            from_email: "issue@forma.example".into(),
            list: ListInfo {
                newsletter: true,
                unsubscribe: "https://forma.example/u".into(),
                one_click: true,
                bulk: false,
                receipt: None,
            },
            ..msg(a, 2, now - 200, false)
        };
        let lunch = MessageSummary {
            subject: "Lunch on Friday?".into(),
            reply: ReplyInfo {
                message_id: "<1@club.example>".into(),
                ..ReplyInfo::default()
            },
            ..msg(a, 1, now - 100, false)
        };

        // Newsletters off: they stay in the inbox, new ones too.
        store.set_feature(NEWSLETTERS, false).unwrap();
        store.upsert_messages(&[letter]).unwrap();
        assert_eq!(store.count(Folder::Newsletters).unwrap(), 0);
        assert_eq!(store.count(Folder::Inbox).unwrap(), 1);
        assert!(store.newsletters_without_body(a, 10).unwrap().is_empty());
        // On again: back to their own list, unsubscribe kept.
        store.set_feature(NEWSLETTERS, true).unwrap();
        assert_eq!(store.count(Folder::Newsletters).unwrap(), 1);
        assert_eq!(store.count(Folder::Inbox).unwrap(), 0);
        assert_eq!(
            store.list_info(a, "INBOX", 2).unwrap().unsubscribe,
            "https://forma.example/u"
        );
        // A sender moved to the inbox stays there.
        store
            .set_sender_zone("issue@forma.example", Folder::Inbox)
            .unwrap();
        store.set_feature(NEWSLETTERS, false).unwrap();
        store.set_feature(NEWSLETTERS, true).unwrap();
        assert_eq!(store.count(Folder::Newsletters).unwrap(), 0);

        // Vault off: no card is read, and none is shown.
        store.set_feature(VAULT, false).unwrap();
        store.upsert_messages(&[lunch]).unwrap();
        store
            .set_body(a, "INBOX", 1, "See you at the club.")
            .unwrap();
        store.pin_to_vault(a, "INBOX", 1, now).unwrap();
        assert!(store
            .vault_unchecked(a, "INBOX", now, 100)
            .unwrap()
            .is_empty());
        assert!(store.vault_cards(None, 0).unwrap().is_empty());
        // On again: the mail already here makes its card.
        store.set_feature(VAULT, true).unwrap();
        store.vault_unchecked(a, "INBOX", now, 100).unwrap();
        assert_eq!(store.vault_cards(None, 0).unwrap().len(), 1);
        // Off hides the cards made, and keeps them.
        store.set_feature(VAULT, false).unwrap();
        assert!(store.vault_cards(None, 0).unwrap().is_empty());
        store.set_feature(VAULT, true).unwrap();
        assert_eq!(store.vault_cards(None, 0).unwrap().len(), 1);
    }

    #[test]
    fn a_parcel_keeps_its_order_total_and_first_day() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
            .unwrap();
        let now = 1_792_060_200;
        let mail = |uid, at, subject: &str| MessageSummary {
            from_name: "Montagna Shop".into(),
            subject: subject.into(),
            reply: ReplyInfo {
                message_id: format!("<{uid}@shop.example>"),
                ..ReplyInfo::default()
            },
            ..msg(a, uid, at, false)
        };
        store
            .upsert_messages(&[
                mail(1, now - 3 * 86_400, "Your order has shipped"),
                mail(2, now - 1000, "Your order was delivered"),
            ])
            .unwrap();
        let tracking = "Tracking number: 1Z999AA10123456784";
        store
            .set_body(
                a,
                "INBOX",
                1,
                &format!("{tracking}\nOrder total: €124.78\nFree returns for 100 days."),
            )
            .unwrap();
        store
            .set_body(
                a,
                "INBOX",
                2,
                &format!("Your parcel has been delivered.\n{tracking}"),
            )
            .unwrap();
        store.vault_unchecked(a, "INBOX", now, 100).unwrap();
        let cards = store.vault_cards(None, 0).unwrap();
        assert_eq!(cards.len(), 1);
        let card = &cards[0].2;
        assert_eq!(card.stage, crate::vault::Stage::Delivered);
        assert_eq!(card.amount, Some(12478));
        assert_eq!(card.return_days, 100);
        assert_eq!(card.first, "2026-10-12");
    }

    #[test]
    fn mail_moved_to_the_vault_keeps_its_card_in_archive() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
            .unwrap();
        let now = 1_792_060_200;
        let mail = |mailbox: &str, uid, id: &str| MessageSummary {
            mailbox: mailbox.into(),
            subject: "Lunch on Friday?".into(),
            reply: ReplyInfo {
                message_id: id.into(),
                ..ReplyInfo::default()
            },
            ..msg(a, uid, now - 100, false)
        };
        store
            .upsert_messages(&[mail("INBOX", 1, "<1@club.example>"), mail("INBOX", 2, "")])
            .unwrap();
        store
            .set_body(a, "INBOX", 1, "See you at the club.")
            .unwrap();
        // Nothing in it makes a card, but the rule said Vault.
        assert!(store.vault_cards(None, 0).unwrap().is_empty());
        assert!(store.pin_to_vault(a, "INBOX", 1, now).unwrap());
        // Without a Message-ID it couldn't be followed.
        assert!(!store.pin_to_vault(a, "INBOX", 2, now).unwrap());
        let cards = store.vault_cards(None, 0).unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].2.kind, crate::vault::Kind::Bill);
        assert!(cards[0].2.paid);
        assert_eq!(cards[0].2.title, "Lunch on Friday?");

        // Archived: the copy there is fetched whole and makes it again.
        store.remove_messages(a, "INBOX", &[1]).unwrap();
        store
            .upsert_messages(&[mail("Archive", 7, "<1@club.example>")])
            .unwrap();
        assert_eq!(store.vault_unchecked(a, "Archive", now, 100).unwrap(), [7]);
        store
            .set_body(a, "Archive", 7, "See you at the club.")
            .unwrap();
        store.vault_unchecked(a, "Archive", now, 100).unwrap();
        let cards = store.vault_cards(None, 0).unwrap();
        assert_eq!(
            cards
                .iter()
                .map(|(m, _, _)| (m.mailbox.as_str(), m.uid))
                .collect::<Vec<_>>(),
            [("Archive", 7)]
        );
    }

    #[test]
    fn the_vault_keeps_one_card_per_parcel_and_bill() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
            .unwrap();
        let now = 1_792_060_200;
        let mail = |uid, at, subject: &str| MessageSummary {
            subject: subject.into(),
            reply: ReplyInfo {
                message_id: format!("<{uid}@shop.example>"),
                ..ReplyInfo::default()
            },
            ..msg(a, uid, at, false)
        };
        store
            .upsert_messages(&[
                mail(1, now - 3000, "Your order has shipped"),
                mail(2, now - 2000, "Out for delivery: your order"),
                mail(3, now - 1000, "La tua bolletta di ottobre"),
                mail(4, now - 500, "Lunch on Friday?"),
                mail(5, now - 400, "Your invoice"),
                mail(6, now - VAULT_SPAN - 10, "Your old invoice"),
            ])
            .unwrap();
        // Bodies already here make their card at once; the others are
        // worth fetching, and the rest are passed over.
        store
            .set_body(
                a,
                "INBOX",
                1,
                "Shipped with DHL. Tracking number: JD0146000062",
            )
            .unwrap();
        assert_eq!(
            store.vault_unchecked(a, "INBOX", now, 100).unwrap(),
            [5, 3, 2]
        );
        // Until fetched, they wait.
        assert_eq!(
            store.vault_unchecked(a, "INBOX", now, 100).unwrap(),
            [5, 3, 2]
        );
        store
            .set_body(
                a,
                "INBOX",
                2,
                "Your parcel is out for delivery. Tracking number: JD0146000062",
            )
            .unwrap();
        store
            .set_body(
                a,
                "INBOX",
                3,
                "Totale da pagare: 64,20 €\nScadenza: 30/10/2026",
            )
            .unwrap();
        store.skip_vault(a, "INBOX", &[5]).unwrap();
        assert!(store
            .vault_unchecked(a, "INBOX", now, 100)
            .unwrap()
            .is_empty());

        let cards = store.vault_cards(None, now - VAULT_SPAN).unwrap();
        assert_eq!(
            cards
                .iter()
                .map(|(m, _, c)| (m.uid, c.kind))
                .collect::<Vec<_>>(),
            [
                (3, crate::vault::Kind::Bill),
                (2, crate::vault::Kind::Shipment)
            ]
        );
        assert_eq!(cards[1].2.stage, crate::vault::Stage::Transit);
        assert_eq!(cards[1].1, Some(Folder::Inbox));

        // Paid sticks to the bill, wherever its email goes.
        let key = cards[0].2.key.clone();
        store.set_paid(&key, true, now).unwrap();
        assert!(store.vault_cards(Some(a), 0).unwrap()[0].2.paid);
        store.set_paid(&key, false, now).unwrap();
        assert!(!store.vault_cards(Some(a), 0).unwrap()[0].2.paid);

        // A card made before payments read as paid follows its subject.
        store
            .conn
            .execute(
                "UPDATE message SET subject = '€6.10 payment to Anthropic Ireland' WHERE uid = 3",
                [],
            )
            .unwrap();
        assert!(store.vault_cards(Some(a), 0).unwrap()[0].2.paid);

        // A deleted email takes its card with it.
        store.remove_messages(a, "INBOX", &[3]).unwrap();
        assert_eq!(store.vault_cards(None, 0).unwrap().len(), 1);
        store.remove_messages(a, "INBOX", &[2]).unwrap();
        // The older email about the same parcel is what's left.
        let left = store.vault_cards(None, 0).unwrap();
        assert_eq!(
            (left[0].0.uid, left[0].2.stage),
            (1, crate::vault::Stage::Shipped)
        );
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
    fn a_draft_waits_on_the_device_until_it_goes() {
        let store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
            .unwrap();
        let first = WaitingDraft {
            id: 0,
            account: a,
            raw: b"Subject: Mockups\r\n\r\nWe start".to_vec(),
            message_id: "<d1@example.org>".into(),
            earlier: Some((a, "Drafts".into(), 7)),
            signature: Some("none".into()),
        };
        let id = store.keep_waiting_draft(&first, None, 100).unwrap();
        // Saved again: the same row, still replacing the server's copy.
        let again = WaitingDraft {
            raw: b"Subject: Mockups\r\n\r\nWe start Monday".to_vec(),
            message_id: "<d2@example.org>".into(),
            earlier: None,
            signature: None,
            ..first.clone()
        };
        assert_eq!(store.keep_waiting_draft(&again, Some(id), 200).unwrap(), id);
        let kept = store.waiting_drafts(a).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, id);
        assert_eq!(kept[0].raw, again.raw);
        assert_eq!(kept[0].message_id, "<d2@example.org>");
        assert_eq!(kept[0].earlier, Some((a, "Drafts".into(), 7)));
        assert_eq!(kept[0].signature, None);
        assert_eq!(store.waiting_draft(id).unwrap(), Some(kept[0].clone()));
        // A row that went meanwhile is kept anew.
        store.drop_waiting_draft(id).unwrap();
        assert_eq!(store.waiting_draft(id).unwrap(), None);
        let new = store.keep_waiting_draft(&again, Some(id), 300).unwrap();
        assert_eq!(store.waiting_drafts(a).unwrap()[0].id, new);
        store.remove_account(a).unwrap();
        assert!(store.waiting_drafts(a).unwrap().is_empty());
    }

    #[test]
    fn outbox_keeps_pictures_and_options_for_edit() {
        use crate::compose_image::{InlineImage, PLACEHOLDER};
        use crate::outbox::Outgoing;
        use crate::smtp::{ready, Draft};
        assert!(MIGRATIONS[COMPOSE_OPTIONS - 1].contains("COMPOSE_OPTIONS"));
        let store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
            .unwrap();
        let draft = Draft {
            from_name: "Matteo".into(),
            from_email: "a@example.org".into(),
            to: vec!["luca@example.org".into()],
            subject: "Terrace".into(),
            body: format!("Look:\n{PLACEHOLDER}"),
            images: vec![InlineImage {
                cid: "piuma-img-0-ab@piuma".into(),
                name: "terrace.png".into(),
                mime: "image/png".into(),
                data: vec![0x89, b'P', b'N', b'G'],
            }],
            plain_text: false,
            read_receipt: true,
            high_priority: true,
            ..Draft::default()
        };
        let out = Outgoing {
            account: a,
            ready: ready(&draft).unwrap(),
            draft,
            saved: None,
            send_at: Some(500),
            undo: false,
            redirect: false,
        };
        let id = store.queue_outgoing(&out, 100).unwrap();
        let back = store.outgoing(id).unwrap().unwrap();
        assert_eq!(back.draft.images, out.draft.images);
        assert!(back.draft.read_receipt && back.draft.high_priority);
        assert!(!back.draft.plain_text);
        let plain = Outgoing {
            draft: Draft {
                plain_text: true,
                images: vec![],
                ..out.draft.clone()
            },
            ..out.clone()
        };
        let id = store.queue_outgoing(&plain, 100).unwrap();
        assert!(store.outgoing(id).unwrap().unwrap().draft.plain_text);
    }

    #[test]
    fn outbox_keeps_what_was_written_until_it_goes() {
        use crate::outbox::Outgoing;
        use crate::smtp::{ready, Draft, OutgoingFile};
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
            .unwrap();
        let sig = store
            .save_signature(&Signature {
                account: a,
                label: "Work".into(),
                name: "Matteo".into(),
                ..Default::default()
            })
            .unwrap();
        let draft = Draft {
            from_name: "Matteo".into(),
            from_email: "a@example.org".into(),
            to: vec!["Luca <luca@example.org>".into()],
            bcc: vec!["sara@example.org".into()],
            subject: "Re: Mockup v3".into(),
            body: "Fine on the comments.".into(),
            in_reply_to: Some("<v3@studio.it>".into()),
            references: vec!["<v3@studio.it>".into()],
            files: vec![OutgoingFile {
                name: "notes.txt".into(),
                mime: "text/plain".into(),
                data: b"layout".to_vec(),
            }],
            signature: store.signature(sig).unwrap(),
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
        let first = store.queue_outgoing(&out, 100).unwrap();
        let second = store.queue_outgoing(&out, 200).unwrap();
        assert_eq!(store.outgoing(first).unwrap().as_ref(), Some(&out));
        let waiting = store.outbox(Some(a)).unwrap();
        assert_eq!(
            waiting
                .iter()
                .map(|w| (w.id, w.queued_at))
                .collect::<Vec<_>>(),
            [(first, 100), (second, 200)]
        );
        assert_eq!(waiting[0].subject, "Re: Mockup v3");

        assert!(store.claim_outgoing(first, "me", 300).unwrap());
        store
            .refused_outgoing(first, "me", "550 no such user")
            .unwrap();
        assert_eq!(
            store.outbox(None).unwrap()[0].error.as_deref(),
            Some("550 no such user")
        );
        assert_eq!(
            store.outbox(None).unwrap()[0].state,
            crate::outbox::State::Refused
        );
        assert!(store.take_outgoing(first).unwrap().is_some());
        assert_eq!(store.outgoing(first).unwrap(), None);
        assert_eq!(store.outbox(None).unwrap().len(), 1);

        // Removing the account takes its outbox with it.
        store.remove_account(a).unwrap();
        assert!(store.outbox(None).unwrap().is_empty());
    }

    #[test]
    fn a_redirect_stays_one_in_the_outbox_and_is_retried_as_it_is() {
        let store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "me@example.org", "#2F8F83"))
            .unwrap();
        let raw = b"From: Anna <anna@x.it>\r\nTo: me@example.org\r\nSubject: Plans\r\n\r\nHi\r\n";
        let own = ["me@example.org".to_owned()];
        let (draft, ready) =
            crate::envelope::redirect(raw, "Plans", None, &own, &["bo@x.it".to_owned()], 100)
                .unwrap();
        let out = crate::outbox::Outgoing {
            account: a,
            draft,
            ready,
            saved: None,
            send_at: Some(110),
            undo: true,
            redirect: true,
        };
        let id = store.queue_outgoing(&out, 100).unwrap();
        let plain = queued(&store, a, None);
        // What was kept comes back whole, flag and message as it came
        // (dated when it is to go, as every message sent later).
        let mut kept = out.clone();
        kept.draft.date = out.send_at;
        assert_eq!(store.outgoing(id).unwrap(), Some(kept));
        let rows = store.outbox(Some(a)).unwrap();
        assert_eq!(
            rows.iter().map(|w| (w.id, w.redirect)).collect::<Vec<_>>(),
            [(id, true), (plain, false)]
        );

        // Refused, then tried again: due now, the message unchanged.
        assert!(store.claim_outgoing(id, "me", 200).unwrap());
        assert!(!store.retry_outgoing(id).unwrap(), "a sender holds it");
        store.refused_outgoing(id, "me", "550 no").unwrap();
        assert!(store.retry_outgoing(id).unwrap());
        let again = store.outgoing(id).unwrap().unwrap();
        assert!(again.redirect);
        assert_eq!(again.ready, out.ready);
        assert_eq!((again.send_at, again.undo), (None, false));
        let row = &store.outbox(Some(a)).unwrap()[0];
        assert_eq!(
            (row.state, row.error.as_deref()),
            (crate::outbox::State::Waiting, None)
        );
        assert_eq!(store.due_outgoing(a, 0).unwrap(), [id, plain]);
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

    fn queued_receipt(store: &Store, account: AccountId, uid: u32) -> Option<i64> {
        use crate::outbox::Outgoing;
        use crate::smtp::{ready, Draft};
        let draft = Draft {
            from_email: "me@example.org".into(),
            to: vec!["julia@example.org".into()],
            subject: "Read: Plans".into(),
            ..Draft::default()
        };
        let out = Outgoing {
            account,
            ready: ready(&draft).unwrap(),
            draft,
            saved: None,
            send_at: None,
            undo: false,
            redirect: false,
        };
        store.queue_receipt(&out, 100, "INBOX", uid).unwrap()
    }

    #[test]
    fn only_one_sender_claims_a_message() {
        let dir = std::env::temp_dir().join(format!(
            "piuma-claim-{}-{}",
            std::process::id(),
            crate::pending::now()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("piuma.db");
        // Two connections to one file, as two processes would have.
        let one = Store::open(&path).unwrap();
        let two = Store::open(&path).unwrap();
        let a = one
            .add_account(&imap_account("Work", "me@example.org", "#2F8F83"))
            .unwrap();
        let id = queued(&one, a, None);
        assert!(one.claim_outgoing(id, "one", 500).unwrap());
        assert!(!two.claim_outgoing(id, "two", 500).unwrap());
        assert!(!one.claim_outgoing(id, "one", 500).unwrap());
        assert_eq!(two.outgoing_state(id).unwrap().as_deref(), Some("sending"));
        // Being sent, it can be neither taken back nor deleted.
        assert!(two.take_outgoing(id).unwrap().is_none());
        assert_eq!(two.outgoing_state(id).unwrap().as_deref(), Some("sending"));
        // Settling needs the claim: the other sender can't.
        two.sent_outgoing(id, "two", true).unwrap();
        assert_eq!(one.outgoing_state(id).unwrap().as_deref(), Some("sending"));
        one.sent_outgoing(id, "one", true).unwrap();
        assert_eq!(two.outgoing_state(id).unwrap(), None);
        drop((one, two));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_claim_left_by_a_dead_sender_becomes_unknown_not_queued() {
        let store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "me@example.org", "#2F8F83"))
            .unwrap();
        let id = queued(&store, a, None);
        assert!(store.claim_outgoing(id, "crashed", 1_000).unwrap());
        // Still fresh: left alone, whoever asks.
        store.expire_claims(a, "me", 1_000 - 600).unwrap();
        assert_eq!(
            store.outgoing_state(id).unwrap().as_deref(),
            Some("sending")
        );
        // Our own claims never expire under us.
        store.expire_claims(a, "crashed", 5_000).unwrap();
        assert_eq!(
            store.outgoing_state(id).unwrap().as_deref(),
            Some("sending")
        );
        store.expire_claims(a, "me", 5_000).unwrap();
        assert_eq!(
            store.outgoing_state(id).unwrap().as_deref(),
            Some("unknown")
        );
        assert!(store.due_outgoing(a, 9_999).unwrap().is_empty());
        assert_eq!(
            store.outbox(None).unwrap()[0].state,
            crate::outbox::State::Unknown
        );
        // The person can still take it back.
        assert!(store.take_outgoing(id).unwrap().is_some());
    }

    #[test]
    fn mail_sent_later_is_not_claimed_before_its_time() {
        let store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "me@example.org", "#2F8F83"))
            .unwrap();
        let id = queued(&store, a, Some(2_000));
        assert!(!store.claim_outgoing(id, "me", 1_999).unwrap());
        assert!(store.due_outgoing(a, 1_999).unwrap().is_empty());
        assert!(store.claim_outgoing(id, "me", 2_000).unwrap());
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
    fn rules_sort_only_mail_that_arrives_after_the_first_look() {
        use crate::rules::{self, Action, Field, Op};
        let mut store = Store::open_in_memory().unwrap();
        let work = store
            .add_account(&imap_account("Work", "a@example.org", "#3451D1"))
            .unwrap();
        store.upsert_messages(&[msg(work, 1, 100, false)]).unwrap();
        let id = store
            .save_rule(&Rule {
                id: 0,
                account: Some(work),
                field: Field::Sender,
                op: Op::Contains,
                value: " Julia ".into(),
                action: Action::MoveTo("Clients".into()),
                enabled: true,
                last_run: None,
                matched: 0,
            })
            .unwrap();
        assert_eq!(store.rules().unwrap()[0].value, "Julia");
        let store = Mutex::new(store);

        // The first look leaves what is there.
        assert!(rules::apply(&store, work).unwrap().is_empty());
        {
            let mut s = store.lock().unwrap();
            let mut other = msg(work, 3, 300, false);
            other.from_name = "Sara".into();
            other.from_email = "sara@example.org".into();
            s.upsert_messages(&[msg(work, 2, 200, false), other])
                .unwrap();
            // A blocked sender goes to Trash, whatever the rules say.
            s.set_blocked("Sara@example.org", true).unwrap();
        }
        let sorted = rules::apply(&store, work).unwrap();
        assert_eq!(
            sorted,
            HashSet::from([("INBOX".to_string(), 2), ("INBOX".to_string(), 3)])
        );
        let s = store.lock().unwrap();
        let queued = s.pending_changes(work).unwrap();
        assert_eq!(queued.len(), 2);
        let change = |uid| queued.iter().find(|p| p.uid == uid).unwrap().change.clone();
        assert_eq!(change(2), Change::MoveTo("Clients".into()));
        assert_eq!(change(3), Change::Move(crate::imap::FolderRole::Trash));
        assert_eq!(s.received_since(work, "INBOX", 0).unwrap().len(), 1);
        let rule = &s.rules().unwrap()[0];
        assert_eq!((rule.id, rule.matched), (id, 1));
        assert!(rule.last_run.is_some());

        // Turned off, or gone, it sorts nothing.
        s.set_rule_enabled(id, false).unwrap();
        assert!(!s.rules().unwrap()[0].enabled);
        s.delete_rule(id).unwrap();
        assert!(s.rules().unwrap().is_empty());
    }

    #[test]
    fn label_rules_label_and_let_the_next_rule_sort() {
        use crate::rules::{self, Action, Field, Op};
        let mut store = Store::open_in_memory().unwrap();
        let work = store
            .add_account(&imap_account("Work", "a@example.org", "#3451D1"))
            .unwrap();
        store.upsert_messages(&[msg(work, 1, 100, false)]).unwrap();
        let worksite = store.add_label("Worksite", "amber").unwrap();
        let rule = |action| Rule {
            id: 0,
            account: None,
            field: Field::Sender,
            op: Op::Contains,
            value: "julia".into(),
            action,
            enabled: true,
            last_run: None,
            matched: 0,
        };
        store
            .save_rule(&rule(Action::Label(worksite.keyword.clone())))
            .unwrap();
        store
            .save_rule(&rule(Action::MoveTo("Clients".into())))
            .unwrap();
        assert_eq!(
            store.rules().unwrap()[0].action,
            Action::Label("worksite".into())
        );
        // What is already here: the label rule would label it.
        let first = store.rules().unwrap().remove(0);
        assert_eq!(rules::existing(&store, &first, 10).unwrap().len(), 1);
        store
            .label_message(work, "INBOX", 1, "worksite", true)
            .unwrap();
        assert!(rules::existing(&store, &first, 10).unwrap().is_empty());

        let store = Mutex::new(store);
        rules::apply(&store, work).unwrap();
        store
            .lock()
            .unwrap()
            .upsert_messages(&[msg(work, 2, 200, false)])
            .unwrap();
        let sorted = rules::apply(&store, work).unwrap();
        // Moved by the second rule, labelled by the first.
        assert_eq!(sorted, HashSet::from([("INBOX".to_string(), 2)]));
        let s = store.lock().unwrap();
        assert_eq!(s.message_labels(work, "INBOX", 2).unwrap(), ["worksite"]);
        let changes: Vec<Change> = s
            .pending_changes(work)
            .unwrap()
            .into_iter()
            .filter(|p| p.uid == 2)
            .map(|p| p.change)
            .collect();
        assert!(changes.contains(&Change::MoveTo("Clients".into())));
        assert!(changes.contains(&Change::Label {
            keyword: "worksite".into(),
            add: true
        }));
        assert_eq!(s.rules().unwrap()[0].matched, 1);

        // The label gone, its rule goes too.
        s.remove_label(worksite.id).unwrap();
        let left = s.rules().unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].action, Action::MoveTo("Clients".into()));
    }

    #[test]
    fn muted_senders_ignore_case() {
        let store = Store::open_in_memory().unwrap();
        assert!(!store.is_muted("luca@studio.it").unwrap());
        store.set_muted("Luca@Studio.it ", true).unwrap();
        assert!(store.is_muted("luca@studio.it").unwrap());
        store.set_muted("luca@studio.it", false).unwrap();
        assert!(!store.is_muted("LUCA@studio.it").unwrap());
        store.set_blocked("Spam@Shop.example ", true).unwrap();
        assert!(store.is_blocked("spam@shop.example").unwrap());
        assert!(!store.is_muted("spam@shop.example").unwrap());
        store.set_blocked("spam@shop.example", false).unwrap();
        assert!(!store.is_blocked("SPAM@shop.example").unwrap());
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
    fn known_people_names_whoever_wrote() {
        let (store, _, _) = search_store();
        let (names, addresses) = store.known_people(100).unwrap();
        assert!(names.contains(&"Sara Conti".to_string()), "{names:?}");
        assert!(addresses.contains(&"sara@tipografialume.it".to_string()));
        // Most messages first, and no more than asked.
        assert_eq!(addresses[0], "sara@tipografialume.it");
        assert_eq!(store.known_people(1).unwrap().1.len(), 1);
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
    fn an_account_changes_its_name_color_and_servers_but_keeps_its_mail() {
        let store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
            .unwrap();
        let mut account = store.account(a).unwrap().unwrap();
        account.name = "Studio".into();
        account.sender_name = "Matteo Rossi".into();
        account.color = "#8B5CD6".into();
        account.kind = AccountKind::Imap {
            imap: Server {
                host: "mail.studio.it".into(),
                port: 143,
                security: Security::StartTls,
            },
            smtp: Server {
                host: "mail.studio.it".into(),
                port: 465,
                security: Security::Tls,
            },
            username: "matteo".into(),
        };
        store.update_account(&account).unwrap();
        assert_eq!(store.account(a).unwrap().unwrap(), account);
        assert_eq!(store.accounts().unwrap().len(), 1);
    }

    #[test]
    fn templates_keep_and_list_the_last_used_first() {
        let store = Store::open_in_memory().unwrap();
        let t = |name: &str| MessageTemplate {
            name: name.into(),
            body: format!("Text of {name}"),
            ..MessageTemplate::default()
        };
        let invoice = store.save_message_template(&t("Invoice attached")).unwrap();
        let thanks = store.save_message_template(&t("Thanks, received")).unwrap();
        let names = || -> Vec<String> {
            store
                .message_templates()
                .unwrap()
                .into_iter()
                .map(|t| t.name)
                .collect()
        };
        assert_eq!(names(), ["Invoice attached", "Thanks, received"]);
        store.message_template_used(thanks, 10).unwrap();
        assert_eq!(names(), ["Thanks, received", "Invoice attached"]);
        store
            .save_message_template(&MessageTemplate {
                id: invoice,
                subject: "Invoice for October".into(),
                ..t("Invoice attached")
            })
            .unwrap();
        assert_eq!(
            store.message_templates().unwrap()[1].subject,
            "Invoice for October"
        );
        store.delete_message_template(thanks).unwrap();
        assert_eq!(names(), ["Invoice attached"]);
    }

    #[test]
    fn automated_senders_stay_out_of_people_and_search() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "me@example.org", "#2F8F83"))
            .unwrap();
        let cases = [
            (
                "Notifications from WP <site@example.org>",
                "Site needs confirmation of the admin email",
                "",
            ),
            (
                "WordPress <site@example.net>",
                "[Site] Some plugins were updated automatically",
                "",
            ),
            (
                "Provider <service@example.org>",
                "*****SPAM***** flagged message",
                "",
            ),
            (
                "Provider <service@example.net>",
                "[SPAM] flagged message",
                "",
            ),
            (
                "Provider <service@example.com>",
                "***SPAM*** flagged message",
                "",
            ),
            ("E-invoicing <noreply@invoice.example>", "Invoice", ""),
            (
                "CMS <admin@cms.example>",
                "Site update",
                "X-Mailer: WordPress/6.8\r\n",
            ),
            (
                "CMS <admin@cms2.example>",
                "Site update",
                "X-WP-Notification: plugin-update\r\n",
            ),
            (
                "Service <hello@service.example>",
                "Notice",
                "X-Auto-Response-Suppress: All\r\n",
            ),
            (
                "Service <hello@service2.example>",
                "Notice",
                "Auto-Submitted: auto-generated\r\n",
            ),
            (
                "Service <hello@service3.example>",
                "Notice",
                "Precedence: junk\r\n",
            ),
            (
                "List <hello@list.example>",
                "Notice",
                "List-Id: <list.example>\r\n",
            ),
            (
                "Shop <hello@shop.example>",
                "Notice",
                "List-Unsubscribe: <https://shop.example/leave>\r\n",
            ),
        ];
        for (i, (sender, subject, headers)) in cases.iter().enumerate() {
            let raw = format!("From: {sender}\r\nSubject: {subject}\r\n{headers}\r\nour automatic systems flagged the attached email as SPAM");
            let parsed = mail_parser::MessageParser::default()
                .parse(raw.as_bytes())
                .unwrap();
            let from = parsed.from().unwrap().first().unwrap();
            let mut m = msg(a, i as u32 + 1, i as i64, true);
            m.from_name = from.name().unwrap_or_default().into();
            m.from_email = from.address().unwrap().into();
            m.subject = subject.to_string();
            m.list = crate::newsletter::list_info(&parsed);
            store.upsert_messages(&[m.clone()]).unwrap();
            assert!(!store.by_person(a, "INBOX", m.uid).unwrap(), "{sender}");
            let query = Query::parse(&m.from_email);
            assert!(
                store.search_people(&query, 10).unwrap().is_empty(),
                "{sender}"
            );
            assert!(crate::notify::automated(&parsed), "{sender}");
        }
        let mut person = msg(a, 100, 100, true);
        person.from_name = "Giulia Rossi".into();
        person.from_email = "giulia@example.org".into();
        person.subject = "Can you check my WordPress plugins?".into();
        store.upsert_messages(&[person]).unwrap();
        assert!(store.by_person(a, "INBOX", 100).unwrap());
        assert_eq!(
            store
                .search_people(&Query::parse("giulia"), 10)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            store
                .conversations_page(Folder::Inbox, None, Section::Notifications, 0, 50)
                .unwrap()
                .len(),
            // Unsubscribe mail retains the existing Newsletters destination.
            cases.len() - 1
        );
    }

    #[test]
    fn attached_spam_reports_are_automatic_but_personal_forwards_are_people() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "me@example.org", "#2F8F83"))
            .unwrap();
        let mut m = msg(a, 1, 100, true);
        m.from_email = "service@provider.example".into();
        m.subject = "Spam report".into();
        store.upsert_messages(&[m.clone()]).unwrap();
        assert!(store.by_person(a, "INBOX", 1).unwrap());
        store
            .conn
            .execute(
                "INSERT INTO attachment (account, mailbox, uid, part, name, mime, size)
            VALUES (?1, 'INBOX', 1, 1, 'original.eml', 'message/rfc822', 100)",
                params![a.0],
            )
            .unwrap();
        assert!(!store.by_person(a, "INBOX", 1).unwrap());
        assert!(store
            .search_people(&Query::parse("service"), 10)
            .unwrap()
            .is_empty());
        m.subject = "Fwd: Dinner".into();
        store.upsert_messages(&[m]).unwrap();
        assert!(store.by_person(a, "INBOX", 1).unwrap());
    }

    #[test]
    fn people_you_wrote_to_bulk_mail_and_moved_senders() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
            .unwrap();
        store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
        let from = |uid, email: &str| {
            let mut m = msg(a, uid, 100 + uid as i64, true);
            m.from_email = email.into();
            m
        };
        // A person writing through a group, a B&B at info@ (a role address
        // alone is a person), a bank alert sent as bulk mail, an Italian
        // notice and a plain person.
        let mut group = from(1, "anna@school.example");
        group.list.unsubscribe = "mailto:leave@school.example".into();
        let bnb = from(2, "info@bnb.example");
        let mut bank = from(3, "security@bank.example");
        bank.list.bulk = true;
        let notice = from(4, "avvisi@comune.example");
        let person = from(5, "sara@example.org");
        store
            .upsert_messages(&[group, bnb, bank, notice, person])
            .unwrap();
        let people = |store: &Store| -> Vec<u32> {
            let mut uids: Vec<u32> = store
                .conversations_page(Folder::Inbox, None, Section::People, 0, 10)
                .unwrap()
                .iter()
                .map(|c| c.latest.uid)
                .collect();
            uids.sort();
            uids
        };
        assert_eq!(people(&store), [2, 5]);
        // Written to (one address in mixed case): People from then on.
        let mut sent = from(20, "matteo@studio.it");
        sent.mailbox = "Sent".into();
        sent.reply.recipients = "anna@school.example Info@BnB.example".into();
        store.upsert_messages(&[sent]).unwrap();
        assert_eq!(people(&store), [1, 2, 5]);
        // Moved by hand, either way.
        store
            .set_sender_side("Security@bank.example", Some(true))
            .unwrap();
        store
            .set_sender_side("sara@example.org", Some(false))
            .unwrap();
        assert_eq!(people(&store), [1, 2, 3]);
        assert!(!store.by_person(a, "INBOX", 5).unwrap());
        store.set_sender_side("sara@example.org", None).unwrap();
        assert_eq!(people(&store), [1, 2, 3, 5]);
    }

    #[test]
    fn role_addresses_need_another_signal() {
        use crate::notify::{self, Arrival, Settings};
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "me@studio.example", "#2F8F83"))
            .unwrap();
        let own = store
            .add_account(&imap_account("Studio", "info@recore.example", "#2F8F83"))
            .unwrap();
        store.add_alias(own, "billing@recore.example").unwrap();
        store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
        let now = 1_000_000;
        let arrive = |uid: u32, raw: &str| {
            let parsed = mail_parser::MessageParser::default()
                .parse(raw.as_bytes())
                .unwrap();
            let mut m = msg(a, uid, now - 60, false);
            m.from_email = parsed
                .from()
                .unwrap()
                .first()
                .unwrap()
                .address()
                .unwrap()
                .into();
            m.subject = parsed.subject().unwrap_or_default().into();
            m.list = crate::newsletter::list_info(&parsed);
            Arrival {
                summary: m,
                automated: notify::automated(&parsed),
            }
        };
        let arrivals = [
            // A small business replying in a thread from info@.
            arrive(
                1,
                "From: Small Biz <info@smallbiz.example>\r\nSubject: Re: Quote\r\nIn-Reply-To: <q@studio.example>\r\n\r\nHere it is",
            ),
            // A shop's newsletter from info@.
            arrive(
                2,
                "From: Shop <info@shop.example>\r\nSubject: Sale\r\nList-Unsubscribe: <https://shop.example/u>\r\n\r\nSale",
            ),
            // An automatic bill from billing@.
            arrive(
                3,
                "From: Vendor <billing@vendor.example>\r\nSubject: Invoice\r\nAuto-Submitted: auto-generated\r\n\r\nDue",
            ),
            arrive(
                4,
                "From: Vendor <no-reply@vendor.example>\r\nSubject: Receipt\r\n\r\nPaid",
            ),
            // The person's own other account, automatic or not.
            arrive(
                5,
                "From: Recore <info@recore.example>\r\nSubject: Contact form\r\nAuto-Submitted: auto-generated\r\n\r\nNew message",
            ),
        ];
        store
            .upsert_messages(
                &arrivals
                    .iter()
                    .map(|a| a.summary.clone())
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        let people = |store: &Store| -> Vec<u32> {
            let mut uids: Vec<u32> = store
                .conversations_page(Folder::Inbox, None, Section::People, 0, 10)
                .unwrap()
                .iter()
                .map(|c| c.latest.uid)
                .collect();
            uids.sort();
            uids
        };
        let notified = |store: &Store| -> Vec<u32> {
            let mut arrived = arrivals.to_vec();
            notify::known_people(store, &mut arrived).unwrap();
            let mut uids: Vec<u32> = notify::notices(&arrived, &Settings::default(), now)
                .iter()
                .map(|n| n.uid)
                .collect();
            uids.sort();
            uids
        };
        assert_eq!(people(&store), [1]);
        assert_eq!(
            store
                .search_people(&Query::parse("smallbiz"), 10)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(notified(&store), [1, 5]);
        // Own addresses are never machines.
        for own in [
            "info@recore.example",
            "Billing@Recore.example",
            "me@studio.example",
        ] {
            assert!(store.known_person(own).unwrap(), "{own}");
        }
        assert!(!store.known_person("billing@vendor.example").unwrap());
        // Once the person writes to billing@, it is a person.
        let mut sent = msg(a, 20, now - 120, true);
        sent.mailbox = "Sent".into();
        sent.from_email = "me@studio.example".into();
        sent.reply.recipients = "Billing@Vendor.example".into();
        store.upsert_messages(&[sent]).unwrap();
        assert_eq!(people(&store), [1, 3]);
        assert_eq!(notified(&store), [1, 3, 5]);
        // A conversation the person replied to (to the hotel's Reply-To):
        // the automatic confirmation in it is a person's, a bounce is not.
        let in_thread = |uid: u32, at: i64, from: &str, references: &str| {
            let mut m = msg(a, uid, at, false);
            m.from_email = from.into();
            m.subject = "Room for Friday".into();
            m.reply.message_id = format!("<m{uid}@hotel.example>");
            m.reply.references = references.into();
            m.list.bulk = true;
            m
        };
        let request = in_thread(30, now - 600, "booking@hotel.example", "");
        let mut reply = msg(a, 31, now - 500, true);
        reply.mailbox = "Sent".into();
        reply.from_email = "me@studio.example".into();
        reply.subject = "Re: Room for Friday".into();
        reply.reply.message_id = "<r31@studio.example>".into();
        reply.reply.references = "<m30@hotel.example>".into();
        reply.reply.recipients = "desk@hotel.example".into();
        let confirmed = in_thread(
            32,
            now - 30,
            "booking@hotel.example",
            "<r31@studio.example>",
        );
        let bounce = in_thread(
            33,
            now - 20,
            "mailer-daemon@hotel.example",
            "<r31@studio.example>",
        );
        store
            .upsert_messages(&[request, reply, confirmed.clone()])
            .unwrap();
        assert_eq!(
            store.thread_of(a, "INBOX", 32).unwrap(),
            store.thread_of(a, "INBOX", 30).unwrap()
        );
        assert_eq!(people(&store), [1, 3, 32]);
        store
            .upsert_messages(std::slice::from_ref(&bounce))
            .unwrap();
        assert_eq!(people(&store), [1, 3]);
        let mut late = vec![
            Arrival {
                summary: confirmed,
                automated: true,
            },
            Arrival {
                summary: bounce,
                automated: true,
            },
        ];
        notify::known_people(&store, &mut late).unwrap();
        assert!(!late[0].automated);
        assert!(late[1].automated);
    }

    #[test]
    fn mailing_domains_and_forwarded_vault_mail() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
            .unwrap();
        store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
        let from = |uid, email: &str, subject: &str| {
            let mut m = msg(a, uid, 100 + uid as i64, true);
            m.from_email = email.into();
            m.subject = subject.into();
            m
        };
        // Automated mail with no list headers, then people.
        let messages = [
            from(
                1,
                "Windowsinsiderprogram@e-mails.microsoft.com",
                "Build 26100",
            ),
            from(2, "ae-daily-picks09@deals.aliexpress.com", "Picks for you"),
            from(3, "cathay-noreply@e.cathaypacific.com", "Account summary"),
            from(4, "wordpress@matteo.example", "New comment"),
            from(5, "marcello@example.org", "Fwd: Il tuo ordine SLG Store"),
            from(6, "shop@store.example", "Your order"),
            from(7, "luca@mail.example", "Dinner"),
            from(8, "orders@store.example", "Receipt"),
        ];
        store.upsert_messages(&messages).unwrap();
        // Vault cards: the forwarded order, an order from a shop he wrote
        // to and a receipt from one he didn't.
        for uid in [5, 6, 8] {
            store
                .conn
                .execute(
                    "INSERT INTO vault_card (account, mailbox, uid, key, data)
                     VALUES (?1, 'INBOX', ?2, ?3, '{}')",
                    params![a.0, uid, format!("k{uid}")],
                )
                .unwrap();
        }
        let mut sent = from(20, "matteo@studio.it", "Question");
        sent.mailbox = "Sent".into();
        sent.reply.recipients = "shop@store.example".into();
        store.upsert_messages(&[sent]).unwrap();
        let mut people: Vec<u32> = store
            .conversations_page(Folder::Inbox, None, Section::People, 0, 10)
            .unwrap()
            .iter()
            .map(|c| c.latest.uid)
            .collect();
        people.sort();
        assert_eq!(people, [5, 6, 7]);
        // The reader connection knows the same functions.
        assert!(machine_address("news@e.brand.example"));
        assert!(machine_address("sender@email2.brand.example"));
        assert!(machine_address("transaction@notice.aliexpress.com"));
        assert!(!machine_address("anna@mail.ru"));
        assert!(!machine_address("anna.rossi@mail.polimi.it"));
        assert!(forwarded("  Fwd: x") && !forwarded("Forward planning"));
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
    fn the_inbox_splits_into_people_and_notifications() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "w@example.org", "#2F8F83"))
            .unwrap();
        let mut shop = msg(a, 2, 200, false);
        shop.from_email = "no-reply@shop.example".into();
        let mut alert = msg(a, 3, 300, true);
        alert.from_email = "alerts@bank.example".into();
        store
            .upsert_messages(&[msg(a, 1, 100, false), shop, alert])
            .unwrap();
        let uids = |section| -> Vec<u32> {
            store
                .conversations_page(Folder::Inbox, None, section, 0, 10)
                .unwrap()
                .iter()
                .map(|c| c.latest.uid)
                .collect()
        };
        assert_eq!(uids(Section::People), [1]);
        assert_eq!(uids(Section::Notifications), [3, 2]);
        assert!(store.by_person(a, "INBOX", 1).unwrap());
        assert!(!store.by_person(a, "INBOX", 2).unwrap());
        assert_eq!(uids(Section::All), [3, 2, 1]);
        let unread = |section| store.unread_count(Folder::Inbox, Some(a), section).unwrap();
        assert_eq!(
            (unread(Section::People), unread(Section::Notifications)),
            (1, 1)
        );
        assert_eq!(
            store
                .conversation_count_between(Folder::Inbox, None, Section::Notifications, 0, 250)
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
    fn deleting_account_removes_its_messages() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
            .unwrap();
        store.upsert_messages(&[msg(a, 1, 100, false)]).unwrap();
        store
            .conn
            .execute("DELETE FROM account WHERE id = ?1", params![a.0])
            .unwrap();
        assert!(store.unified(Folder::Inbox, None, 10).unwrap().is_empty());
    }

    #[test]
    fn whole_bodies_fill_and_mend_previews() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
            .unwrap();
        let bare = MessageSummary {
            preview: String::new(),
            ..msg(a, 1, 100, false)
        };
        store
            .upsert_messages(&[bare, msg(a, 2, 200, false)])
            .unwrap();
        let preview = |uid: u32| -> String {
            store
                .conn
                .query_row(
                    "SELECT preview FROM message WHERE uid = ?1",
                    params![uid],
                    |r| r.get(0),
                )
                .unwrap()
        };
        let body = Body {
            text: "Ciao  Matteo,\n> old reply\necco la fattura.".into(),
            ..Body::default()
        };
        store.set_full_body(a, "INBOX", 1, &body).unwrap();
        store.set_full_body(a, "INBOX", 2, &body).unwrap();
        assert_eq!(preview(1), "Ciao Matteo, ecco la fattura.");
        // A preview listed from a cut part gives way to the whole body's.
        assert_eq!(preview(2), "Ciao Matteo, ecco la fattura.");
        let html = Body {
            text: "Your accountIf this was you".into(),
            html: Some("<p>Your account</p><p>If this was you</p>".into()),
            ..Body::default()
        };
        store.set_full_body(a, "INBOX", 2, &html).unwrap();
        assert_eq!(preview(2), "Your account If this was you");
    }

    #[test]
    fn old_previews_are_mended_once() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
            .unwrap();
        store
            .upsert_messages(&[
                msg(a, 1, 100, false),
                msg(a, 2, 200, false),
                msg(a, 3, 300, false),
            ])
            .unwrap();
        // Mail listed from now on is right at once.
        assert!(store.previews_to_mend(a, "INBOX", 10).unwrap().is_empty());
        let html = Body {
            html: Some("<p>Your account</p><p>If this was you</p>".into()),
            ..Body::default()
        };
        store.set_full_body(a, "INBOX", 2, &html).unwrap();
        // As if listed before: blocks run together.
        store
            .conn
            .execute_batch(
                "UPDATE message SET preview = 'Your accountIf this was you';
                 INSERT INTO preview_stale SELECT account, mailbox, uid FROM message;",
            )
            .unwrap();
        let preview = |store: &Store, uid: u32| -> String {
            store
                .conn
                .query_row(
                    "SELECT preview FROM message WHERE uid = ?1",
                    params![uid],
                    |r| r.get(0),
                )
                .unwrap()
        };
        // The body here mends its preview now; the others are fetched.
        assert_eq!(store.previews_to_mend(a, "INBOX", 10).unwrap(), [3, 1]);
        assert_eq!(preview(&store, 2), "Your account If this was you");
        store
            .mend_previews(a, "INBOX", &[(3, "Hello there".into()), (1, String::new())])
            .unwrap();
        assert_eq!(preview(&store, 3), "Hello there");
        assert_eq!(preview(&store, 1), "Your accountIf this was you");
        assert!(store.previews_to_mend(a, "INBOX", 10).unwrap().is_empty());
    }

    #[test]
    fn files_listed_early_give_way_to_the_body() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
            .unwrap();
        store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
        let mut sent = msg(a, 2, 200, false);
        sent.mailbox = "Sent".into();
        store
            .upsert_messages(&[msg(a, 1, 100, false), sent])
            .unwrap();
        assert_eq!(store.files_unchecked(a, "INBOX", 10).unwrap(), [1]);
        assert!(store.files_unchecked(a, "Sent", 10).unwrap().is_empty());
        let photo = Attachment {
            part: 0,
            name: "lake.jpg".into(),
            mime: "image/jpeg".into(),
            size: 3_800_000,
            section: Some("2".into()),
            encoding: Some("base64".into()),
        };
        store
            .set_listed_files(a, "INBOX", &[(1, vec![photo.clone()])])
            .unwrap();
        assert!(store.files_unchecked(a, "INBOX", 10).unwrap().is_empty());
        let files = store.files(None, 10).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].2, photo);
        assert_eq!(store.attachment(a, "INBOX", 1, 0).unwrap(), Some(photo));
        store.set_thumb(a, "INBOX", 1, "lake.jpg", b"jpeg").unwrap();
        // The body's own list replaces it, and the preview stays.
        let body = Body {
            text: "Hi".into(),
            attachments: vec![Attachment {
                part: 4,
                name: "lake.jpg".into(),
                mime: "image/jpeg".into(),
                size: 3_790_000,
                ..Default::default()
            }],
            ..Body::default()
        };
        store.set_full_body(a, "INBOX", 1, &body).unwrap();
        let files = store.files(Some(a), 10).unwrap();
        // It keeps the outline's address to fetch the file alone.
        assert_eq!(
            (files[0].2.part, files[0].2.section.as_deref()),
            (4, Some("2"))
        );
        assert_eq!(
            store.thumb(a, "INBOX", 1, "lake.jpg").unwrap().as_deref(),
            Some(&b"jpeg"[..])
        );
        // A late outline changes nothing.
        store
            .set_listed_files(a, "INBOX", &[(1, Vec::new())])
            .unwrap();
        assert_eq!(store.files(None, 10).unwrap().len(), 1);
        assert_eq!(store.file_count(a, "INBOX", 1).unwrap(), (1, 1));
        assert_eq!(store.file_count(a, "INBOX", 2).unwrap(), (0, 0));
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
        let snoozed = store.snoozed(None).unwrap();
        assert_eq!((snoozed[0].0.uid, snoozed[0].1), (7, Some(5_000)));
        assert_eq!(store.next_wake(a).unwrap(), Some(5_000));

        // Not yet, then yes.
        assert_eq!(store.queue_wakes(a, 4_999).unwrap(), 0);
        assert_eq!(store.queue_wakes(a, 5_000).unwrap(), 1);
        assert_eq!(store.queue_wakes(a, 5_001).unwrap(), 0);
        let pending = store.pending_changes(a).unwrap();
        assert_eq!(pending[0].change, Change::Wake(5_000));
        assert!(store.snoozed(None).unwrap().is_empty());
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

    #[test]
    fn bodies_trust_settings_and_privacy_totals() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
            .unwrap();
        store.upsert_messages(&[msg(a, 1, 100, false)]).unwrap();
        // Cached before HTML was kept: fetched again.
        store
            .conn
            .execute(
                "INSERT INTO message_body (account, mailbox, uid, text) VALUES (?1, 'INBOX', 1, 'old')",
                params![a.0],
            )
            .unwrap();
        assert_eq!(store.body(a, "INBOX", 1).unwrap().as_deref(), Some("old"));
        assert_eq!(store.full_body(a, "INBOX", 1).unwrap(), None);
        let pdf = Attachment {
            part: 3,
            name: "quote.pdf".into(),
            mime: "application/pdf".into(),
            size: 2_400_000,
            ..Default::default()
        };
        let mut body = Body {
            text: "Hi".into(),
            html: Some("<p>Hi</p>".into()),
            attachments: vec![pdf.clone()],
            calendar: Some("BEGIN:VCALENDAR".into()),
            inline: Vec::new(),
            auth: Default::default(),
            asks: Default::default(),
            receipt_signed: false,
        };
        store.set_full_body(a, "INBOX", 1, &body).unwrap();
        assert_eq!(store.full_body(a, "INBOX", 1).unwrap(), Some(body.clone()));
        assert!(store.has_invite(a, "INBOX", 1).unwrap());
        assert!(!store.has_invite(a, "INBOX", 2).unwrap());
        // Pictures inside it are kept apart, by Content-ID.
        let logo = InlineImage {
            cid: "logo@studio".into(),
            mime: "image/png".into(),
            data: b"png".to_vec(),
        };
        let with_logo = Body {
            inline: vec![logo],
            ..body.clone()
        };
        store.set_full_body(a, "INBOX", 1, &with_logo).unwrap();
        assert_eq!(
            store
                .inline_image(a, "INBOX", 1, "logo@studio")
                .unwrap()
                .as_deref(),
            Some(&b"png"[..])
        );
        assert_eq!(store.inline_image(a, "INBOX", 1, "other").unwrap(), None);
        // Caching again replaces the list.
        body.attachments.clear();
        store.set_full_body(a, "INBOX", 1, &body).unwrap();
        assert!(store.attachments(a, "INBOX", 1).unwrap().is_empty());
        body.attachments.push(pdf);
        store.set_full_body(a, "INBOX", 1, &body).unwrap();
        // They go with the message.
        store
            .conn
            .execute("DELETE FROM message WHERE uid = 1", [])
            .unwrap();
        assert!(store.attachments(a, "INBOX", 1).unwrap().is_empty());
        store.upsert_messages(&[msg(a, 1, 100, false)]).unwrap();

        assert!(!store.is_trusted("ciao@lume.example").unwrap());
        store.set_trusted("Ciao@Lume.example", true, 10).unwrap();
        store.set_trusted("sara@studio.example", true, 20).unwrap();
        assert!(store.is_trusted("ciao@lume.example").unwrap());
        let emails = |store: &Store| -> Vec<String> {
            store
                .trusted_senders()
                .unwrap()
                .into_iter()
                .map(|t| t.email)
                .collect()
        };
        assert_eq!(emails(&store), ["sara@studio.example", "Ciao@Lume.example"]);
        store.set_trusted("ciao@lume.example", false, 30).unwrap();
        assert_eq!(emails(&store), ["sara@studio.example"]);
        store.set_trusted("Julia@example.org", true, 40).unwrap();
        let first = &store.trusted_senders().unwrap()[0];
        assert_eq!((first.name.as_str(), first.since), ("Julia Reed", 40));

        assert_eq!(store.setting("privacy.images").unwrap(), None);
        store.set_setting("privacy.images", "allow").unwrap();
        assert_eq!(
            store.setting("privacy.images").unwrap().as_deref(),
            Some("allow")
        );

        let counts = |trackers, links, pixels, suspicious| PrivacyCounts {
            trackers,
            links,
            pixels,
            suspicious,
        };
        store
            .log_privacy(a, "INBOX", 1, 100, counts(3, 12, 2, 1))
            .unwrap();
        store
            .log_privacy(a, "INBOX", 1, 200, counts(3, 12, 2, 1))
            .unwrap();
        store
            .log_privacy(a, "INBOX", 2, 50, counts(1, 1, 1, 0))
            .unwrap();
        assert_eq!(store.privacy_totals(60).unwrap(), counts(3, 12, 2, 1));
        assert_eq!(store.privacy_totals(0).unwrap(), counts(4, 13, 3, 1));
    }

    #[test]
    fn signatures_keep_one_job_each_per_account() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
            .unwrap();
        let b = store
            .add_account(&imap_account("Personal", "b@example.org", "#E0782F"))
            .unwrap();
        let work = Signature {
            account: a,
            label: "Work".into(),
            name: "Matteo Neri".into(),
            accent: Accent::Terracotta,
            template: Template::Logo,
            logo: Some(Logo {
                mime: "image/png".into(),
                data: vec![9; 10],
            }),
            for_new: true,
            for_replies: true,
            ..Default::default()
        };
        let w = store.save_signature(&work).unwrap();
        let short = Signature {
            account: a,
            label: "Short".into(),
            name: "Matteo".into(),
            for_replies: true,
            ..Default::default()
        };
        let s = store.save_signature(&short).unwrap();
        let other = Signature {
            account: b,
            label: "Home".into(),
            for_new: true,
            ..Default::default()
        };
        store.save_signature(&other).unwrap();

        let all = store.signatures().unwrap();
        assert_eq!(all.len(), 3);
        let got = store.signature(w).unwrap().unwrap();
        assert_eq!(got.template, Template::Logo);
        assert_eq!(got.accent, Accent::Terracotta);
        assert_eq!(got.logo.unwrap().data, vec![9; 10]);
        // Short took replies from Work; the other account kept its own.
        assert!(got.for_new && !got.for_replies);
        assert!(store.signature(s).unwrap().unwrap().for_replies);
        assert!(all.iter().any(|x| x.account == b && x.for_new));

        let mut edited = store.signature(s).unwrap().unwrap();
        edited.for_new = true;
        edited.name = "Teo".into();
        store.save_signature(&edited).unwrap();
        assert!(!store.signature(w).unwrap().unwrap().for_new);
        assert_eq!(store.signature(s).unwrap().unwrap().name, "Teo");

        store.delete_signature(s).unwrap();
        assert_eq!(store.signatures().unwrap().len(), 2);
        // They go with their account.
        store.remove_account(a).unwrap();
        assert_eq!(store.signatures().unwrap().len(), 1);
    }

    #[test]
    fn calendars_keep_their_switches_and_only_busy_events() {
        use crate::calendar::RemoteCalendar;
        let mut store = Store::open_in_memory().unwrap();
        let source = store
            .add_calendar_source(
                "caldav",
                "iCloud",
                "https://cal/home/",
                "teo@icloud.com",
                None,
            )
            .unwrap();
        let cal = |url: &str, name: &str| RemoteCalendar {
            url: url.into(),
            name: name.into(),
            color: Some("#E0782F".into()),
            read_only: false,
        };
        store
            .set_calendars(
                source,
                &[
                    cal("https://cal/p/", "Personal"),
                    cal("https://cal/f/", "Family"),
                ],
            )
            .unwrap();
        let first = store.calendars().unwrap();
        assert_eq!(first.len(), 2);
        store.set_calendar_availability(first[1].id, false).unwrap();
        store
            .set_calendars(
                source,
                &[
                    cal("https://cal/p/", "Personal"),
                    cal("https://cal/f/", "Family 2"),
                ],
            )
            .unwrap();
        let again = store.calendars().unwrap();
        assert_eq!(again[1].name, "Family 2");
        assert!(!again[1].availability);

        let ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:1\r\nDTSTART:20261023T133000Z\r\n\
            DTEND:20261023T143000Z\r\nSUMMARY:Dentist\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:2\r\n\
            DTSTART:20261023T100000Z\r\nDTEND:20261023T110000Z\r\nSUMMARY:Free\r\nTRANSP:TRANSPARENT\r\n\
            END:VEVENT\r\nEND:VCALENDAR\r\n";
        let events = crate::invite::events(ics);
        store.set_calendar_events(again[0].id, &events).unwrap();
        store.set_calendar_events(again[1].id, &events).unwrap();
        let busy = store.busy(1_792_750_000, 1_792_770_000).unwrap();
        assert_eq!(busy.len(), 1);
        assert_eq!(
            (busy[0].summary.as_str(), busy[0].calendar.as_str()),
            ("Dentist", "Personal")
        );

        store.delete_calendar_source(source).unwrap();
        assert!(store.calendars().unwrap().is_empty());
        assert!(store.busy(0, i64::MAX / 2).unwrap().is_empty());
    }

    #[test]
    fn a_vault_notice_is_given_once() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.take_vault_notice("TRK1", "parcel", 1).unwrap());
        assert!(!store.take_vault_notice("TRK1", "parcel", 2).unwrap());
        assert!(store.take_vault_notice("TRK1", "due", 2).unwrap());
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
    fn unopened_newsletters_leave_nightly_when_turned_on() {
        use crate::pending::{
            archive_unopened_newsletters, ARCHIVE_UNOPENED_NEWSLETTERS, NEWSLETTERS_UNOPENED,
            UNOPENED_ARCHIVED,
        };
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
            .unwrap();
        let letter = |uid, at, seen| MessageSummary {
            from_email: "issue@forma.example".into(),
            list: ListInfo {
                newsletter: true,
                unsubscribe: "https://forma.example/u".into(),
                one_click: true,
                bulk: false,
                receipt: None,
            },
            ..msg(a, uid, at, seen)
        };
        let day = 24 * 60 * 60;
        let now = 100 * day;
        store
            .upsert_messages(&[
                letter(1, now - NEWSLETTERS_UNOPENED - day, false),
                letter(2, now - NEWSLETTERS_UNOPENED - day, true),
                letter(3, now - day, false),
            ])
            .unwrap();
        let store = Mutex::new(store);
        // Off unless turned on.
        assert_eq!(archive_unopened_newsletters(&store, a, now).unwrap(), 0);
        store
            .lock()
            .unwrap()
            .set_setting(ARCHIVE_UNOPENED_NEWSLETTERS, "on")
            .unwrap();
        assert_eq!(archive_unopened_newsletters(&store, a, now).unwrap(), 1);
        let mut s = store.lock().unwrap();
        assert_eq!(s.pending_changes(a).unwrap()[0].uid, 1);
        assert_eq!(s.setting(UNOPENED_ARCHIVED).unwrap().as_deref(), Some("1"));
        s.upsert_messages(&[letter(4, now - NEWSLETTERS_UNOPENED - day, false)])
            .unwrap();
        drop(s);
        // Once a day.
        assert_eq!(
            archive_unopened_newsletters(&store, a, now + 3600).unwrap(),
            0
        );
        assert_eq!(
            archive_unopened_newsletters(&store, a, now + day).unwrap(),
            1
        );
        let s = store.lock().unwrap();
        assert_eq!(s.setting(UNOPENED_ARCHIVED).unwrap().as_deref(), Some("2"));
        // Kept on this device: the sync space leaves it out.
        let tables = space_rows_of(&s);
        let keys: Vec<&str> = tables["setting"]
            .values()
            .filter_map(|r| r.v["key"].as_str())
            .collect();
        assert!(keys.contains(&ARCHIVE_UNOPENED_NEWSLETTERS));
        assert!(!keys.iter().any(|k| k.starts_with("nightly.")));
    }

    #[test]
    fn rules_travel_in_the_space_but_what_they_did_stays() {
        use crate::rules::{Action, Field, Op, Rule};
        let rule = |account, value: &str| Rule {
            id: 0,
            account,
            field: Field::Sender,
            op: Op::Contains,
            value: value.into(),
            action: Action::MoveTo("Clients".into()),
            enabled: true,
            last_run: None,
            matched: 0,
        };
        let mut mac = Store::open_in_memory().unwrap();
        let w = mac
            .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
            .unwrap();
        let mine = mac.save_rule(&rule(Some(w), "@acme.it")).unwrap();
        mac.save_rule(&rule(None, "@studio.it")).unwrap();
        mac.set_setting(&format!("rules.sorted.{}", w.0), "500")
            .unwrap();
        let before = format!("{:?}", space_rows_of(&mac)["rule"]);
        // What a rule did here doesn't change what the space carries.
        mac.rule_ran(mine, 3, 900).unwrap();
        let tables = space_rows_of(&mac);
        assert_eq!(format!("{:?}", tables["rule"]), before);
        assert!(!format!(
            "{:?}",
            tables.get("setting").map(|t| t.keys().collect::<Vec<_>>())
        )
        .contains("rules.sorted"));
        assert!(tables
            .get("setting")
            .into_iter()
            .flatten()
            .all(|(_, r)| !r.v["key"].as_str().unwrap().starts_with("rules.sorted")));

        let mut phone = Store::open_in_memory().unwrap();
        phone
            .add_account(&imap_account("Home", "teo@posta.it", "#E0782F"))
            .unwrap();
        carry(&mut mac, &mut phone);
        let work = phone
            .accounts()
            .unwrap()
            .into_iter()
            .find(|a| a.email == "matteo@studio.it")
            .unwrap()
            .id;
        let mut rules = phone.rules().unwrap();
        rules.sort_by_key(|r| r.account.is_none());
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].account, Some(work));
        assert_eq!(rules[1].account, None);
        assert_eq!(rules[0].matched, 0);
        // The phone's own runs survive the next round.
        phone.rule_ran(rules[0].id, 2, 1000).unwrap();
        mac.save_rule(&Rule {
            id: mine,
            ..rule(Some(w), "@acme.com")
        })
        .unwrap();
        carry(&mut mac, &mut phone);
        let r = phone
            .rules()
            .unwrap()
            .into_iter()
            .find(|r| r.account == Some(work))
            .unwrap();
        assert_eq!(
            (r.value.as_str(), r.matched, r.last_run),
            ("@acme.com", 2, Some(1000))
        );
    }

    #[test]
    fn a_calendar_source_keeps_why_it_could_not_be_read() {
        let mut store = Store::open_in_memory().unwrap();
        let id = store
            .add_calendar_source("caldav", "Work", "https://dav.example.com/", "a", None)
            .unwrap();
        store
            .set_calendars(
                id,
                &[crate::calendar::RemoteCalendar {
                    url: "https://dav.example.com/cal/".into(),
                    name: "Cal".into(),
                    color: None,
                    read_only: false,
                }],
            )
            .unwrap();
        let error = |s: &Store| {
            let source = &s.calendar_sources().unwrap()[0];
            (source.error.clone(), source.error_at)
        };
        assert_eq!(error(&store), (None, None));
        store
            .set_calendar_error(id, Some("not trusted"), 1000)
            .unwrap();
        assert_eq!(error(&store), (Some("not trusted".into()), Some(1000)));
        // Saying so never forgets what was read.
        assert_eq!(store.calendars().unwrap().len(), 1);
        store.set_calendar_error(id, None, 2000).unwrap();
        assert_eq!(error(&store), (None, None));
        store.set_calendar_error(id, Some("x"), 3000).unwrap();
        store.delete_calendar_source(id).unwrap();
        assert!(store.calendar_sources().unwrap().is_empty());
    }

    #[test]
    fn a_feed_keeps_how_often_it_asks_to_be_read() {
        let store = Store::open_in_memory().unwrap();
        let id = store
            .add_calendar_source("ics", "Holidays", "https://h/", "", None)
            .unwrap();
        let every = |s: &Store| s.calendar_sources().unwrap()[0].refresh;
        assert_eq!(every(&store), None);
        store.set_calendar_refresh(id, Some(3600)).unwrap();
        assert_eq!(every(&store), Some(3600));
        store.set_calendar_refresh(id, None).unwrap();
        assert_eq!(every(&store), None);
    }

    #[test]
    fn connected_calendars_travel_and_keep_what_was_read_here() {
        use crate::calendar::RemoteCalendar;
        let cal = |url: &str, name: &str| RemoteCalendar {
            url: url.into(),
            name: name.into(),
            color: None,
            read_only: false,
        };
        let mut mac = Store::open_in_memory().unwrap();
        let w = mac
            .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
            .unwrap();
        let icloud = mac
            .add_calendar_source(
                "caldav",
                "iCloud",
                "https://caldav.icloud.com/1/",
                "teo",
                None,
            )
            .unwrap();
        mac.set_calendars(icloud, &[cal("/home/", "Home"), cal("/work/", "Work")])
            .unwrap();
        let fm = mac
            .add_calendar_source("caldav", "Fastmail", "https://fm/", "", Some(w))
            .unwrap();
        mac.set_calendars(fm, &[cal("/fm/", "Personal")]).unwrap();
        mac.set_calendar_synced(icloud, 500).unwrap();
        let before = format!("{:?}", space_rows_of(&mac));
        // Reading a source again isn't a change to sync.
        mac.set_calendar_synced(icloud, 900).unwrap();
        assert_eq!(format!("{:?}", space_rows_of(&mac)), before);

        let mut phone = Store::open_in_memory().unwrap();
        phone
            .add_account(&imap_account("Home", "teo@posta.it", "#E0782F"))
            .unwrap();
        carry(&mut mac, &mut phone);
        let work = phone
            .accounts()
            .unwrap()
            .into_iter()
            .find(|a| a.email == "matteo@studio.it")
            .unwrap()
            .id;
        let sources = phone.calendar_sources().unwrap();
        assert_eq!(sources.len(), 2);
        let by_name = |n: &str| sources.iter().find(|s| s.name == n).unwrap();
        assert_eq!(by_name("iCloud").synced, None);
        assert_eq!(by_name("Fastmail").account, Some(work));
        let icloud_here = by_name("iCloud").id;
        assert_eq!(phone.calendars().unwrap().len(), 3);
        // What the phone read stays across the next round.
        let home = phone
            .calendars()
            .unwrap()
            .into_iter()
            .find(|c| c.url == "/home/")
            .unwrap()
            .id;
        phone
            .conn
            .execute(
                "INSERT INTO calendar_event (calendar, uid, start, end, all_day, floating, summary)
                 VALUES (?1, 'yoga', 10, 20, 0, 0, 'Yoga')",
                params![home],
            )
            .unwrap();
        phone.set_calendar_synced(icloud_here, 700).unwrap();
        // Meanwhile the Mac renamed one calendar and dropped Fastmail.
        mac.set_calendars(icloud, &[cal("/home/", "Casa"), cal("/work/", "Work")])
            .unwrap();
        mac.delete_calendar_source(fm).unwrap();
        carry(&mut mac, &mut phone);
        let sources = phone.calendar_sources().unwrap();
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].synced, Some(700));
        let mut names: Vec<String> = phone
            .calendars()
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        names.sort();
        assert_eq!(names, ["Casa", "Work"]);
        let events: i64 = phone
            .conn
            .query_row("SELECT COUNT(*) FROM calendar_event", [], |r| r.get(0))
            .unwrap();
        assert_eq!(events, 1);
    }

    #[test]
    fn a_calendar_source_removed_elsewhere_goes_with_its_cached_events() {
        let mut mac = Store::open_in_memory().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        let source = mac
            .add_calendar_source("ics", "Holidays", "https://h/", "", None)
            .unwrap();
        mac.set_calendars(
            source,
            &[crate::calendar::RemoteCalendar {
                url: "https://h/calendar".into(),
                name: "Holidays".into(),
                color: None,
                read_only: true,
            }],
        )
        .unwrap();
        carry(&mut mac, &mut store);
        let here = store.calendar_sources().unwrap()[0].id;
        let calendar = store.calendars().unwrap()[0].id;
        store
            .conn
            .execute(
                "INSERT INTO calendar_event (calendar, uid, start, end, all_day, floating, summary)
             VALUES (?1, 'holiday', 10, 20, 0, 0, 'Holiday')",
                params![calendar],
            )
            .unwrap();
        store.set_calendar_refresh(here, Some(3600)).unwrap();
        // A round that changes nothing leaves the local data alone.
        carry(&mut mac, &mut store);
        assert_eq!(store.calendar_sources().unwrap().len(), 1);
        mac.delete_calendar_source(source).unwrap();
        carry(&mut mac, &mut store);
        assert!(store.calendar_sources().unwrap().is_empty());
        assert!(store.calendars().unwrap().is_empty());
        for table in ["calendar_event", "calendar_refresh"] {
            let count: i64 = store
                .conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(count, 0, "{table}");
        }
        // Repeating it remains safe.
        carry(&mut mac, &mut store);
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
        let checks: Vec<(&str, String, Vec<&dyn rusqlite::ToSql>)> =
            vec![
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
            ("written to", NOTE_WRITTEN_TO_ONE.into(), vec![a, mailbox, n]),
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
        store
            .set_setting(
                crate::rules::NOT_NOW,
                &format!("{} rule-a\n{} rule-b", a.0, b.0),
            )
            .unwrap();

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
        assert_eq!(
            store.setting(crate::rules::NOT_NOW).unwrap().as_deref(),
            Some(format!("{} rule-b", b.0).as_str())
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
        store.set_thumb(a, "INBOX", 2, "photo.jpg", b"jpg").unwrap();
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
        assert!(store.thumb(a, "INBOX", 2, "photo.jpg").unwrap().is_none());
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

    fn asking(receipt_to: &str, return_path: &str) -> Body {
        Body {
            text: "Hi".into(),
            asks: crate::mdn::Asks {
                receipt_to: Some(receipt_to.into()),
                return_path: Some(return_path.into()),
                high_priority: true,
                original_recipient: None,
            },
            ..Body::default()
        }
    }

    #[test]
    fn read_receipts_are_offered_once_and_only_when_safe() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
            .unwrap();
        let mut m = msg(a, 1, 100, false);
        m.reply.recipients = "a@example.org".into();
        m.reply.message_id = "<one@example.org>".into();
        store
            .upsert_messages(&[m, msg(a, 2, 101, false), msg(a, 3, 102, false)])
            .unwrap();
        store
            .set_full_body(
                a,
                "INBOX",
                1,
                &asking("julia@example.org", "julia@example.org"),
            )
            .unwrap();
        // Asked for somewhere else than where the mail came back from.
        store
            .set_full_body(
                a,
                "INBOX",
                2,
                &asking("track@other.example", "julia@example.org"),
            )
            .unwrap();
        assert_eq!(
            store.receipt_offered(a, "INBOX", 1).unwrap().as_deref(),
            Some("julia@example.org")
        );
        assert_eq!(store.receipt_offered(a, "INBOX", 2).unwrap(), None);
        assert_eq!(store.receipt_offered(a, "INBOX", 3).unwrap(), None);
        assert!(store.message_asks(a, "INBOX", 1).unwrap().0.high_priority);
        assert!(!store.message_asks(a, "INBOX", 3).unwrap().0.high_priority);
        let (original, from) = store.receipt_original(a, "INBOX", 1).unwrap().unwrap();
        assert_eq!(original.message_id, "<one@example.org>");
        assert_eq!(from.as_deref(), Some("a@example.org"));

        // Sent: not offered again, even when the body is kept again.
        store
            .answer_receipt(a, "INBOX", 1, crate::mdn::Answer::Sent, false)
            .unwrap();
        store
            .set_full_body(
                a,
                "INBOX",
                1,
                &asking("julia@example.org", "julia@example.org"),
            )
            .unwrap();
        assert_eq!(store.receipt_offered(a, "INBOX", 1).unwrap(), None);
        assert_eq!(
            store.message_asks(a, "INBOX", 1).unwrap().1,
            crate::mdn::Answer::Sent
        );

        // "Never" for a sender covers that sender's other mail.
        store
            .set_full_body(
                a,
                "INBOX",
                3,
                &asking("julia@example.org", "julia@example.org"),
            )
            .unwrap();
        assert!(store.receipt_offered(a, "INBOX", 3).unwrap().is_some());
        store
            .answer_receipt(a, "INBOX", 2, crate::mdn::Answer::Declined, true)
            .unwrap();
        assert!(store.receipt_offered(a, "INBOX", 3).unwrap().is_some());
        store
            .answer_receipt(a, "INBOX", 3, crate::mdn::Answer::Declined, true)
            .unwrap();
        let mut again = msg(a, 4, 103, false);
        again.uid = 4;
        store.upsert_messages(&[again]).unwrap();
        store
            .set_full_body(
                a,
                "INBOX",
                4,
                &asking("Julia@Example.org", "julia@example.org"),
            )
            .unwrap();
        assert_eq!(store.receipt_offered(a, "INBOX", 4).unwrap(), None);

        // Never in spam.
        let mut junk = msg(a, 5, 104, false);
        junk.mailbox = "Junk".into();
        store.upsert_messages(&[junk]).unwrap();
        store
            .set_full_body(a, "Junk", 5, &asking("x@example.org", "x@example.org"))
            .unwrap();
        assert_eq!(store.receipt_offered(a, "Junk", 5).unwrap(), None);

        // Nor in the account's spam folder under another name, nor in the
        // trash.
        let mut odd = msg(a, 6, 105, false);
        odd.mailbox = "Werbung".into();
        let mut bin = msg(a, 7, 106, false);
        bin.mailbox = "Papierkorb".into();
        store.upsert_messages(&[odd, bin]).unwrap();
        for (mailbox, uid) in [("Werbung", 6), ("Papierkorb", 7)] {
            store
                .set_full_body(a, mailbox, uid, &asking("x@example.org", "x@example.org"))
                .unwrap();
            assert!(store.receipt_offered(a, mailbox, uid).unwrap().is_some());
        }
        store.set_junk_mailbox(a, Some("Werbung")).unwrap();
        store
            .conn
            .execute(
                "UPDATE message SET folder = 'trash' WHERE mailbox = 'Papierkorb'",
                [],
            )
            .unwrap();
        assert_eq!(store.receipt_offered(a, "Werbung", 6).unwrap(), None);
        assert_eq!(store.receipt_offered(a, "Papierkorb", 7).unwrap(), None);
    }

    #[test]
    fn a_read_receipt_in_the_outbox_is_taken_back_with_its_answer() {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
            .unwrap();
        store
            .upsert_messages(&[msg(a, 1, 100, false), msg(a, 2, 101, false)])
            .unwrap();
        for uid in [1, 2] {
            store
                .set_full_body(
                    a,
                    "INBOX",
                    uid,
                    &asking("julia@example.org", "julia@example.org"),
                )
                .unwrap();
        }
        // Put in the outbox, its first try failed: answered, so the band
        // doesn't ask again (a second receipt would go too).
        let first = queued_receipt(&store, a, 1).unwrap();
        assert_eq!(store.receipt_offered(a, "INBOX", 1).unwrap(), None);
        // A second answer (another tap, another window) queues nothing.
        assert_eq!(queued_receipt(&store, a, 1), None);
        assert_eq!(store.outbox(Some(a)).unwrap().len(), 1);
        // "Don't send" now takes it back out of the outbox.
        store
            .answer_receipt(a, "INBOX", 1, crate::mdn::Answer::Declined, false)
            .unwrap();
        assert_eq!(store.outgoing(first).unwrap(), None);
        assert_eq!(
            store.message_asks(a, "INBOX", 1).unwrap().1,
            crate::mdn::Answer::Declined
        );

        // Deleted from the Outbox: declined, and not offered again.
        let second = queued_receipt(&store, a, 2).unwrap();
        assert!(store.take_outgoing(second).unwrap().is_some());
        assert_eq!(
            store.message_asks(a, "INBOX", 2).unwrap().1,
            crate::mdn::Answer::Declined
        );
        assert_eq!(store.receipt_offered(a, "INBOX", 2).unwrap(), None);

        // One being sent right now can't be taken back.
        // (Answered as declined above: put back unanswered to try.)
        store
            .conn
            .execute("UPDATE message_asks SET receipt = 0 WHERE uid = 2", [])
            .unwrap();
        let third = queued_receipt(&store, a, 2).unwrap();
        assert!(store.claim_outgoing(third, "me", 200).unwrap());
        store
            .answer_receipt(a, "INBOX", 2, crate::mdn::Answer::Declined, false)
            .unwrap();
        assert!(store.outgoing(third).unwrap().is_some());
        // Another message of the outbox leaves no answer behind.
        store.release_outgoing(third, "me").unwrap();
        assert!(store.take_outgoing(third).unwrap().is_some());
        let other = queued(&store, a, None);
        assert!(store.take_outgoing(other).unwrap().is_some());
        assert_eq!(
            store.message_asks(a, "INBOX", 1).unwrap().1,
            crate::mdn::Answer::Declined
        );
    }

    #[test]
    fn contact_groups_keep_their_addresses_and_leave_a_mark_when_deleted() {
        use crate::contact_groups::ContactGroup;
        let store = Store::open_in_memory().unwrap();
        let uid = store
            .save_contact_group(
                &ContactGroup {
                    uid: String::new(),
                    name: " Book club ".into(),
                    addresses: vec![
                        "Luca <luca@example.org>, giulia@example.org".into(),
                        "nope".into(),
                    ],
                },
                100,
            )
            .unwrap();
        store
            .save_contact_group(
                &ContactGroup {
                    uid: String::new(),
                    name: "Accountants".into(),
                    addresses: vec!["studio@example.org".into()],
                },
                100,
            )
            .unwrap();
        let groups = store.contact_groups().unwrap();
        assert_eq!(
            groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(),
            ["Accountants", "Book club"]
        );
        assert_eq!(
            groups[1].addresses,
            ["Luca <luca@example.org>", "giulia@example.org"]
        );
        // Edited in place.
        store
            .save_contact_group(
                &ContactGroup {
                    uid: uid.clone(),
                    name: "Book club".into(),
                    addresses: vec!["marco@example.org".into()],
                },
                200,
            )
            .unwrap();
        assert_eq!(
            store.contact_groups().unwrap()[1].addresses,
            ["marco@example.org"]
        );
        store.delete_contact_group(&uid, 300).unwrap();
        assert_eq!(store.contact_groups().unwrap().len(), 1);
        let (deleted, at): (bool, i64) = store
            .conn
            .query_row(
                "SELECT deleted, updated_at FROM contact_group WHERE uid = ?1",
                params![uid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(deleted);
        assert_eq!(at, 300);
    }
}
