//! The lists: the unified folders, one account's folder, and their
//! messages gathered in conversations.

use rusqlite::{params, OptionalExtension};

use super::messages::row_to_summary;
use super::{Result, RowKey, Store};
use crate::groups::Within;
use crate::model::{AccountId, Folder, ListFilter, ListOrder, MessageSummary, Section};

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

/// Rows after an anchor `?5`/`?6`/`?7` (received_at, account, uid) in the
/// order of the unified lists: newest first, then by account, then the
/// highest uid first. The range on `received_at` keeps it on the index.
const AFTER_ANCHOR: &str = " AND m.received_at <= ?5
    AND (m.received_at < ?5 OR m.account > ?6 OR (m.account = ?6 AND m.uid < ?7))";

impl Store {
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
pub(super) const NEWEST_IN_THREAD: &str = "NOT EXISTS (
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
