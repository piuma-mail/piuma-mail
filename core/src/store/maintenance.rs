//! Work on many rows, done a step at a time in the background: what an
//! update queued, and accounts being removed.

use rusqlite::params;

use super::accounts::{forget_account_settings, unsent_in};
use super::correspondents::{note_seen, Seen, NOTE_WRITTEN_TO_ONE};
use super::newsletters::{list_mailto, NOTE_LIST_MAILTO};
use super::storage::{let_go_of_bodies, let_go_of_server_found};
use super::{Result, Store, KEEP_SERVER_FOUND_DAYS};
use crate::model::AccountId;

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

/// The background jobs of `maintenance` this version does, besides
/// `clear:<account>` (see [`Store::maintain`]).
const KNOWN_JOBS: &str =
    "('clean_previews', 'written_to', 'list_mailto', 'evict', 'correspondents')";

/// Rows of `message` one step of a background job looks at.
const MAINTENANCE_ROWS: i64 = 5_000;

/// Messages of a removed account deleted per step, each in its own short
/// write, so a sync or a tap never waits long behind a removal.
pub(super) const REMOVAL_ROWS: i64 = 500;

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

impl Store {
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
}
