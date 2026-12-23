//! The Vault's cards: parcels, bills, tickets and the rest, as read from
//! the mail.

use rusqlite::{params, OptionalExtension};

use super::messages::row_to_summary;
use super::{Body, Result, Store};
use crate::model::{AccountId, Folder, MessageSummary};

/// How far back the Vault looks, in seconds: older mail makes no cards.
/// A year, so past trips and what is still under warranty stay.
pub const VAULT_SPAN: i64 = 366 * 86_400;

/// SQL for whether the message of the row is one kept in the Vault
/// whatever it says: older versions had a "move to Vault".
const PINNED: &str = "(message_id <> '' AND message_id IN (SELECT message_id FROM vault_pin))";

fn set_vault_checked(
    tx: &rusqlite::Transaction,
    account: AccountId,
    mailbox: &str,
    uid: u32,
) -> Result<()> {
    tx.execute(
        "UPDATE message SET vault_checked = 1 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
        params![account.0, mailbox, uid],
    )?;
    Ok(())
}

/// Reads the Vault card a message makes from its body, and keeps it (or
/// forgets the one it made before).
pub(super) fn file_card(
    tx: &rusqlite::Transaction,
    account: AccountId,
    mailbox: &str,
    uid: u32,
    body: &Body,
) -> Result<()> {
    // Off, the message stays unchecked: turned on, the Vault reads it.
    if !crate::features::on(tx, crate::features::VAULT)? {
        return Ok(());
    }
    let Some((subject, from_name, message_id, received_at, folder, newsletter, pinned)) = tx
        .query_row(
            &format!(
                "SELECT subject, from_name, message_id, received_at, folder, newsletter, {PINNED}
                 FROM message WHERE account = ?1 AND mailbox = ?2 AND uid = ?3"
            ),
            params![account.0, mailbox, uid],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, bool>(5)?,
                    r.get::<_, bool>(6)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(());
    };
    let html = body.html.as_deref();
    let worth = !newsletter
        && !["sent", "drafts"].contains(&folder.as_str())
        && (crate::vault::candidate(&subject) || html.is_some_and(crate::vault::has_markup));
    // Without a Message-ID, the message's place is what names it.
    let id = if message_id.is_empty() {
        format!("{}/{mailbox}/{uid}", account.0)
    } else {
        message_id
    };
    let src = crate::vault::Source {
        subject: &subject,
        from_name: &from_name,
        message_id: &id,
        received_at,
        text: &body.text,
        html,
        attachments: &body.attachments,
    };
    // A message the Vault can't read gets no card, and is checked all the
    // same: it isn't read again at every sync.
    let card = crate::guard::shielded(
        "vault card",
        || None,
        || {
            if pinned && folder != "drafts" {
                Some(crate::vault::extract_kept(&src))
            } else if worth {
                crate::vault::extract(&src)
            } else {
                None
            }
        },
    );
    match card {
        Some(card) => {
            tx.execute(
                "INSERT OR REPLACE INTO vault_card (account, mailbox, uid, key, data)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    account.0,
                    mailbox,
                    uid,
                    card.key,
                    serde_json::to_string(&card).unwrap_or_default()
                ],
            )?;
        }
        None => {
            tx.execute(
                "DELETE FROM vault_card WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
            )?;
        }
    }
    set_vault_checked(tx, account, mailbox, uid)
}

