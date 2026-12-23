//! Read receipts others ask for, and the answers given.

use rusqlite::{params, OptionalExtension};

use super::{Result, Store};
use crate::model::{AccountId, Folder};

impl Store {
    /// What a kept message asks of its reader; nothing until its body is
    /// kept.
    pub fn message_asks(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
    ) -> Result<(crate::mdn::Asks, crate::mdn::Answer)> {
        Ok(self
            .conn
            .query_row(
                "SELECT receipt_to, return_path, original_recipient, high_priority, receipt
                   FROM message_asks WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                |r| {
                    Ok((
                        crate::mdn::Asks {
                            receipt_to: r.get(0)?,
                            return_path: r.get(1)?,
                            original_recipient: r.get(2)?,
                            high_priority: r.get(3)?,
                        },
                        crate::mdn::Answer::from_code(r.get(4)?),
                    ))
                },
            )
            .optional()?
            .unwrap_or_default())
    }

    /// Where a read receipt for a kept message would go, when the reader
    /// should offer one: asked for, safe to answer (it goes where the
    /// message came back from), not answered yet, not in spam, not from
    /// one of the account's own addresses, and not from a sender the
    /// account never sends them to.
    pub fn receipt_offered(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
    ) -> Result<Option<String>> {
        // Not in spam (by its name, or the account's own spam folder
        // whatever its name) nor in the trash.
        if crate::mdn::is_junk_mailbox(mailbox)
            || self
                .junk_mailbox(account)?
                .is_some_and(|junk| junk == mailbox)
        {
            return Ok(None);
        }
        let tag: Option<String> = self
            .conn
            .query_row(
                "SELECT folder FROM message WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                |r| r.get(0),
            )
            .optional()?;
        if tag.as_deref() == Some("trash") {
            return Ok(None);
        }
        let (asks, answer) = self.message_asks(account, mailbox, uid)?;
        if answer != crate::mdn::Answer::Unanswered {
            return Ok(None);
        }
        let Some(to) = asks.receipt_offered().map(str::to_owned) else {
            return Ok(None);
        };
        if matches!(
            self.folder_of(account, mailbox, uid)?,
            Some(Folder::Sent | Folder::Drafts)
        ) {
            return Ok(None);
        }
        let own = self.own_addresses(account)?;
        if own.iter().any(|o| o.eq_ignore_ascii_case(&to)) {
            return Ok(None);
        }
        let never: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM receipt_never WHERE account = ?1 AND email = ?2)",
            params![account.0, to],
            |r| r.get(0),
        )?;
        Ok((!never).then_some(to))
    }

    /// Keeps the person's answer to a read receipt: sent, or not; with
    /// [never], the account never offers one to that address again. Not
    /// sent takes a receipt already put in the outbox back out of it,
    /// unless it is going right now.
    pub fn answer_receipt(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        answer: crate::mdn::Answer,
        never: bool,
    ) -> Result<()> {
        self.keep_receipt_answer(account, mailbox, uid, answer, None, never)
    }

    fn keep_receipt_answer(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        answer: crate::mdn::Answer,
        queued: Option<&str>,
        never: bool,
    ) -> Result<()> {
        let (asks, _) = self.message_asks(account, mailbox, uid)?;
        if answer != crate::mdn::Answer::Sent {
            let waiting: Option<String> = self
                .conn
                .query_row(
                    "SELECT receipt_id FROM message_asks
                      WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                    params![account.0, mailbox, uid],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            if let Some(message_id) = waiting {
                self.conn.execute(
                    "DELETE FROM outbox WHERE account = ?1 AND message_id = ?2
                        AND state IN ('queued', 'refused', 'unknown')",
                    params![account.0, message_id],
                )?;
            }
        }
        self.conn.execute(
            "UPDATE message_asks SET receipt = ?4, receipt_id = ?5
              WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            params![account.0, mailbox, uid, answer.code(), queued],
        )?;
        if let (true, Some(to)) = (never, asks.receipt_to) {
            self.conn.execute(
                "INSERT OR IGNORE INTO receipt_never (account, email) VALUES (?1, ?2)",
                params![account.0, to.to_lowercase()],
            )?;
        }
        Ok(())
    }

    /// The message a read receipt answers, and the account's address it
    /// was written to (the receipt goes from it).
    pub fn receipt_original(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
    ) -> Result<Option<(crate::mdn::Original, Option<String>)>> {
        let (asks, _) = self.message_asks(account, mailbox, uid)?;
        let row = self
            .conn
            .query_row(
                "SELECT subject, message_id, refs FROM message
                  WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((subject, message_id, refs)) = row else {
            return Ok(None);
        };
        let own = self.own_addresses(account)?;
        let to = crate::groups::written_to(&own, &self.recipients(account, mailbox, uid)?)
            .map(str::to_owned);
        Ok(Some((
            crate::mdn::Original {
                subject,
                message_id,
                references: refs.split_whitespace().map(str::to_owned).collect(),
                original_recipient: asks.original_recipient,
            },
            to,
        )))
    }
}
