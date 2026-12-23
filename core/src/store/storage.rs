//! The room the database takes: what it holds, letting go of old bodies
//! and server finds, and giving space back to the disk.

use std::path::Path;

use rusqlite::params;

use super::migrate::beside;
use super::{Result, Store, StoreError, OUTSIDE_SYNC};
use crate::model::AccountId;

/// Bytes free for this user on the disk holding `dir`; None when the
/// system won't say.
pub(super) fn free_space(dir: &Path) -> Option<u64> {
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

impl Store {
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
pub(super) fn let_go_of_server_found(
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
pub(super) fn let_go_of_bodies(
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
