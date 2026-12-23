//! Each account's folders, and what the sync knows of each.

use rusqlite::{params, OptionalExtension};

use super::{Result, Store};
use crate::model::{AccountId, Folder};

/// A folder's name as people read it: Gmail keeps its own folders in
/// "[Gmail]" (or "[Google Mail]"), shown without the brackets.
fn shown_folder_name(name: String) -> String {
    match name.strip_prefix('[').and_then(|n| n.strip_suffix(']')) {
        Some(inner) if !inner.trim().is_empty() => inner.to_owned(),
        _ => name,
    }
}

/// A JSON list of strings, as the outbox keeps addresses.
pub(super) fn list(json: &str) -> Vec<String> {
    serde_json::from_str(json).unwrap_or_default()
}

/// One of an account's own folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountFolder {
    /// What the server and the cache call it, e.g. "Clients/Acme".
    pub mailbox: String,
    /// What the person reads: the last part, e.g. "Acme".
    pub name: String,
    /// 0 at the top, 1 for a subfolder, and so on.
    pub depth: u32,
    /// False for a folder that only holds other folders.
    pub selectable: bool,
    pub unread: u32,
    /// How many emails it holds on the server.
    pub total: u32,
    /// Subscribed (IMAP LSUB, JMAP `isSubscribed`): shown in the lists.
    /// Hidden ones show on demand.
    pub subscribed: bool,
    /// What separates its name from its parent's ("/", "."), empty when
    /// the server names folders by id (JMAP).
    pub delimiter: String,
}

/// What the engine remembers about a server folder between syncs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MailboxState {
    /// UIDVALIDITY: when it changes, every cached UID is meaningless.
    pub uid_validity: u32,
    /// CONDSTORE HIGHESTMODSEQ, when the server supports it.
    pub highest_modseq: Option<u64>,
}

