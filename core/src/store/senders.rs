//! Who writes: senders trusted, blocked and muted, whether they are who
//! they say, and where their mail goes.

use std::collections::HashMap;

use rusqlite::{params, OptionalExtension};

use super::messages::row_to_summary;
use super::{Result, Store, PEOPLE};
use crate::automation::no_reply_address;
use crate::model::{AccountId, Folder, MessageSummary};

/// SQL for the list an inbox message goes to: the one its sender was
/// moved to, else Newsletters for a newsletter. `email` and `newsletter`
/// are the SQL for its address and whether it is one.
/// With Newsletters turned off, everything stays in the inbox.
pub(super) fn inbox_zone(email: &str, newsletter: &str) -> String {
    format!(
        "CASE WHEN {off} THEN 'inbox' ELSE
             COALESCE((SELECT zone FROM sender_zone WHERE email = lower({email})),
                      CASE WHEN {newsletter} THEN 'newsletters' ELSE 'inbox' END) END",
        off = crate::features::off_sql(crate::features::NEWSLETTERS),
    )
}

/// Files the inbox mail again after Newsletters was turned on or off.
pub(super) fn refile_inbox(conn: &rusqlite::Connection) -> Result<()> {
    conn.execute(
        &format!(
            "UPDATE message SET folder = {}
             WHERE folder IN ('inbox', 'newsletters')",
            inbox_zone("from_email", "newsletter = 1")
        ),
        [],
    )?;
    Ok(())
}

/// Mail per sender organization, and whether a server vouched for one of
/// its messages, as of the newest message and body rows it has seen.
pub(super) struct DomainTally {
    counts: HashMap<String, (u32, bool)>,
    message_mark: i64,
    body_mark: i64,
    /// How many kept bodies were verified when it was last brought up to
    /// date: fewer now means a sender lost its verification (a body kept
    /// again without it, or removed), and the count starts over.
    verified: i64,
    built: std::time::Instant,
}

/// How long [`DomainTally`] only adds new rows before it counts again
/// from scratch, to let go of mail that was removed meanwhile.
const TALLY_AGE: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);

/// The newest Sent message to `?1` (see [`Store::last_sent_to`]).
pub(super) const LAST_SENT_TO: &str = "SELECT received_at FROM message INDEXED BY message_by_folder
     WHERE (EXISTS (SELECT 1 FROM written_to WHERE email = ?1)
            OR EXISTS (SELECT 1 FROM maintenance WHERE job = 'written_to'))
       AND folder = 'sent' AND instr(lower(to_list), ?1) > 0
     ORDER BY received_at DESC LIMIT 1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedSender {
    pub email: String,
    /// The name in their latest message; may be empty.
    pub name: String,
    /// When they were trusted, in seconds since the epoch.
    pub since: i64,
}

