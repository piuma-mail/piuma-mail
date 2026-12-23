//! The queue of changes waiting for the server, and the messages hidden
//! while theirs waits.

use rusqlite::{params, OptionalExtension};

use super::{Result, Store};
use crate::model::AccountId;
use crate::pending::{
    Change, Pending, Refusal, GIVE_UP_AFTER, HIDING, MAX_ATTEMPTS, REFUSED_ATTEMPTS,
};

/// What `hidden` goes back to when an action is undone or given up.
const SHOWN: &str = "CASE WHEN EXISTS (SELECT 1 FROM server_found f
    WHERE f.account = message.account AND f.mailbox = message.mailbox AND f.uid = message.uid)
    THEN 2 ELSE 0 END";

impl Store {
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
}
