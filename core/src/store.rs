//! Local database (SQLite): the cache the app opens from instantly.
//!
//! Here are the connection, how it is opened and what every part shares;
//! each area of the store is a module of its own under `store/`.

use std::collections::HashMap;
use std::path::Path;

use rusqlite::Connection;

use crate::automation::{machine_address, no_reply_address};
use migrate::{back_up, update_cut_short, BACKUP_UPDATED_TO};
use schema::MIGRATIONS;
use senders::DomainTally;
use snoozes::{closer, forwarded, not_a_question};

mod accounts;
mod address_books;
mod address_groups;
mod bodies;
mod calendars;
mod changes;
mod conversations;
mod correspondents;
mod folders;
mod labels;
mod mailbox;
mod maintenance;
mod messages;
mod migrate;
mod newsletters;
mod outgoing;
mod paged_lists;
mod receipts;
mod schema;
mod searches;
mod senders;
mod server_found;
mod settings;
mod signatures;
mod snoozes;
mod space_rows;
mod storage;
mod vault_cards;

#[cfg(test)]
mod tests;

pub use accounts::Unsent;
pub use address_books::AddressBook;
pub use bodies::{Attachment, Body, InlineImage};
pub use calendars::{Busy, CalendarRow, CalendarSource};
pub use conversations::Conversation;
pub(crate) use conversations::{LIVE, PEOPLE};
pub use correspondents::{Person, Suggestion};
pub use folders::{AccountFolder, MailboxState};
pub use mailbox::{ListSettings, Quota, RoleChoice, SwipeAction};
pub use maintenance::Restored;
pub use messages::OUTSIDE_SYNC;
pub use migrate::UPDATE_BACKUP_DAYS;
pub use outgoing::WaitingDraft;
pub use searches::{Found, Hit, SavedSearch, RECENT_SEARCHES_KEPT};
pub use senders::{SenderAddress, SenderWarning, TrustedSender, WarningKind};
pub use settings::PrivacyCounts;
pub use signatures::MessageTemplate;
pub use snoozes::WAITING_DAYS;
pub use space_rows::{Applied, Held, SecretIn};
pub use storage::{AccountStorage, Storage, KEEP_BODIES_DAYS, KEEP_SERVER_FOUND_DAYS};
pub use vault_cards::VAULT_SPAN;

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

/// What [`Store::open_file`] did before the database was ready.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Opened {
    /// The schema was updated.
    pub migrated: bool,
    /// A copy of the database as it was before the update was kept next
    /// to it (`<name>.before-update`).
    pub backed_up: bool,
}

/// The functions the SQL here calls: [`machine_address`],
/// [`no_reply_address`], [`crate::automation::content`], [`forwarded`],
/// [`closer`] and [`not_a_question`].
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
    })?;
    conn.create_scalar_function("closer", 1, flags, |ctx| {
        Ok(closer(&ctx.get::<String>(0).unwrap_or_default()))
    })?;
    conn.create_scalar_function("not_a_question", 1, flags, |ctx| {
        Ok(not_a_question(&ctx.get::<String>(0).unwrap_or_default()))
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

    /// Runs SQL on the database, for tests that need to stage a failure.
    #[doc(hidden)]
    pub fn execute_for_tests(&self, sql: &str) -> Result<()> {
        self.conn.execute_batch(sql)?;
        Ok(())
    }

    /// Runs `f`'s writes in one transaction: all of them are kept, or,
    /// when it fails, none. `f` must not call what opens a transaction of
    /// its own (SQLite refuses one inside another).
    pub fn all_or_nothing<T, E: From<StoreError>>(
        &self,
        f: impl FnOnce(&Self) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(StoreError::from)?;
        let done = f(self)?;
        tx.commit().map_err(StoreError::from)?;
        Ok(done)
    }
}
