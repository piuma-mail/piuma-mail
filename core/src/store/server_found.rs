//! Messages a server's search found, outside what the sync covers.

use std::collections::HashSet;

use rusqlite::params;

use super::{Result, Store, OUTSIDE_SYNC};
use crate::model::AccountId;

impl Store {
    /// Notes messages a server search brought to this device, with their
    /// folder's UIDVALIDITY (0 where ids don't change, as with JMAP): the
    /// database's growth rules can tell them from synced mail, and
    /// [`Self::forget_renumbered_found`] from mail of a renumbered folder.
    pub fn note_server_found(
        &self,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        uid_validity: u32,
    ) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO server_found (account, mailbox, uid, uid_validity, found_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (account, mailbox, uid) DO UPDATE SET
                    uid_validity = excluded.uid_validity, found_at = excluded.found_at",
            )?;
            let mut hide = tx.prepare_cached(&format!(
                "UPDATE message SET hidden = {OUTSIDE_SYNC}
                  WHERE account = ?1 AND mailbox = ?2 AND uid = ?3 AND hidden = 0"
            ))?;
            let now = crate::pending::now();
            for uid in uids {
                stmt.execute(params![account.0, mailbox, uid, uid_validity, now])?;
                hide.execute(params![account.0, mailbox, uid])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Restarts the days kept ([`KEEP_SERVER_FOUND_DAYS`]) of messages a
    /// server search found again, already here as found mail: looked up
    /// just now, they aren't let go of days early. Messages the sync
    /// brought (not in `server_found`) are left as they are. Returns how
    /// many were found mail.
    pub fn refresh_server_found(
        &self,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
    ) -> Result<usize> {
        let tx = self.conn.unchecked_transaction()?;
        let mut refreshed = 0;
        {
            let mut stmt = tx.prepare_cached(
                "UPDATE server_found SET found_at = ?4
                  WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            )?;
            let now = crate::pending::now();
            for uid in uids {
                refreshed += stmt.execute(params![account.0, mailbox, uid, now])?;
            }
        }
        tx.commit()?;
        Ok(refreshed)
    }

    /// The messages of a folder a server search brought, not its sync.
    pub fn server_found_uids(&self, account: AccountId, mailbox: &str) -> Result<HashSet<u32>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT uid FROM server_found WHERE account = ?1 AND mailbox = ?2")?;
        let rows = stmt.query_map(params![account.0, mailbox], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Takes the messages a server search brought into a folder into its
    /// synced mail once the sync has reached them (`from` and newer: the
    /// sync goes newest first), or all of them when the whole folder is
    /// synced (`from` = 0). They then show in the folder's list like the
    /// rest, and the growth rules treat them as synced mail.
    pub fn adopt_server_found(
        &self,
        account: AccountId,
        mailbox: &str,
        from: u32,
    ) -> Result<usize> {
        self.adopt_found_where(account, mailbox, "uid >= ?3", from)
    }

    /// As [`Self::adopt_server_found`], for these messages (JMAP: those the
    /// sync of the folder listed).
    pub fn adopt_server_found_uids(
        &self,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
    ) -> Result<usize> {
        let mut n = 0;
        for uid in uids {
            n += self.adopt_found_where(account, mailbox, "uid = ?3", *uid)?;
        }
        Ok(n)
    }

    fn adopt_found_where(
        &self,
        account: AccountId,
        mailbox: &str,
        which: &str,
        value: u32,
    ) -> Result<usize> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            &format!(
                "UPDATE message SET hidden = 0
                  WHERE account = ?1 AND mailbox = ?2 AND hidden = {OUTSIDE_SYNC} AND uid IN
                    (SELECT uid FROM server_found WHERE account = ?1 AND mailbox = ?2 AND {which})"
            ),
            params![account.0, mailbox, value],
        )?;
        let n = tx.execute(
            &format!("DELETE FROM server_found WHERE account = ?1 AND mailbox = ?2 AND {which}"),
            params![account.0, mailbox, value],
        )?;
        tx.commit()?;
        Ok(n)
    }

    /// Forgets the messages a server search kept in a folder whose
    /// UIDVALIDITY changed since: their numbers name other messages now.
    /// Returns how many went.
    pub fn forget_renumbered_found(
        &self,
        account: AccountId,
        mailbox: &str,
        uid_validity: u32,
    ) -> Result<usize> {
        Ok(self.conn.execute(
            "DELETE FROM message WHERE account = ?1 AND mailbox = ?2 AND uid IN
                (SELECT uid FROM server_found
                  WHERE account = ?1 AND mailbox = ?2 AND uid_validity <> ?3)",
            params![account.0, mailbox, uid_validity],
        )?)
    }
}
