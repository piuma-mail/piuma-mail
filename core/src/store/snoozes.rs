//! Mail put off until later, mail waiting for a reply, and the reminders
//! about it.

use std::collections::HashMap;

use rusqlite::{params, OptionalExtension};

use super::messages::row_to_summary;
use super::{Result, Store};
use crate::automation::machine_address;
use crate::model::{AccountId, MessageSummary};

/// SQL for a snoozed message `m` (its `snooze` row `s`) waiting for a
/// reply that came: a message in its thread from someone else, newer than
/// the snooze, outside Snoozed, Sent and Drafts.
const REPLIED: &str = "(s.unless_reply IS NOT NULL AND EXISTS (
    SELECT 1 FROM message r
    WHERE r.account = m.account AND r.thread = m.thread AND r.received_at > s.unless_reply
      AND r.folder NOT IN ('snoozed', 'sent', 'drafts')
      AND lower(r.from_email) NOT IN (SELECT lower(email) FROM account WHERE id = m.account)))";

impl Store {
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
}

/// The thread a message belongs to: the thread of the first message it
/// refers to that is already stored, else the first id it refers to (the
/// start of the thread), else its own id.
/// How far back Waiting looks in Sent.
pub const WAITING_DAYS: i64 = 30;

/// Whether sent text only closes a conversation ("Thanks!", "Ok, great"):
/// a few words, all of them thanks or agreement.
pub(super) fn closer(preview: &str) -> bool {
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
pub(super) fn forwarded(subject: &str) -> bool {
    let s = subject.trim_start().to_lowercase();
    ["fwd:", "fw:", "i:", "inoltro:", "tr:", "wg:", "rv:", "enc:"]
        .iter()
        .any(|p| s.starts_with(p))
}