impl Store {
    /// Marks a Vault notice given; false when it already was.
    pub fn take_vault_notice(&self, key: &str, tag: &str, at: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "INSERT OR IGNORE INTO vault_notice (key, tag, at) VALUES (?1, ?2, ?3)",
            params![key, tag, at],
        )? == 1)
    }

    /// Looks at up to `limit` messages of a mailbox not looked at for the
    /// Vault yet, newest first: those whose body is here make their card
    /// now. Returns the ones worth fetching the body of.
    pub fn vault_unchecked(
        &self,
        account: AccountId,
        mailbox: &str,
        now: i64,
        limit: u32,
    ) -> Result<Vec<u32>> {
        if !crate::features::on(&self.conn, crate::features::VAULT)? {
            return Ok(Vec::new());
        }
        let tx = self.conn.unchecked_transaction()?;
        // Too old, or mail that never makes a card: nothing to look at.
        tx.execute(
            &format!(
                "UPDATE message SET vault_checked = 1
             WHERE account = ?1 AND mailbox = ?2 AND vault_checked = 0
               AND (received_at < ?3 OR folder IN ('sent', 'drafts', 'newsletters'))
               AND NOT {PINNED}",
            ),
            params![account.0, mailbox, now - VAULT_SPAN],
        )?;
        let rows: Vec<(u32, String, bool, bool)> = {
            let mut stmt = tx.prepare(&format!(
                "SELECT m.uid, m.subject, EXISTS (
                     SELECT 1 FROM message_body b WHERE b.account = m.account
                         AND b.mailbox = m.mailbox AND b.uid = m.uid AND b.format > 0),
                     {PINNED}
                 FROM message m
                 WHERE m.account = ?1 AND m.mailbox = ?2 AND m.vault_checked = 0
                 ORDER BY m.received_at DESC LIMIT ?3"
            ))?;
            let rows = stmt.query_map(params![account.0, mailbox, limit], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let mut wanted = Vec::new();
        for (uid, subject, cached, pinned) in rows {
            if cached {
                let body = self.full_body(account, mailbox, uid)?.unwrap_or_default();
                file_card(&tx, account, mailbox, uid, &body)?;
            } else if pinned || crate::vault::candidate(&subject) {
                wanted.push(uid);
            } else {
                // HTML with schema.org data is only seen once the body is
                // here: when it is opened, or fetched for another reason.
                set_vault_checked(&tx, account, mailbox, uid)?;
            }
        }
        tx.commit()?;
        Ok(wanted)
    }

    /// Keeps a message in the Vault as older versions' "Move to Vault"
    /// did: it makes a card wherever it goes, read again now if its body
    /// is here. One without a Message-ID can't be followed into another
    /// folder; returns whether it was pinned.
    #[cfg(test)]
    pub(super) fn pin_to_vault(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        now: i64,
    ) -> Result<bool> {
        let tx = self.conn.unchecked_transaction()?;
        let id: Option<String> = tx
            .query_row(
                "SELECT message_id FROM message WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                |r| r.get(0),
            )
            .optional()?;
        let Some(id) = id.filter(|id| !id.is_empty()) else {
            return Ok(false);
        };
        tx.execute(
            "INSERT OR IGNORE INTO vault_pin (message_id, pinned_at) VALUES (?1, ?2)",
            params![id, now],
        )?;
        if let Some(body) = self.full_body(account, mailbox, uid)? {
            file_card(&tx, account, mailbox, uid, &body)?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// Marks messages looked at for the Vault without a card, as when
    /// their body is too big to fetch for it.
    pub fn skip_vault(&self, account: AccountId, mailbox: &str, uids: &[u32]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for uid in uids {
            set_vault_checked(&tx, account, mailbox, *uid)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The Vault's cards from mail received since `since`, of every
    /// account (or one), newest first, one per key (the newest email
    /// about a parcel says where it is), with the list each email is in.
    pub fn vault_cards(
        &self,
        account: Option<AccountId>,
        since: i64,
    ) -> Result<Vec<(MessageSummary, Option<Folder>, crate::vault::Card)>> {
        if !crate::features::on(&self.conn, crate::features::VAULT)? {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT m.account, m.mailbox, m.uid, m.from_name, m.from_email, m.subject, m.preview,
                    m.received_at, m.flags, m.message_id, m.refs, m.reply_to, m.to_list,
                    c.data, p.key IS NOT NULL, m.folder
             FROM vault_card c
             JOIN message m USING (account, mailbox, uid)
             LEFT JOIN vault_paid p ON p.key = c.key
             WHERE m.hidden = 0 AND m.received_at >= ?1 AND (?2 IS NULL OR m.account = ?2)
             ORDER BY m.received_at DESC, m.account, m.uid DESC",
        )?;
        let rows = stmt.query_map(params![since, account.map(|a| a.0)], |r| {
            Ok((
                row_to_summary(r)?,
                r.get::<_, String>(13)?,
                r.get::<_, bool>(14)?,
                Folder::from_tag(&r.get::<_, String>(15)?),
            ))
        })?;
        let mut read = Vec::new();
        for row in rows {
            let (m, data, marked, folder) = row?;
            let Ok(card) = serde_json::from_str::<crate::vault::Card>(&data) else {
                continue;
            };
            read.push((m, folder, card, marked));
        }
        // A charge that failed is settled once the same sender sends a
        // receipt after it.
        let mut receipts: std::collections::HashMap<String, i64> = Default::default();
        for (m, _, card, _) in &read {
            if card.kind == crate::vault::Kind::Bill && card.paid && card.status.is_empty() {
                let at = receipts
                    .entry(m.from_name.trim().to_lowercase())
                    .or_default();
                *at = (*at).max(m.received_at);
            }
        }
        // One card per key, the newest; older emails about it add what
        // the newest leaves out (an order's total, its return window) and
        // the day it began.
        let mut seen: std::collections::HashMap<String, usize> = Default::default();
        let mut cards: Vec<(MessageSummary, Option<Folder>, crate::vault::Card)> = Vec::new();
        for (m, folder, mut card, marked) in read {
            if let Some(&at) = seen.get(&card.key) {
                let kept = &mut cards[at].2;
                if kept.amount.is_none() && card.amount.is_some() {
                    kept.amount = card.amount;
                    kept.currency = card.currency;
                }
                if kept.return_days == 0 {
                    kept.return_days = card.return_days;
                }
                kept.first = crate::vault::Day::local(m.received_at, 0).to_string();
                continue;
            }
            seen.insert(card.key.clone(), cards.len());
            card.first = crate::vault::Day::local(m.received_at, 0).to_string();
            card.paid |= marked;
            if card.status == "failed"
                && receipts
                    .get(&m.from_name.trim().to_lowercase())
                    .is_some_and(|&at| at > m.received_at)
            {
                card.paid = true;
            }
            // Cards made before a receipt read as paid follow at once.
            if card.kind == crate::vault::Kind::Bill && !card.paid {
                card.paid = crate::vault::says_paid(&m.subject, "");
            }
            crate::vault::mend(&mut card);
            cards.push((m, folder, card));
        }
        Ok(cards)
    }

    /// Marks a bill paid, or not, by its card key.
    pub fn set_paid(&self, key: &str, paid: bool, now: i64) -> Result<()> {
        if paid {
            self.conn.execute(
                "INSERT OR REPLACE INTO vault_paid (key, paid_at) VALUES (?1, ?2)",
                params![key, now],
            )?;
        } else {
            self.conn
                .execute("DELETE FROM vault_paid WHERE key = ?1", params![key])?;
        }
        Ok(())
    }

    /// Whether a bill card key is marked paid.
    pub fn is_paid(&self, key: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM vault_paid WHERE key = ?1)",
            params![key],
            |r| r.get(0),
        )?)
    }
}