impl Store {
    /// Replaces an account's folder list, in tree order, and forgets the
    /// messages of folders that are gone.
    pub fn set_account_folders(&self, account: AccountId, folders: &[AccountFolder]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM account_folder WHERE account = ?1",
            params![account.0],
        )?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO account_folder
                    (account, mailbox, name, depth, position, selectable, unread, total,
                     subscribed, delimiter)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?;
            for (i, f) in folders.iter().enumerate() {
                stmt.execute(params![
                    account.0,
                    f.mailbox,
                    f.name,
                    f.depth,
                    i as u32,
                    f.selectable,
                    f.unread,
                    f.total,
                    f.subscribed,
                    f.delimiter
                ])?;
            }
        }
        // Trash and spam are no own folders, but their mail shows when
        // they are opened.
        tx.execute(
            "DELETE FROM message WHERE account = ?1 AND folder = '' AND mailbox <> 'INBOX'
               AND mailbox NOT IN (SELECT mailbox FROM account_folder WHERE account = ?1)
               AND mailbox NOT IN (SELECT mailbox FROM folder_role WHERE account = ?1)
               AND mailbox NOT IN (SELECT value FROM setting WHERE key IN (?2, ?3))",
            params![
                account.0,
                format!("account.{}.junk", account.0),
                format!("account.{}.trash", account.0)
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Lists a folder just made, after the others, until the next look at
    /// the server puts it in its place.
    pub fn add_account_folder(&self, account: AccountId, folder: &AccountFolder) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO account_folder
                (account, mailbox, name, depth, position, selectable, unread, total,
                 subscribed, delimiter)
             VALUES (?1, ?2, ?3, ?4,
                     (SELECT COALESCE(MAX(position) + 1, 0) FROM account_folder WHERE account = ?1),
                     ?5, ?6, ?7, ?8, ?9)",
            params![
                account.0,
                folder.mailbox,
                folder.name,
                folder.depth,
                folder.selectable,
                folder.unread,
                folder.total,
                folder.subscribed,
                folder.delimiter
            ],
        )?;
        Ok(())
    }

    /// An account's own folders (not Inbox, Sent, Archive, Drafts, Trash
    /// or Junk), in the server's tree order, siblings in the order the
    /// person dragged them into.
    pub fn account_folders(&self, account: AccountId) -> Result<Vec<AccountFolder>> {
        let mut stmt = self.conn.prepare(
            "SELECT f.mailbox, f.name, f.depth, f.selectable, f.unread, f.total, o.rank,
                    f.subscribed, f.delimiter
               FROM account_folder f
               LEFT JOIN folder_order o ON o.account = f.account AND o.mailbox = f.mailbox
              WHERE f.account = ?1 ORDER BY f.position",
        )?;
        let rows = stmt.query_map(params![account.0], |r| {
            Ok((
                AccountFolder {
                    mailbox: r.get(0)?,
                    name: shown_folder_name(r.get(1)?),
                    depth: r.get(2)?,
                    selectable: r.get(3)?,
                    unread: r.get(4)?,
                    total: r.get(5)?,
                    subscribed: r.get(7)?,
                    delimiter: r.get(8)?,
                },
                r.get::<_, Option<i64>>(6)?,
            ))
        })?;
        let rows = rows.collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(arrange(&rows))
    }

    /// Keeps the order the person gave some sibling folders (each with
    /// its subfolders under it), first to last.
    pub fn set_folder_order(&self, account: AccountId, mailboxes: &[String]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO folder_order (account, mailbox, rank) VALUES (?1, ?2, ?3)",
            )?;
            for (i, mailbox) in mailboxes.iter().enumerate() {
                stmt.execute(params![account.0, mailbox, i as i64])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Remembers the account's spam folder, by its server name, or that
    /// it has none.
    pub fn set_junk_mailbox(&self, account: AccountId, mailbox: Option<&str>) -> Result<()> {
        self.set_setting(
            &format!("account.{}.junk", account.0),
            mailbox.unwrap_or_default(),
        )
    }

    /// The account's spam folder, once a sync found one.
    pub fn junk_mailbox(&self, account: AccountId) -> Result<Option<String>> {
        Ok(self
            .setting(&format!("account.{}.junk", account.0))?
            .filter(|m| !m.is_empty()))
    }

    /// Remembers which server folder of an account has a job, and files
    /// the messages already cached there.
    pub fn set_folder_role(&self, account: AccountId, folder: Folder, mailbox: &str) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO folder_role (account, role, mailbox) VALUES (?1, ?2, ?3)
             ON CONFLICT (account, role) DO UPDATE SET mailbox = excluded.mailbox",
            params![account.0, folder.tag(), mailbox],
        )?;
        tx.execute(
            "UPDATE message SET folder = '' WHERE account = ?1 AND folder = ?2 AND mailbox <> ?3",
            params![account.0, folder.tag(), mailbox],
        )?;
        tx.execute(
            "UPDATE message SET folder = ?2 WHERE account = ?1 AND mailbox = ?3",
            params![account.0, folder.tag(), mailbox],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The server folder of an account that has a job, once found.
    pub fn folder_mailbox(&self, account: AccountId, folder: Folder) -> Result<Option<String>> {
        if folder == Folder::Inbox {
            return Ok(Some("INBOX".into()));
        }
        Ok(self
            .conn
            .query_row(
                "SELECT mailbox FROM folder_role WHERE account = ?1 AND role = ?2",
                params![account.0, folder.tag()],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn mailbox_state(&self, account: AccountId, mailbox: &str) -> Result<Option<MailboxState>> {
        Ok(self
            .conn
            .query_row(
                "SELECT uid_validity, highest_modseq FROM mailbox WHERE account = ?1 AND name = ?2",
                params![account.0, mailbox],
                |r| {
                    Ok(MailboxState {
                        uid_validity: r.get(0)?,
                        highest_modseq: r.get::<_, Option<i64>>(1)?.map(|m| m as u64),
                    })
                },
            )
            .optional()?)
    }

    pub fn set_mailbox_state(
        &self,
        account: AccountId,
        mailbox: &str,
        state: MailboxState,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO mailbox (account, name, uid_validity, highest_modseq) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (account, name) DO UPDATE SET
                uid_validity = excluded.uid_validity, highest_modseq = excluded.highest_modseq",
            params![
                account.0,
                mailbox,
                state.uid_validity,
                state.highest_modseq.map(|m| m as i64)
            ],
        )?;
        Ok(())
    }

    /// Whether a folder is as its last complete sync left it: the same
    /// UIDVALIDITY, UIDNEXT and number of messages on the server, and as
    /// many here. Then no message came or went (a new one moves UIDNEXT,
    /// one gone lowers the number), and the folder needn't be listed.
    pub fn mailbox_unchanged(
        &self,
        account: AccountId,
        mailbox: &str,
        uid_validity: u32,
        uid_next: Option<u32>,
        messages: u32,
    ) -> Result<bool> {
        let Some(uid_next) = uid_next else {
            return Ok(false);
        };
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM mailbox_scan
                 WHERE account = ?1 AND mailbox = ?2 AND uid_validity = ?3
                   AND uid_next = ?4 AND messages = ?5)
               AND (SELECT COUNT(*) FROM message WHERE account = ?1 AND mailbox = ?2) = ?5",
            params![account.0, mailbox, uid_validity, uid_next, messages],
            |r| r.get(0),
        )?)
    }

    /// Notes what the server said of a folder when a sync of it ended
    /// complete (`Some`), or forgets it (`None`, so the next sync lists the
    /// folder again); and where the look at old flags has come to.
    pub fn set_mailbox_scan(
        &self,
        account: AccountId,
        mailbox: &str,
        seen: Option<(u32, u32, u32)>,
        flags_below: Option<u32>,
    ) -> Result<()> {
        let (uid_validity, uid_next, messages) = seen.unwrap_or((0, 0, u32::MAX));
        self.conn.execute(
            "INSERT INTO mailbox_scan (account, mailbox, uid_validity, uid_next, messages, flags_below)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (account, mailbox) DO UPDATE SET
                 uid_validity = excluded.uid_validity, uid_next = excluded.uid_next,
                 messages = excluded.messages, flags_below = excluded.flags_below",
            params![account.0, mailbox, uid_validity, uid_next, messages, flags_below],
        )?;
        Ok(())
    }
}

/// Folders in tree order, each run of siblings sorted by the rank the
/// person gave them (unranked ones after, in the server's order), every
/// folder still followed by its subfolders.
fn arrange(rows: &[(AccountFolder, Option<i64>)]) -> Vec<AccountFolder> {
    let mut out = Vec::with_capacity(rows.len());
    arrange_into(rows, &mut out);
    out
}

fn arrange_into(rows: &[(AccountFolder, Option<i64>)], out: &mut Vec<AccountFolder>) {
    let Some(top) = rows.iter().map(|(f, _)| f.depth).min() else {
        return;
    };
    // Each sibling with the folders under it, up to the next sibling.
    let mut blocks: Vec<&[(AccountFolder, Option<i64>)]> = Vec::new();
    let mut start = 0;
    for i in 1..=rows.len() {
        if i == rows.len() || rows[i].0.depth <= top {
            blocks.push(&rows[start..i]);
            start = i;
        }
    }
    blocks.sort_by_key(|b| b[0].1.map_or((1, 0), |rank| (0, rank)));
    for block in blocks {
        out.push(block[0].0.clone());
        arrange_into(&block[1..], out);
    }
}
