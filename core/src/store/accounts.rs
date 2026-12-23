//! Accounts, their aliases and away messages.

use rusqlite::{params, Connection};

use super::folders::list;
use super::{Result, Store, StoreError};
use crate::model::{Account, AccountId, AccountKind, Security, Server};

fn server_columns(s: &Server) -> (Option<&str>, Option<u16>, Option<&'static str>) {
    (Some(s.host.as_str()), Some(s.port), Some(s.security.tag()))
}

/// The outbox states of mail that hasn't gone: waiting, on its way, or
/// refused. `unknown` (the server may have taken it) and `unfiled` /
/// `filing` (sent, its copy for Sent still to file) are not counted.
const UNSENT_STATES: &str = "('queued', 'sending', 'refused')";

/// Removes every setting that names account `id` (ids aren't given
/// again, but nothing should be left to name a removed account).
pub(super) fn forget_account_settings(conn: &Connection, id: AccountId) -> Result<()> {
    for (prefix, suffix) in crate::space_merge::ACCOUNT_KEYS {
        let key = format!("{prefix}{}{suffix}", id.0);
        if suffix.contains('%') {
            conn.execute("DELETE FROM setting WHERE key LIKE ?1", params![key])?;
        } else {
            conn.execute("DELETE FROM setting WHERE key = ?1", params![key])?;
        }
    }
    Ok(())
}