impl Store {
    /// What a cached message proves: (DMARC passed for its From domain, a
    /// signature of that domain covers its list headers). Both false
    /// until the body is kept.
    pub fn sender_proofs(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
    ) -> Result<(bool, bool)> {
        Ok(self
            .conn
            .query_row(
                "SELECT dmarc_pass, list_signed FROM sender_check
                 WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![account.0, mailbox, uid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .unwrap_or((false, false)))
    }

    /// Whether a message may show its sender's brand logo: DMARC itself
    /// passed for it (not only for some other message of its domain), and,
    /// with [`impostor`], no sender warning hangs over it. The logo
    /// follows the message, never the domain.
    pub fn logo_allowed(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        impostor: bool,
    ) -> Result<bool> {
        if !self.sender_proofs(account, mailbox, uid)?.0 {
            return Ok(false);
        }
        Ok(!impostor || self.sender_warning(account, mailbox, uid)?.is_none())
    }

    /// Whether a cached message's sender isn't who they say, as on
    /// `ProtectionToApprove` section 2: its domain failed DMARC, imitates
    /// a domain the person gets verified mail from, or its name claims a
    /// company it doesn't send for. Addresses and domains the person has
    /// written to never imitate or borrow anything. None until the body
    /// is kept (or while a body let go of is downloaded again: its empty
    /// text would hide a claimed brand), and for every other sender.
    pub fn sender_warning(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
    ) -> Result<Option<SenderWarning>> {
        let found = self
            .conn
            .query_row(
                "SELECT m.from_name, lower(m.from_email), m.subject, b.text,
                        COALESCE(s.dmarc_failed, 0), COALESCE(s.signed_by, ''), COALESCE(s.sent_by, '')
                 FROM message m
                 JOIN message_body b
                   ON b.account = m.account AND b.mailbox = m.mailbox AND b.uid = m.uid
                 LEFT JOIN sender_check s
                   ON s.account = m.account AND s.mailbox = m.mailbox AND s.uid = m.uid
                 WHERE m.account = ?1 AND m.mailbox = ?2 AND m.uid = ?3 AND b.format >= 0",
                params![account.0, mailbox, uid],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, bool>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                },
            )
            .optional()?;
        let Some((name, email, subject, text, dmarc_failed, signed_by, sent_by)) = found else {
            return Ok(None);
        };
        let Some((_, domain)) = email.rsplit_once('@') else {
            return Ok(None);
        };
        let domain = domain.trim().to_owned();
        let org = crate::sender_auth::organization(&domain);
        let mut kind = None;
        if !self.wrote_to(&email, &org)? {
            let known = self.known_domains()?;
            if let Some((like, count)) = crate::impostor::looks_like(&domain, &known) {
                kind = Some(WarningKind::LooksLike { like, count });
            } else if let Some(brand) =
                crate::impostor::claimed_brand_in_message(&name, &subject, &text, &domain)
            {
                kind = Some(WarningKind::Brand {
                    brand: brand.to_owned(),
                });
            }
        }
        if kind.is_none() && dmarc_failed {
            kind = Some(WarningKind::DmarcFailed);
        }
        let none = |s: String| (!s.is_empty()).then_some(s);
        Ok(kind.map(|kind| SenderWarning {
            kind,
            domain,
            dmarc_failed,
            signed_by: none(signed_by),
            sent_by: none(sent_by),
        }))
    }

    /// Whether `email` is one of the person's own addresses (an account or
    /// an alias) or one they have written to: never a machine, whatever
    /// its mail looks like.
    pub fn known_person(&self, email: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM written_to WHERE email = ?1)
                 OR EXISTS (SELECT 1 FROM account WHERE lower(email) = ?1)
                 OR EXISTS (SELECT 1 FROM account_alias WHERE lower(email) = ?1)",
            [email.trim().to_lowercase()],
            |r| r.get(0),
        )?)
    }

    /// Whether a stored message counts as written by a person whatever its
    /// headers say: from a [`Store::known_person`], or in a conversation
    /// the person replied to, unless it is list mail or comes from a
    /// no-reply or bounce address, as the People list does.
    pub fn person_wrote(&self, m: &MessageSummary) -> Result<bool> {
        if self.known_person(&m.from_email)? {
            return Ok(true);
        }
        if !m.list.unsubscribe.is_empty() || no_reply_address(&m.from_email) {
            return Ok(false);
        }
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM message m JOIN message s
                 ON s.account = m.account AND s.thread = m.thread AND s.folder = 'sent'
                 WHERE m.account = ?1 AND m.mailbox = ?2 AND m.uid = ?3 AND m.thread <> '')",
            params![m.account.0, m.mailbox, m.uid],
            |r| r.get(0),
        )?)
    }

    /// Whether the person has written to this address, or to anyone at
    /// its organization's domain (not a shared one such as gmail.com), or
    /// sends from it.
    fn wrote_to(&self, email: &str, org: &str) -> Result<bool> {
        let own: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM account WHERE lower(email) = ?1)
                 OR EXISTS (SELECT 1 FROM account_alias WHERE lower(email) = ?1)",
            [email],
            |r| r.get(0),
        )?;
        if own {
            return Ok(true);
        }
        let mut stmt = self.conn.prepare(
            "SELECT recipients FROM message WHERE folder = 'sent' AND hidden = 0
             ORDER BY received_at DESC LIMIT 5000",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for row in rows {
            for to in row?.split_whitespace() {
                let to = to.to_lowercase();
                let to_org = to
                    .rsplit_once('@')
                    .map(|(_, d)| crate::sender_auth::organization(d));
                let same_org = !crate::impostor::shared(org) && to_org.as_deref() == Some(org);
                if to == email || same_org {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// The organizations' domains the person gets verified mail from, with
    /// how many emails came from each.
    ///
    /// Counting every message at each open would read the whole mailbox:
    /// the count is made once, then only the rows added since (by rowid)
    /// are added to it, and it is made again from scratch every
    /// [`TALLY_AGE`] to let go of mail that was removed, and at once when
    /// fewer bodies are verified than before. Mail hidden for a while
    /// (inside its Undo window, or moved while offline) still counts: it
    /// came from that domain all the same, and hiding it changes nothing.
    fn known_domains(&self) -> Result<Vec<(String, u32)>> {
        let mut tally = self.tally.borrow_mut();
        let fresh = tally
            .as_ref()
            .is_some_and(|t| t.built.elapsed() < TALLY_AGE);
        if !fresh {
            *tally = Some(DomainTally {
                counts: HashMap::new(),
                message_mark: 0,
                body_mark: 0,
                verified: 0,
                built: std::time::Instant::now(),
            });
        }
        let t = tally.as_mut().expect("just made");
        let add = |counts: &mut HashMap<String, (u32, bool)>, email: &str, n: u32, verified| {
            let Some((_, domain)) = email.rsplit_once('@') else {
                return;
            };
            let entry = counts
                .entry(crate::sender_auth::organization(domain.trim()))
                .or_default();
            entry.0 += n;
            entry.1 |= verified;
        };
        let (message_mark, body_mark, verified): (i64, i64, i64) = self.conn.query_row(
            "SELECT (SELECT COALESCE(MAX(rowid), 0) FROM message),
                    (SELECT COALESCE(MAX(rowid), 0) FROM message_body),
                    (SELECT COUNT(*) FROM message_body INDEXED BY message_body_verified
                      WHERE verified = 1)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if message_mark < t.message_mark || body_mark < t.body_mark || verified < t.verified {
            // Rows were numbered again (a compacted database), or a
            // verification was lost: count anew.
            drop(tally);
            *self.tally.borrow_mut() = None;
            return self.known_domains();
        }
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT lower(from_email), COUNT(*) FROM message
                 WHERE rowid > ?1 AND rowid <= ?2 AND from_email != ''
                 GROUP BY lower(from_email)",
            )?;
            let rows = stmt.query_map([t.message_mark, message_mark], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?))
            })?;
            for row in rows {
                let (email, n) = row?;
                add(&mut t.counts, &email, n, false);
            }
            let mut stmt = self.conn.prepare_cached(
                "SELECT DISTINCT lower(m.from_email) FROM message_body b
                 JOIN message m USING (account, mailbox, uid)
                 WHERE b.rowid > ?1 AND b.rowid <= ?2 AND b.verified = 1",
            )?;
            let rows = stmt.query_map([t.body_mark, body_mark], |r| r.get::<_, String>(0))?;
            for row in rows {
                add(&mut t.counts, &row?, 0, true);
            }
        }
        t.message_mark = message_mark;
        t.body_mark = body_mark;
        t.verified = verified;
        let mut known: Vec<(String, u32)> = t
            .counts
            .iter()
            .filter(|(_, (_, verified))| *verified)
            .map(|(d, (n, _))| (d.clone(), *n))
            .collect();
        // The busiest first: the one a look-alike most likely means.
        known.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        Ok(known)
    }

    pub fn is_trusted(&self, email: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM trusted_sender WHERE email = ?1",
                params![email.trim()],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    pub fn is_blocked(&self, email: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM blocked_sender WHERE email = ?1",
                params![email.trim()],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    pub fn is_muted(&self, email: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM muted_sender WHERE email = ?1",
                params![email.trim()],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// Stops notifications for a sender's new mail, or lets them come.
    pub fn set_muted(&self, email: &str, muted: bool) -> Result<()> {
        let email = email.trim();
        if muted {
            self.conn.execute(
                "INSERT OR IGNORE INTO muted_sender (email) VALUES (?1)",
                params![email],
            )?;
        } else {
            self.conn
                .execute("DELETE FROM muted_sender WHERE email = ?1", params![email])?;
        }
        Ok(())
    }

    /// Sends a sender's new mail straight to Trash, or stops.
    pub fn set_blocked(&self, email: &str, blocked: bool) -> Result<()> {
        let email = email.trim();
        if blocked {
            self.conn.execute(
                "INSERT OR IGNORE INTO blocked_sender (email) VALUES (?1)",
                params![email],
            )?;
        } else {
            self.conn.execute(
                "DELETE FROM blocked_sender WHERE email = ?1",
                params![email],
            )?;
        }
        Ok(())
    }

    /// Trusts a sender's remote images, or stops trusting them.
    pub fn set_trusted(&self, email: &str, trusted: bool, now: i64) -> Result<()> {
        let email = email.trim();
        if trusted {
            self.conn.execute(
                "INSERT OR IGNORE INTO trusted_sender (email, added_at) VALUES (?1, ?2)",
                params![email, now],
            )?;
        } else {
            self.conn.execute(
                "DELETE FROM trusted_sender WHERE email = ?1",
                params![email],
            )?;
        }
        Ok(())
    }

    /// Trusted senders, most recent first, with the name they last wrote
    /// with.
    pub fn trusted_senders(&self) -> Result<Vec<TrustedSender>> {
        let mut stmt = self.conn.prepare(
            "SELECT t.email, t.added_at,
                    COALESCE((SELECT m.from_name FROM message m
                              WHERE lower(m.from_email) = lower(t.email) AND m.from_name <> ''
                              ORDER BY m.received_at DESC LIMIT 1), '')
             FROM trusted_sender t ORDER BY t.added_at DESC, t.email",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(TrustedSender {
                email: r.get(0)?,
                since: r.get(1)?,
                name: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The newest messages from a sender, across accounts, newest first.
    pub fn from_sender(&self, email: &str, limit: u32) -> Result<Vec<MessageSummary>> {
        let mut stmt = self.conn.prepare(
            "SELECT account, mailbox, uid, from_name, from_email, subject, preview, received_at, flags,
                message_id, refs, reply_to, to_list
             FROM message WHERE lower(from_email) = lower(?1) AND hidden = 0
             ORDER BY received_at DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![email.trim(), limit], row_to_summary)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Whether a person wrote this message, as the People tab judges:
    /// no list, newsletter, Vault mail or machine address.
    pub fn by_person(&self, account: AccountId, mailbox: &str, uid: u32) -> Result<bool> {
        Ok(self.conn.query_row(
            &format!(
                "SELECT EXISTS (SELECT 1 FROM message m
                 WHERE m.account = ?1 AND m.mailbox = ?2 AND m.uid = ?3 AND {PEOPLE})"
            ),
            params![account.0, mailbox, uid],
            |r| r.get(0),
        )?)
    }

    /// How much a sender writes since `since`: (emails, of which opened),
    /// and whether their mail goes to Newsletters.
    pub fn sender_stats(&self, email: &str, since: i64) -> Result<(u32, u32, bool)> {
        Ok(self.conn.query_row(
            "SELECT
                COUNT(*) FILTER (WHERE received_at >= ?2),
                COUNT(*) FILTER (WHERE received_at >= ?2 AND (flags & 1) = 1),
                EXISTS (SELECT 1 FROM message WHERE lower(from_email) = lower(?1)
                        AND folder = 'newsletters' AND hidden = 0)
             FROM message
             WHERE lower(from_email) = lower(?1) AND hidden = 0
               AND folder NOT IN ('sent', 'drafts')",
            params![email.trim(), since],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?)
    }

    /// The addresses a sender writes from: [email], and the others that
    /// carry the same full name (two words or more), each with how many
    /// emails came from it, the account most of them arrived in, and
    /// whether a server vouched for one of them. Most emails first.
    pub fn sender_addresses(&self, email: &str) -> Result<Vec<SenderAddress>> {
        let mut stmt = self.conn.prepare_cached(
            "WITH names AS (
                 SELECT DISTINCT lower(trim(from_name)) AS name FROM message
                 WHERE lower(from_email) = lower(?1) AND instr(trim(from_name), ' ') > 0
             )
             SELECT lower(m.from_email), m.account, COUNT(*),
                    MAX(COALESCE(b.verified, 0))
             FROM message m
             LEFT JOIN message_body b USING (account, mailbox, uid)
             WHERE m.hidden = 0 AND m.folder NOT IN ('sent', 'drafts') AND m.from_email != ''
               AND (lower(m.from_email) = lower(?1)
                    OR lower(trim(m.from_name)) IN (SELECT name FROM names))
             GROUP BY lower(m.from_email), m.account",
        )?;
        let rows = stmt
            .query_map(params![email.trim()], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    AccountId(r.get(1)?),
                    r.get::<_, u32>(2)?,
                    r.get::<_, bool>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut out: Vec<SenderAddress> = Vec::new();
        let mut most: HashMap<String, u32> = HashMap::new();
        for (address, account, emails, verified) in rows {
            let top = most.entry(address.clone()).or_default();
            let i = match out.iter().position(|a| a.email == address) {
                Some(i) => i,
                None => {
                    out.push(SenderAddress {
                        email: address.clone(),
                        account,
                        emails: 0,
                        verified: false,
                    });
                    out.len() - 1
                }
            };
            let a = &mut out[i];
            a.emails += emails;
            a.verified |= verified;
            if emails > *top {
                *top = emails;
                a.account = account;
            }
        }
        out.sort_by(|a, b| b.emails.cmp(&a.emails).then_with(|| a.email.cmp(&b.email)));
        Ok(out)
    }

    /// When you last wrote to an address, from the sent folders.
    pub fn last_sent_to(&self, email: &str) -> Result<Option<i64>> {
        let email = email.trim().to_lowercase();
        if email.is_empty() {
            return Ok(None);
        }
        // Someone never written to needs no walk through Sent, except while
        // `written_to` is still being filled from older Sent mail (a job
        // of `maintain`). The walk goes newest first down the folder's
        // index, which is in that order (no sorting), and stops at the
        // first match. The address is looked for as text (instr), never as
        // a LIKE pattern, so a `%` or `_` in it matches only itself.
        Ok(self
            .conn
            .query_row(LAST_SENT_TO, params![email], |r| r.get(0))
            .optional()?)
    }

    /// The picture kept for a mail domain, and when it was looked up.
    pub fn sender_picture(&self, domain: &str) -> Result<Option<(crate::pictures::Picture, i64)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT kind, png, fetched_at FROM sender_picture WHERE domain = ?1",
                params![domain],
                |r| {
                    Ok((
                        crate::pictures::Picture {
                            kind: crate::pictures::Kind::from_tag(&r.get::<_, String>(0)?),
                            png: r.get(1)?,
                        },
                        r.get(2)?,
                    ))
                },
            )
            .optional()?)
    }

    pub fn set_sender_picture(
        &self,
        domain: &str,
        picture: &crate::pictures::Picture,
        now: i64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO sender_picture (domain, kind, png, fetched_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![domain, picture.kind.tag(), picture.png, now],
        )?;
        Ok(())
    }

    /// Forgets every kept picture, so they are looked up again.
    pub fn clear_sender_pictures(&self) -> Result<()> {
        self.conn.execute("DELETE FROM sender_picture", [])?;
        Ok(())
    }

    /// Whether the account's server vouched for mail from this domain at
    /// least once (see [`Store::sender_verified`]).
    pub fn domain_verified(&self, domain: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                // Only the bodies a server vouched for (a small partial
                // index), and the address compared as text: a `%` or `_`
                // in the domain is not a pattern.
                "SELECT 1 FROM message_body b
                 JOIN message m USING (account, mailbox, uid)
                 WHERE b.verified = 1
                   AND substr(lower(m.from_email), -length(?1) - 1) = '@' || ?1
                 LIMIT 1",
                params![domain.to_ascii_lowercase()],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// Puts a sender's inbox mail in People or in Notifications from now
    /// on, whatever its headers say; None lets the headers decide again.
    pub fn set_sender_side(&self, email: &str, people: Option<bool>) -> Result<()> {
        match people {
            Some(people) => self.conn.execute(
                "INSERT INTO sender_side (email, people) VALUES (lower(?1), ?2)
                 ON CONFLICT (email) DO UPDATE SET people = excluded.people",
                params![email, people],
            )?,
            None => self.conn.execute(
                "DELETE FROM sender_side WHERE email = lower(?1)",
                params![email],
            )?,
        };
        Ok(())
    }

    /// Where the inbox mail of a sender goes from now on, the mail already
    /// there included: [`Folder::Inbox`] or [`Folder::Newsletters`].
    pub fn set_sender_zone(&self, email: &str, zone: Folder) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO sender_zone (email, zone) VALUES (lower(?1), ?2)
             ON CONFLICT (email) DO UPDATE SET zone = excluded.zone",
            params![email, zone.tag()],
        )?;
        tx.execute(
            "UPDATE message SET folder = ?2
             WHERE folder IN ('inbox', 'newsletters') AND lower(from_email) = lower(?1)",
            params![email, zone.tag()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// A rule as older versions left it in the database.
    #[cfg(test)]
    pub(crate) fn add_legacy_rule(&self, value: &str, action: &str, target: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO rule (field, op, value, action, target, created_at)
             VALUES ('sender', 'contains', ?1, ?2, ?3, 1)",
            params![value, action, target],
        )?;
        Ok(())
    }

    /// The address sends mail one can leave, a newsletter or a list, or
    /// is where a list takes requests to leave it.
    pub(super) fn is_list(&self, email: &str) -> Result<bool> {
        // Both lookups use an index: the sender's own mail, and the
        // addresses lists take leave requests at (`list_mailto`).
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM message WHERE lower(from_email) = ?1
                 AND (newsletter = 1 OR unsubscribe != ''))
             OR EXISTS (SELECT 1 FROM list_mailto WHERE email = ?1)",
            params![email],
            |r| r.get(0),
        )?)
    }
}

/// Why an email's sender isn't who they say: see
/// [`Store::sender_warning`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SenderWarning {
    pub kind: WarningKind,
    /// The domain in From, as written.
    pub domain: String,
    pub dmarc_failed: bool,
    /// What its Details list: whose signature passed, and the server that
    /// sent it.
    pub signed_by: Option<String>,
    pub sent_by: Option<String>,
}

/// The band's one line, most telling first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WarningKind {
    /// "paypa1.com looks like paypal.com", which sent `count` emails.
    LooksLike { like: String, count: u32 },
    /// "The name says PayPal, but the address is at …".
    Brand { brand: String },
    /// "This email says it's from paypal.com, but paypal.com didn't send
    /// it."
    DmarcFailed,
}

/// One address a sender writes from, for their card's Addresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SenderAddress {
    /// Lowercase.
    pub email: String,
    /// The account most of its emails arrived in.
    pub account: AccountId,
    pub emails: u32,
    /// A server vouched for at least one of its emails.
    pub verified: bool,
}
