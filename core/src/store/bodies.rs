//! Bodies, their pictures and attachments, and the previews made of them.

use std::collections::HashMap;

use rusqlite::{params, Connection, OptionalExtension};

use super::messages::row_to_summary;
use super::vault_cards::file_card;
use super::{Result, Store};
use crate::model::{AccountId, Folder, MessageSummary};

/// A message's content, as cached.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Body {
    /// Readable text: for search, replies, and messages without HTML.
    pub text: String,
    pub html: Option<String>,
    pub attachments: Vec<Attachment>,
    /// The invite it carries: its `text/calendar` part, as written.
    pub calendar: Option<String>,
    /// Pictures the HTML shows from inside the message (`cid:`).
    pub inline: Vec<InlineImage>,
    /// What its server found about the sender, read as it is kept: see
    /// [`Store::sender_verified`].
    pub auth: crate::sender_auth::Trail,
    /// What it asks of its reader: a read receipt, its priority.
    pub asks: crate::mdn::Asks,
}

/// A picture that travels inside a message, shown by its HTML as
/// `cid:<id>`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InlineImage {
    /// Its Content-ID, without the angle brackets.
    pub cid: String,
    pub mime: String,
    pub data: Vec<u8>,
}

/// A file attached to a message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attachment {
    /// Parser part ID; the high bit marks a pre-1.0 root-local ordinal.
    pub part: u32,
    pub name: String,
    /// Content type, like "application/pdf".
    pub mime: String,
    /// Decoded size in bytes.
    pub size: u64,
    /// The part's number in the server's outline ("2", "1.3"), for files
    /// listed before the body was here; they are fetched alone.
    pub section: Option<String>,
    /// How that part travels: "base64", "quoted-printable" or none.
    pub encoding: Option<String>,
}

/// What a message says: its text, and its HTML when it has any.
pub type TextAndHtml = (String, Option<String>);

impl Store {
    /// The cached text of a message.
    pub fn body(&self, account: AccountId, mailbox: &str, uid: u32) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT text FROM message_body
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND format >= 0",
                params![account.0, mailbox, uid],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// The cached text and HTML of a message. None when it isn't cached,
    /// or was cached before HTML was kept.
    pub fn full_body(&self, account: AccountId, mailbox: &str, uid: u32) -> Result<Option<Body>> {
        let Some(mut body) = self
            .conn
            .query_row(
                "SELECT text, html, calendar FROM message_body
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND format > 0",
                params![account.0, mailbox, uid],
                |r| {
                    Ok(Body {
                        text: r.get(0)?,
                        html: r.get(1)?,
                        calendar: r.get(2)?,
                        ..Body::default()
                    })
                },
            )
            .optional()?
        else {
            return Ok(None);
        };
        body.attachments = self.attachments(account, mailbox, uid)?;
        Ok(Some(body))
    }

