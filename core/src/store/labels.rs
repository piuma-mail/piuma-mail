//! Labels, and the messages that carry them.

use std::collections::HashSet;

use rusqlite::{params, OptionalExtension};

use super::messages::row_to_summary;
use super::{Result, Store};
use crate::label::Label;
use crate::model::{AccountId, MessageSummary};
use crate::pending::Change;

/// Keeps a message's labels, for a message that is here.
const LABELS_KEEP: &str = "INSERT INTO message_labels (account, mailbox, uid, labels)
     SELECT ?1, ?2, ?3, ?4 FROM message WHERE account = ?1 AND mailbox = ?2 AND uid = ?3
     ON CONFLICT (account, mailbox, uid) DO UPDATE SET labels = excluded.labels";

/// A message without labels has no row.
const LABELS_DROP: &str =
    "DELETE FROM message_labels WHERE account = ?1 AND mailbox = ?2 AND uid = ?3";

/// The messages with the label `?1`, outside the trash (see
/// [`Store::labelled_page`]): the labelled rows first, then each one's
/// message, so the walk is as long as the labels, not the mailbox.
pub(super) const LABELLED: &str =
    "FROM message_labels ml CROSS JOIN message m USING (account, mailbox, uid)
     WHERE m.hidden = 0 AND m.folder <> 'trash'
       AND instr(' ' || ml.labels || ' ', ' ' || ?1 || ' ') > 0
       AND m.account NOT IN (SELECT account FROM account_removal)";

impl Store {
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
}
