//! Newsletters: how to leave each list, and their own list of mail.

use rusqlite::params;

use super::messages::row_to_summary;
use super::senders::inbox_zone;
use super::{Result, Store};
use crate::model::{AccountId, ListInfo, MessageSummary};

/// Keeps an address a list takes leave requests at.
pub(super) const NOTE_LIST_MAILTO: &str = "INSERT OR IGNORE INTO list_mailto (email) VALUES (?1)";

/// The address of a `mailto:` unsubscribe link, in lower case; None for
/// any other link.
pub(super) fn list_mailto(unsubscribe: &str) -> Option<String> {
    // Anywhere in the value, as kept by older versions too: `<mailto:…>`.
    let at = unsubscribe.to_ascii_lowercase().find("mailto:")?;
    let link: String = unsubscribe[at + "mailto:".len()..]
        .chars()
        .take_while(|c| !matches!(c, '<' | '>' | ',' | '"') && !c.is_whitespace())
        .collect();
    crate::newsletter::mailto(&format!("mailto:{link}")).map(|m| m.to.trim().to_lowercase())
}

impl Store {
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
}