/// [`Store::unsent`] on `conn`.
pub(super) fn unsent_in(conn: &Connection, id: AccountId) -> Result<(u32, u32)> {
    Ok(conn.query_row(
        &format!(
            "SELECT (SELECT COUNT(*) FROM outbox WHERE account = ?1 AND state IN {UNSENT_STATES}),
                    (SELECT COUNT(*) FROM draft_waiting WHERE account = ?1)"
        ),
        params![id.0],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// A message written in an account that hasn't gone yet
/// ([`Store::unsent_mail`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsent {
    /// The outbox row's id, or the waiting draft's.
    pub id: i64,
    /// A draft waiting on this device to be saved on the server, rather
    /// than mail in the outbox.
    pub draft: bool,
    pub to: Vec<String>,
    pub subject: String,
    /// Where an outbox message stands; None for a draft.
    pub state: Option<crate::outbox::State>,
    /// When it was queued or saved, in Unix seconds.
    pub at: i64,
}

impl Store {
    /// Adds an account and returns its id. The id passed in is ignored.
    pub fn add_account(&self, account: &Account) -> Result<AccountId> {
        let none = || (None, None, None);
        let ((ih, ip, is), (sh, sp, ss), username, jmap_url) = match &account.kind {
            AccountKind::Imap {
                imap,
                smtp,
                username,
            } => (
                server_columns(imap),
                server_columns(smtp),
                Some(username.as_str()),
                None,
            ),
            AccountKind::Jmap {
                session_url,
                username,
            } => (
                none(),
                none(),
                Some(username.as_str()),
                Some(session_url.as_str()),
            ),
        };
        self.conn.execute(
            // Above every id an account ever had here: settings left by a
            // removed account can't fall to a new one.
            "INSERT INTO account (id, name, email, color, kind, imap_host, imap_port,
                                  imap_security, smtp_host, smtp_port, smtp_security, username,
                                  jmap_url, sender_name)
             VALUES (MAX(COALESCE((SELECT MAX(id) FROM account), 0),
                         COALESCE((SELECT next FROM account_id_floor), 0)) + 1,
                     ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                account.name,
                account.email,
                account.color,
                account.kind_tag(),
                ih,
                ip,
                is,
                sh,
                sp,
                ss,
                username,
                jmap_url,
                account.sender_name
            ],
        )?;
        Ok(AccountId(self.conn.last_insert_rowid()))
    }

    pub fn accounts(&self) -> Result<Vec<Account>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, email, color, kind, imap_host, imap_port, imap_security,
                    smtp_host, smtp_port, smtp_security, username, jmap_url, sender_name
             FROM account WHERE id NOT IN (SELECT account FROM account_removal) ORDER BY id",
        )?;
        let rows = stmt.query_map([], |r| {
            let server = |host: usize, port: usize, security: usize, default_port: u16| {
                Ok::<_, rusqlite::Error>(Server {
                    host: r.get::<_, Option<String>>(host)?.unwrap_or_default(),
                    port: r.get::<_, Option<u16>>(port)?.unwrap_or(default_port),
                    security: Security::from_tag(
                        r.get::<_, Option<String>>(security)?
                            .as_deref()
                            .unwrap_or("tls"),
                    ),
                })
            };
            Ok((
                AccountId(r.get(0)?),
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                server(5, 6, 7, 993)?,
                server(8, 9, 10, 465)?,
                r.get::<_, Option<String>>(11)?,
                r.get::<_, Option<String>>(12)?,
                r.get::<_, String>(13)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, name, email, color, kind, imap, smtp, username, jmap_url, sender_name) = row?;
            let kind = match kind.as_str() {
                "imap" => AccountKind::Imap {
                    imap,
                    smtp,
                    username: username.unwrap_or_else(|| email.clone()),
                },
                // Accounts from before the login was kept sign in with the
                // address.
                "jmap" => AccountKind::Jmap {
                    session_url: jmap_url.unwrap_or_default(),
                    username: username.unwrap_or_else(|| email.clone()),
                },
                other => return Err(StoreError::UnknownKind(other.to_owned())),
            };
            out.push(Account {
                id,
                name,
                email,
                sender_name,
                color,
                kind,
            });
        }
        Ok(out)
    }

    /// Changes an account's name, From name, color and servers; its
    /// address and its mail stay.
    pub fn update_account(&self, account: &Account) -> Result<()> {
        let none = || (None, None, None);
        let ((ih, ip, is), (sh, sp, ss), username, jmap_url) = match &account.kind {
            AccountKind::Imap {
                imap,
                smtp,
                username,
            } => (
                server_columns(imap),
                server_columns(smtp),
                Some(username.as_str()),
                None,
            ),
            AccountKind::Jmap {
                session_url,
                username,
            } => (
                none(),
                none(),
                Some(username.as_str()),
                Some(session_url.as_str()),
            ),
        };
        self.conn.execute(
            "UPDATE account SET name = ?1, color = ?2, kind = ?3, imap_host = ?4, imap_port = ?5,
                    imap_security = ?6, smtp_host = ?7, smtp_port = ?8, smtp_security = ?9,
                    username = ?10, jmap_url = ?11, sender_name = ?12
             WHERE id = ?13",
            params![
                account.name,
                account.color,
                account.kind_tag(),
                ih,
                ip,
                is,
                sh,
                sp,
                ss,
                username,
                jmap_url,
                account.sender_name,
                account.id.0
            ],
        )?;
        Ok(())
    }

    /// Removes an account and, through the foreign keys, all its mail,
    /// with every setting that names it, at once. With a big mailbox this
    /// holds the database for long: the app uses
    /// [`Self::start_removing_account`] instead.
    pub fn remove_account(&self, id: AccountId) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM account WHERE id = ?1", params![id.0])?;
        forget_account_settings(&tx, id)?;
        tx.commit()?;
        Ok(())
    }

    /// Takes an account off every list now and queues the removal of its
    /// mail here, done a few thousand messages at a time by
    /// [`Self::maintain`], and carried on at the next start if the app
    /// stops first. Its mail stays on the server. Refused while it still
    /// has mail written here that hasn't gone ([`Self::unsent`]): that is
    /// sent, or deleted, first, never removed with the account.
    pub fn start_removing_account(&self, id: AccountId) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        let (outbox, drafts) = unsent_in(&tx, id)?;
        if outbox + drafts > 0 {
            return Err(StoreError::Unsent { outbox, drafts });
        }
        tx.execute(
            "INSERT OR IGNORE INTO account_removal (account)
             SELECT id FROM account WHERE id = ?1",
            params![id.0],
        )?;
        // Its address is free at once, to add the account again.
        tx.execute(
            "UPDATE account SET email = email || ' (removed ' || id || ')'
             WHERE id = ?1 AND instr(email, ' (removed ') = 0",
            params![id.0],
        )?;
        // Its contacts are small: they go now, not with the mail. So do
        // the people its mail knew, no longer suggested.
        tx.execute("DELETE FROM address_book WHERE account = ?1", params![id.0])?;
        tx.execute(
            "DELETE FROM correspondent WHERE account = ?1",
            params![id.0],
        )?;
        tx.execute(
            "DELETE FROM correspondent_change WHERE account = ?1",
            params![id.0],
        )?;
        tx.commit()?;
        // The copy from before the last update still holds its mail.
        self.drop_update_backup();
        Ok(())
    }

    /// What would be lost with an account: messages written here that
    /// haven't gone yet (the outbox: waiting, on their way or refused; not
    /// the ones the server took, whose copy for Sent is still being filed,
    /// nor the ones that may have gone) and drafts waiting on this device.
    pub fn unsent(&self, id: AccountId) -> Result<(u32, u32)> {
        unsent_in(&self.conn, id)
    }

    /// The messages [`Self::unsent`] counts, outbox first, oldest first:
    /// what removing the account waits on.
    pub fn unsent_mail(&self, id: AccountId) -> Result<Vec<Unsent>> {
        let mut out: Vec<Unsent> = {
            let mut stmt = self.conn.prepare(&format!(
                "SELECT id, to_list, subject, state, queued_at FROM outbox
                  WHERE account = ?1 AND state IN {UNSENT_STATES}
                  ORDER BY id"
            ))?;
            let rows = stmt.query_map([id.0], |r| {
                Ok(Unsent {
                    id: r.get(0)?,
                    draft: false,
                    to: list(&r.get::<_, String>(1)?),
                    subject: r.get(2)?,
                    state: Some(crate::outbox::State::from_column(&r.get::<_, String>(3)?)),
                    at: r.get(4)?,
                })
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let drafts: Vec<(i64, Vec<u8>, i64)> = {
            let mut stmt = self.conn.prepare(
                "SELECT id, raw, saved_at FROM draft_waiting WHERE account = ?1 ORDER BY id",
            )?;
            let rows = stmt.query_map([id.0], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for (draft_id, raw, at) in drafts {
            let d = crate::imap::parse_draft(&raw);
            out.push(Unsent {
                id: draft_id,
                draft: true,
                to: d.to,
                subject: d.subject,
                state: None,
                at,
            });
        }
        Ok(out)
    }

    pub fn account(&self, id: AccountId) -> Result<Option<Account>> {
        Ok(self.accounts()?.into_iter().find(|a| a.id == id))
    }

    /// The other addresses an account sends from, by address.
    pub fn aliases(&self, account: AccountId) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT email FROM account_alias WHERE account = ?1 ORDER BY email")?;
        let rows = stmt.query_map(params![account.0], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// The account's own address, then its aliases: every address it
    /// sends from.
    pub fn own_addresses(&self, account: AccountId) -> Result<Vec<String>> {
        let Some(a) = self.account(account)? else {
            return Ok(Vec::new());
        };
        let mut out = vec![a.email.to_lowercase()];
        out.extend(self.aliases(account)?.into_iter().map(|e| e.to_lowercase()));
        Ok(out)
    }

    pub fn add_alias(&self, account: AccountId, email: &str) -> Result<()> {
        let email = email.trim().to_lowercase();
        if self
            .account(account)?
            .is_some_and(|a| a.email.eq_ignore_ascii_case(&email))
        {
            return Ok(());
        }
        self.conn.execute(
            "INSERT OR IGNORE INTO account_alias (account, email) VALUES (?1, ?2)",
            params![account.0, email],
        )?;
        Ok(())
    }

    /// Forgets an alias, and takes it out of its group.
    pub fn remove_alias(&self, account: AccountId, email: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM account_alias WHERE account = ?1 AND email = ?2",
            params![account.0, email.trim()],
        )?;
        self.conn.execute(
            "DELETE FROM group_address WHERE account = ?1 AND email = ?2",
            params![account.0, email.trim()],
        )?;
        Ok(())
    }

    /// Addresses the account's Sent mail went from that are neither its own
    /// nor an alias yet, the most used first: aliases to add with a tap.
    pub fn alias_suggestions(&self, account: AccountId) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT lower(m.from_email) AS e FROM message m JOIN account a ON a.id = m.account
             WHERE m.account = ?1 AND m.folder = 'sent' AND m.from_email LIKE '%@%'
               AND lower(m.from_email) <> lower(a.email)
               AND lower(m.from_email) NOT IN
                   (SELECT lower(email) FROM account_alias WHERE account = ?1)
             GROUP BY e ORDER BY count(*) DESC, e LIMIT 5",
        )?;
        let rows = stmt.query_map(params![account.0], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// An account's away message, as last set on this device.
    pub fn away_message(&self, account: AccountId) -> Result<Option<crate::away::Stored>> {
        Ok(self
            .away_messages()?
            .into_iter()
            .find(|(a, _)| *a == account)
            .map(|(_, s)| s))
    }

    /// Every account's away message, by account.
    pub fn away_messages(&self) -> Result<Vec<(AccountId, crate::away::Stored)>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT account, enabled, start_day, end_day, subject, body, zone, placed, device_dates
             FROM away_message ORDER BY account",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                AccountId(r.get(0)?),
                crate::away::Stored {
                    message: crate::away::AwayMessage {
                        on: r.get(1)?,
                        start: r.get(2)?,
                        end: r.get(3)?,
                        subject: r.get(4)?,
                        body: r.get(5)?,
                    },
                    zone: r.get(6)?,
                    placed: r.get(7)?,
                    device_dates: r.get(8)?,
                },
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_away_message(&self, account: AccountId, s: &crate::away::Stored) -> Result<()> {
        let m = &s.message;
        self.conn.execute(
            "INSERT OR REPLACE INTO away_message
                (account, enabled, start_day, end_day, subject, body, zone, placed, device_dates)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                account.0,
                m.on,
                m.start,
                m.end,
                m.subject,
                m.body,
                s.zone,
                s.placed,
                s.device_dates
            ],
        )?;
        Ok(())
    }
}
