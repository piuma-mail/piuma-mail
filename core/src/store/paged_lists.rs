//! Lists that gather messages from every folder (Starred, Waiting,
//! Snoozed), counted and read a page at a time by SQLite.
//!
//! With every account shown, copies of one message in several accounts are
//! one row, as [`super::conversations`] does for the unified folders. That
//! is decided in the query, before LIMIT, so pages never overlap and the
//! count is the number of rows the pages hold.

use rusqlite::params;
use rusqlite::types::FromSql;

use super::messages::row_to_summary;
use super::{Result, Store};
use crate::model::{AccountId, MessageSummary};

/// Leaves out the messages of an account being removed, as
/// [`super::LIVE`] does for the other lists.
pub(super) const STAYING: &str = " AND {m}.account NOT IN (SELECT account FROM account_removal)";

/// One such list. In its SQL `{m}` stands for the message looked at, and
/// `?1` is the account shown, or NULL for every account.
pub(super) struct PagedList {
    /// What a message must be to be listed.
    pub rows: String,
    /// The list's order, for ORDER BY.
    pub order: &'static str,
    /// The same order as a row of values, the smallest first.
    pub rank: &'static str,
}

fn of(sql: &str, alias: &str) -> String {
    sql.replace("{m}", alias)
}

impl PagedList {
    /// FROM and WHERE of the list, every copy a row of its own.
    fn every_copy(&self) -> String {
        format!(
            "FROM message m WHERE {} AND (?1 IS NULL OR m.account = ?1)",
            of(&self.rows, "m")
        )
    }

    /// FROM and WHERE of the list as shown: of a message listed in several
    /// accounts only the first copy in the list's order is left.
    fn as_shown(&self, account: Option<AccountId>) -> String {
        let every = self.every_copy();
        if account.is_some() {
            return every;
        }
        // The copies are found by their Message-ID: left to itself SQLite may
        // go through the whole folder again for each message instead.
        let copy = of(&self.rows, "d");
        let (theirs, ours) = (of(self.rank, "d"), of(self.rank, "m"));
        format!(
            "{every} AND (m.message_id = ''
                OR NOT EXISTS (SELECT 1 FROM message d INDEXED BY message_cross_account
                    WHERE d.message_id = m.message_id AND d.account <> m.account AND {copy})
                OR NOT EXISTS (SELECT 1 FROM message d INDEXED BY message_cross_account
                    WHERE d.message_id = m.message_id AND {copy} AND ({theirs}) < ({ours})))"
        )
    }

    pub(super) fn count_sql(&self, account: Option<AccountId>) -> String {
        format!("SELECT COUNT(*) {}", self.as_shown(account))
    }

    /// The page's rows; `?2` is its limit and `?3` its offset.
    pub(super) fn page_sql(&self, account: Option<AccountId>, extra: &str) -> String {
        self.select(extra, &self.as_shown(account)) + " LIMIT ?2 OFFSET ?3"
    }

    fn select(&self, extra: &str, from: &str) -> String {
        format!(
            "SELECT m.account, m.mailbox, m.uid, m.from_name, m.from_email, m.subject, m.preview,
                    m.received_at, m.flags, m.message_id, m.refs, m.reply_to, m.to_list, {}
             {from} ORDER BY {}",
            of(extra, "m"),
            of(self.order, "m")
        )
    }

    /// Every message of the list, copies in other accounts included, each
    /// with the column `extra`.
    pub(super) fn all<E: FromSql>(
        &self,
        store: &Store,
        account: Option<AccountId>,
        extra: &str,
    ) -> Result<Vec<(MessageSummary, E)>> {
        let mut stmt = store
            .conn
            .prepare(&self.select(extra, &self.every_copy()))?;
        let rows = stmt.query_map(params![account.map(|a| a.0)], with_extra)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Rows `offset..offset + limit` of the list, each with the column
    /// `extra`. A row that stands for copies in several accounts is
    /// followed by the others, which are no rows of their own.
    pub(super) fn page<E: FromSql>(
        &self,
        store: &Store,
        account: Option<AccountId>,
        extra: &str,
        offset: u32,
        limit: u32,
    ) -> Result<Vec<(MessageSummary, E)>> {
        let mut stmt = store.conn.prepare(&self.page_sql(account, extra))?;
        let rows = stmt
            .query_map(params![account.map(|a| a.0), limit, offset], with_extra)?
            .collect::<rusqlite::Result<Vec<(MessageSummary, E)>>>()?;
        if account.is_some() {
            return Ok(rows);
        }
        let mut copies = store.conn.prepare(&self.select(
            extra,
            &format!("{} AND m.message_id = ?2", self.every_copy()),
        ))?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let (first, id) = (row.0.account, row.0.reply.message_id.clone());
            let place = (first, row.0.mailbox.clone(), row.0.uid);
            out.push(row);
            if id.is_empty() {
                continue;
            }
            let others = copies
                .query_map(params![None::<i64>, id], with_extra)?
                .collect::<rusqlite::Result<Vec<(MessageSummary, E)>>>()?;
            // Copies in one account only are rows of their own.
            if others.iter().any(|(m, _)| m.account != first) {
                out.extend(others.into_iter().filter(|(m, _)| {
                    (m.account, &m.mailbox, m.uid) != (place.0, &place.1, place.2)
                }));
            }
        }
        Ok(out)
    }

    /// How many rows [`Self::page`] goes through.
    pub(super) fn count(&self, store: &Store, account: Option<AccountId>) -> Result<u32> {
        let sql = self.count_sql(account);
        store.cached_count(format!("{sql}|{account:?}"), || {
            Ok(store
                .conn
                .query_row(&sql, params![account.map(|a| a.0)], |r| r.get(0))?)
        })
    }
}

fn with_extra<E: FromSql>(r: &rusqlite::Row<'_>) -> rusqlite::Result<(MessageSummary, E)> {
    Ok((row_to_summary(r)?, r.get(13)?))
}
