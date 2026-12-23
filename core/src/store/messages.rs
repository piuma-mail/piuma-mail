//! Messages as the sync brings them: kept, flagged, removed, and what is
//! known of each one.

use std::collections::{HashMap, HashSet};

use rusqlite::{params, OptionalExtension};

use super::correspondents::{note_correspondents, NOTE_WRITTEN_TO_ONE};
use super::newsletters::{list_mailto, NOTE_LIST_MAILTO};
use super::senders::inbox_zone;
use super::{Result, Store};
use crate::model::{AccountId, Flags, Folder, ListInfo, MessageSummary, ReplyInfo};

/// `message.hidden` of a message a server search brought from outside
/// what the sync covers (older than the oldest synced message of its
/// folder, or past the folders and pages the sync reads): searches find
/// it and it opens with its conversation, but folder lists, counts and
/// suggestions leave it out, so old mail doesn't turn up in the Inbox.
/// Once the sync comes down to it, it is ordinary mail (hidden 0) and
/// leaves `server_found`. 1 is an action waiting to be undone.
pub const OUTSIDE_SYNC: u8 = 2;

impl Store {
    /// Inserts or updates messages in a single transaction.
    pub fn upsert_messages(&mut self, messages: &[MessageSummary]) -> Result<()> {
        let mut own: HashMap<AccountId, Vec<String>> = HashMap::new();
        for m in messages {
            if bare_reply(m).is_some() && !own.contains_key(&m.account) {
                own.insert(m.account, self.own_addresses(m.account)?);
            }
        }
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(&format!(
                "INSERT INTO message (account, mailbox, uid, from_name, from_email, subject, preview,
                                      received_at, flags, message_id, refs, reply_to, to_list,
                                      thread, newsletter, unsubscribe, one_click, list_checked,
                                      folder, recipients, bulk, envelope)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                         ?17, 1,
                         CASE WHEN ?2 = 'INBOX' THEN {} ELSE COALESCE(
                             (SELECT role FROM folder_role WHERE account = ?1 AND mailbox = ?2),
                             '') END, ?18, ?19, ?20)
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
            }
        }
        // The people this mail knows, for the suggestions as an address
        // is typed: as much work as the mail that came.
        while note_correspondents(&tx)? {}
        tx.commit()?;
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
                    })
                },
            )
            .optional()?
            .unwrap_or_default())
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
}

/// How far back a reply without References looks for its conversation.
pub(super) const SUBJECT_THREAD_DAYS: i64 = 60;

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

pub(super) fn row_to_summary(r: &rusqlite::Row<'_>) -> rusqlite::Result<MessageSummary> {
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