    /// Whether the account's server vouched for the sender of a cached
    /// message.
    pub fn sender_verified(&self, account: AccountId, mailbox: &str, uid: u32) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT verified FROM message_body
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(false))
    }

    /// A picture inside a cached message, by its Content-ID.
    pub fn inline_image(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        cid: &str,
    ) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn
            .query_row(
                "SELECT data FROM inline_image
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND cid = ?4",
                params![account.0, mailbox, uid, cid],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// The files attached to a cached message, in message order.
    pub fn attachments(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
    ) -> Result<Vec<Attachment>> {
        let mut stmt = self.conn.prepare(
            "SELECT part, name, mime, size, section, encoding FROM attachment
             WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 ORDER BY part",
        )?;
        let rows = stmt.query_map(params![account.0, mailbox, uid], |r| {
            row_to_attachment(r, 0)
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// One file attached to a message, as listed.
    pub fn attachment(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        part: u32,
    ) -> Result<Option<Attachment>> {
        Ok(self
            .conn
            .query_row(
                "SELECT part, name, mime, size, section, encoding FROM attachment
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND part = ?4",
                params![account.0, mailbox, uid, part],
                |r| row_to_attachment(r, 0),
            )
            .optional()?)
    }

    /// A failed historical resolution is retried only after a full-body refresh.
    pub(crate) fn attachment_unavailable(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        part: u32,
    ) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT 1 FROM attachment_unavailable WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND part = ?4",
            params![account.0, mailbox, uid, part], |r| r.get(0),
        ).optional()?.unwrap_or(false))
    }

    pub(crate) fn mark_attachment_unavailable(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        part: u32,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO attachment_unavailable (account, mailbox, uid, part) VALUES (?1, ?2, ?3, ?4)",
            params![account.0, mailbox, uid, part],
        )?;
        Ok(())
    }

    /// Caches a plain-text body.
    pub fn set_body(&self, account: AccountId, mailbox: &str, uid: u32, text: &str) -> Result<()> {
        self.set_full_body(
            account,
            mailbox,
            uid,
            &Body {
                text: text.to_owned(),
                ..Body::default()
            },
        )
    }

    pub fn set_full_body(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        body: &Body,
    ) -> Result<()> {
        let (verified, checked) = match self.account(account)? {
            Some(a) => {
                let trust = crate::sender_auth::Trust::for_account(&a);
                crate::guard::shielded(
                    "sender check",
                    || (false, Default::default()),
                    || {
                        (
                            crate::sender_auth::verified(&body.auth, &trust),
                            crate::sender_auth::checked(&body.auth, &trust),
                        )
                    },
                )
            }
            None => (false, Default::default()),
        };
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO message_body
                 (account, mailbox, uid, text, html, format, calendar, verified)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                account.0,
                mailbox,
                uid,
                body.text,
                body.html,
                if body.html.is_some() { 2 } else { 1 },
                body.calendar,
                verified,
            ],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO sender_check
                 (account, mailbox, uid, dmarc_failed, signed_by, sent_by, dmarc_pass, list_signed)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                account.0,
                mailbox,
                uid,
                checked.dmarc_failed,
                checked.signed_by.unwrap_or_default(),
                checked.sent_by.unwrap_or_default(),
                checked.dmarc_pass,
                checked.list_signed,
            ],
        )?;
        // Answered or not, a receipt asked for stays so when the body is
        // kept again.
        let asks = &body.asks;
        tx.execute(
            "INSERT INTO message_asks (account, mailbox, uid, receipt_to, return_path,
                 original_recipient, high_priority)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7
              WHERE EXISTS (SELECT 1 FROM message WHERE account = ?1 AND mailbox = ?2 AND uid = ?3)
             ON CONFLICT (account, mailbox, uid) DO UPDATE SET
                 receipt_to = excluded.receipt_to, return_path = excluded.return_path,
                 original_recipient = excluded.original_recipient,
                 high_priority = excluded.high_priority",
            params![
                account.0,
                mailbox,
                uid,
                asks.receipt_to,
                asks.return_path,
                asks.original_recipient,
                asks.high_priority,
            ],
        )?;
        tx.execute(
            "DELETE FROM inline_image WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            params![account.0, mailbox, uid],
        )?;
        for image in &body.inline {
            tx.execute(
                "INSERT OR REPLACE INTO inline_image (account, mailbox, uid, cid, mime, data)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![account.0, mailbox, uid, image.cid, image.mime, image.data],
            )?;
        }
        // The whole body makes the preview the reader would: a message
        // listed without one gets it, one listed from a cut part is mended.
        let preview = crate::imap::reader_preview(&body.text, body.html.as_deref());
        if !preview.is_empty() {
            tx.execute(
                "UPDATE message SET preview = ?4
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND preview != ?4",
                params![account.0, mailbox, uid, preview],
            )?;
        }
        // A newsletter's reading time.
        let newsletter: bool = tx
            .query_row(
                "SELECT newsletter FROM message WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(false);
        if newsletter {
            tx.execute(
                "UPDATE message SET words = ?4 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![
                    account.0,
                    mailbox,
                    uid,
                    crate::guard::shielded(
                        "reading time",
                        || 0,
                        || { crate::newsletter::words(&body.text, body.html.as_deref()) }
                    )
                ],
            )?;
        }
        file_card(&tx, account, mailbox, uid, body)?;
        // Where the server's outline listed a file, it keeps the address
        // to fetch it alone; and the preview made of it stays its own,
        // whatever number the file has now.
        let before = {
            let mut stmt = tx.prepare(
                "SELECT part, name, mime, size, section, encoding FROM attachment
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 ORDER BY part",
            )?;
            let rows = stmt.query_map(params![account.0, mailbox, uid], |r| {
                row_to_attachment(r, 0)
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let was = same_files(&before, &body.attachments);
        let mut thumbs: HashMap<u32, (String, Vec<u8>)> = {
            let mut stmt = tx.prepare(
                "SELECT part, name, data FROM attachment_thumb
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            )?;
            let rows = stmt.query_map(params![account.0, mailbox, uid], |r| {
                Ok((r.get(0)?, (r.get(1)?, r.get(2)?)))
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        if !thumbs.is_empty() {
            tx.execute(
                "DELETE FROM attachment_thumb WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
            )?;
        }
        tx.execute(
            "DELETE FROM attachment WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            params![account.0, mailbox, uid],
        )?;
        tx.execute(
            "UPDATE message SET files_checked = 1 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            params![account.0, mailbox, uid],
        )?;
        for (a, was) in body.attachments.iter().zip(was) {
            let section = was.and_then(|b| b.section.as_deref());
            let encoding = was.and_then(|b| b.encoding.as_deref());
            tx.execute(
                "INSERT INTO attachment (account, mailbox, uid, part, name, mime, size, section, encoding)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    account.0,
                    mailbox,
                    uid,
                    a.part,
                    a.name,
                    a.mime,
                    a.size as i64,
                    section,
                    encoding
                ],
            )?;
            if let Some((name, data)) = was.and_then(|b| thumbs.remove(&b.part)) {
                if name == a.name {
                    put_thumb(&tx, account, mailbox, uid, (a.part, &name), &data)?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Of an account's newest `limit` newsletters, the ones whose body is
    /// not cached yet, newest first: what to fetch for reading offline.
    pub fn newsletters_without_body(
        &self,
        account: AccountId,
        limit: u32,
    ) -> Result<Vec<(String, u32)>> {
        // Among the newest `limit` only: older ones are fetched when opened,
        // so the cache doesn't fill with every newsletter ever received.
        let mut stmt = self.conn.prepare(
            "SELECT mailbox, uid FROM (
                 SELECT m.account, m.mailbox, m.uid, m.received_at FROM message m
                 WHERE m.account = ?1 AND m.folder = 'newsletters'
                 ORDER BY m.received_at DESC LIMIT ?2) m
             WHERE NOT EXISTS (
                 SELECT 1 FROM message_body b
                 WHERE b.account = m.account AND b.mailbox = m.mailbox AND b.uid = m.uid)
             ORDER BY m.received_at DESC",
        )?;
        let rows = stmt.query_map(params![account.0, limit], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Of the newest `limit` Inbox messages of an account's folder, the
    /// ones whose body is not cached yet: fetched ahead, so opening one
    /// doesn't wait on the server.
    pub fn inbox_without_body(
        &self,
        account: AccountId,
        mailbox: &str,
        limit: u32,
    ) -> Result<Vec<u32>> {
        // Among the newest `limit` only: going further back would, round
        // after round, end with every message of the inbox cached whole.
        let mut stmt = self.conn.prepare(
            "SELECT uid FROM (
                 SELECT m.account, m.mailbox, m.uid, m.received_at FROM message m
                 WHERE m.account = ?1 AND m.mailbox = ?2 AND m.folder = 'inbox' AND m.hidden = 0
                 ORDER BY m.received_at DESC LIMIT ?3) m
             WHERE NOT EXISTS (
                 SELECT 1 FROM message_body b
                 WHERE b.account = m.account AND b.mailbox = m.mailbox AND b.uid = m.uid)
             ORDER BY m.received_at DESC",
        )?;
        let rows = stmt.query_map(params![account.0, mailbox, limit], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Messages of a folder whose files are not listed yet, newest first.
    /// Mail you sent or drafted lists none: the board shows what came in.
    pub fn files_unchecked(
        &self,
        account: AccountId,
        mailbox: &str,
        limit: u32,
    ) -> Result<Vec<u32>> {
        self.conn.execute(
            "UPDATE message SET files_checked = 1
             WHERE account = ?1 AND mailbox = ?2 AND files_checked = 0
               AND folder IN ('sent', 'drafts')",
            params![account.0, mailbox],
        )?;
        let mut stmt = self.conn.prepare_cached(
            "SELECT uid FROM message
             WHERE account = ?1 AND mailbox = ?2 AND files_checked = 0
             ORDER BY received_at DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![account.0, mailbox, limit], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Mends up to `limit` previews made before they followed the reader,
    /// newest first: a message whose body is here is mended now. Returns
    /// the ones whose start has to be fetched again.
    pub fn previews_to_mend(
        &self,
        account: AccountId,
        mailbox: &str,
        limit: u32,
    ) -> Result<Vec<u32>> {
        let rows: Vec<(u32, bool)> = {
            let mut stmt = self.conn.prepare_cached(
                "SELECT m.uid, EXISTS (
                     SELECT 1 FROM message_body b WHERE b.account = m.account
                         AND b.mailbox = m.mailbox AND b.uid = m.uid AND b.format > 0)
                 FROM preview_stale p JOIN message m ON m.account = p.account
                     AND m.mailbox = p.mailbox AND m.uid = p.uid
                 WHERE p.account = ?1 AND p.mailbox = ?2
                 ORDER BY m.received_at DESC LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![account.0, mailbox, limit], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let mut here = Vec::new();
        let mut wanted = Vec::new();
        for (uid, cached) in rows {
            if cached {
                let body = self.full_body(account, mailbox, uid)?.unwrap_or_default();
                here.push((
                    uid,
                    crate::imap::reader_preview(&body.text, body.html.as_deref()),
                ));
            } else {
                wanted.push(uid);
            }
        }
        self.mend_previews(account, mailbox, &here)?;
        Ok(wanted)
    }

    /// Keeps previews made again; an empty one leaves the old in place.
    /// The messages are mended either way, so they aren't asked again.
    pub fn mend_previews(
        &self,
        account: AccountId,
        mailbox: &str,
        previews: &[(u32, String)],
    ) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for (uid, preview) in previews {
            if !preview.is_empty() {
                tx.execute(
                    "UPDATE message SET preview = ?4
                     WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                    params![account.0, mailbox, uid, preview],
                )?;
            }
            tx.execute(
                "DELETE FROM preview_stale WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Keeps the files listed from the server's outline of each message.
    /// A message whose body came meanwhile keeps the body's list.
    pub fn set_listed_files(
        &self,
        account: AccountId,
        mailbox: &str,
        listed: &[(u32, Vec<Attachment>)],
    ) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for (uid, files) in listed {
            let open = tx.execute(
                "UPDATE message SET files_checked = 1
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND files_checked = 0",
                params![account.0, mailbox, uid],
            )?;
            if open == 0 {
                continue;
            }
            for a in files {
                tx.execute(
                    "INSERT OR IGNORE INTO attachment
                         (account, mailbox, uid, part, name, mime, size, section, encoding)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![
                        account.0,
                        mailbox,
                        uid,
                        a.part,
                        a.name,
                        a.mime,
                        a.size as i64,
                        a.section,
                        a.encoding
                    ],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The files received in every account (or one), newest first, with
    /// the message each came with and the list it is in. Mail you sent
    /// or drafted is left out.
    pub fn files(
        &self,
        account: Option<AccountId>,
        limit: u32,
    ) -> Result<Vec<(MessageSummary, Option<Folder>, Attachment)>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT m.account, m.mailbox, m.uid, m.from_name, m.from_email, m.subject, m.preview,
                    m.received_at, m.flags, m.message_id, m.refs, m.reply_to, m.to_list,
                    a.part, a.name, a.mime, a.size, a.section, a.encoding, m.folder
             FROM attachment a
             JOIN message m USING (account, mailbox, uid)
             WHERE m.hidden = 0 AND m.folder NOT IN ('sent', 'drafts')
               AND (?1 IS NULL OR m.account = ?1)
             ORDER BY m.received_at DESC, m.account, m.uid DESC, a.part
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![account.map(|a| a.0), limit], |r| {
            Ok((
                row_to_summary(r)?,
                Folder::from_tag(&r.get::<_, String>(19)?),
                row_to_attachment(r, 13)?,
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// How many files a message has, and how many are pictures.
    pub fn file_count(&self, account: AccountId, mailbox: &str, uid: u32) -> Result<(u32, u32)> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(mime LIKE 'image/%'), 0) FROM attachment
             WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            params![account.0, mailbox, uid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }

    /// Whether a message carries an invite, as far as its cached body says.
    pub fn has_invite(&self, account: AccountId, mailbox: &str, uid: u32) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM message_body
             WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND calendar IS NOT NULL)",
            params![account.0, mailbox, uid],
            |r| r.get(0),
        )?)
    }

    /// The small preview kept for an attached file: `part` tells apart
    /// files of one message with the same name.
    pub fn thumb(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        (part, name): (u32, &str),
    ) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn
            .query_row(
                "SELECT data FROM attachment_thumb
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND part = ?4 AND name = ?5",
                params![account.0, mailbox, uid, part, name],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn set_thumb(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        file: (u32, &str),
        data: &[u8],
    ) -> Result<()> {
        put_thumb(&self.conn, account, mailbox, uid, file, data)
    }

    /// The text and HTML of several messages' cached bodies, in the order
    /// asked for; None for one that isn't here, as [`Self::full_body`].
    pub fn body_texts(&self, messages: &[MessageSummary]) -> Result<Vec<Option<TextAndHtml>>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT text, html FROM message_body
             WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND format > 0",
        )?;
        messages
            .iter()
            .map(|m| {
                Ok(stmt
                    .query_row(params![m.account.0, m.mailbox, m.uid], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })
                    .optional()?)
            })
            .collect()
    }
}

fn put_thumb(
    conn: &Connection,
    account: AccountId,
    mailbox: &str,
    uid: u32,
    (part, name): (u32, &str),
    data: &[u8],
) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO attachment_thumb (account, mailbox, uid, part, name, data)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![account.0, mailbox, uid, part, name, data],
    )?;
    Ok(())
}

/// For each file of `now`, the same file as `before` listed it, when a
/// message's files are listed again with other numbers: by name and type,
/// and in order among those alike. When there are more or fewer of them
/// than before, which is which can't be told, and none is given.
fn same_files<'a>(before: &'a [Attachment], now: &[Attachment]) -> Vec<Option<&'a Attachment>> {
    let alike = |a: &Attachment, b: &Attachment| a.name == b.name && a.mime == b.mime;
    now.iter()
        .enumerate()
        .map(|(i, file)| {
            let olds: Vec<_> = before.iter().filter(|b| alike(b, file)).collect();
            let news = now.iter().filter(|n| alike(n, file)).count();
            let place = now[..i].iter().filter(|n| alike(n, file)).count();
            (olds.len() == news).then(|| olds[place])
        })
        .collect()
}

/// An attachment from `part, name, mime, size, section, encoding` at
/// column `at`.
pub(super) fn row_to_attachment(r: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<Attachment> {
    Ok(Attachment {
        part: r.get(at)?,
        name: r.get(at + 1)?,
        mime: r.get(at + 2)?,
        size: r.get::<_, i64>(at + 3)? as u64,
        section: r.get(at + 4)?,
        encoding: r.get(at + 5)?,
    })
}
