//! Groups of addresses (their mail in one place), and the contact groups
//! one writes to.

use rusqlite::{params, OptionalExtension};

use super::{Result, Store};
use crate::groups::{AddressGroup, GroupAddress};
use crate::model::AccountId;

impl Store {
    /// Every contact group, by name.
    pub fn contact_groups(&self) -> Result<Vec<crate::contact_groups::ContactGroup>> {
        let mut stmt = self.conn.prepare(
            "SELECT uid, name, addresses FROM contact_group WHERE deleted = 0
              ORDER BY name COLLATE NOCASE, uid",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(crate::contact_groups::ContactGroup {
                uid: r.get(0)?,
                name: r.get(1)?,
                addresses: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default(),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Keeps a contact group, a new one when its uid is empty, with its
    /// addresses tidied. Returns its uid.
    pub fn save_contact_group(
        &self,
        group: &crate::contact_groups::ContactGroup,
        now: i64,
    ) -> Result<String> {
        let uid = if group.uid.is_empty() {
            crate::contact_groups::new_uid()
        } else {
            group.uid.clone()
        };
        let addresses = crate::contact_groups::tidy(&group.addresses);
        self.conn.execute(
            "INSERT INTO contact_group (uid, name, addresses, updated_at, deleted)
             VALUES (?1, ?2, ?3, ?4, 0)
             ON CONFLICT (uid) DO UPDATE SET name = excluded.name,
                 addresses = excluded.addresses, updated_at = excluded.updated_at, deleted = 0",
            params![
                uid,
                group.name.trim(),
                serde_json::to_string(&addresses).unwrap_or_else(|_| "[]".into()),
                now,
            ],
        )?;
        Ok(uid)
    }

    /// Deletes a contact group. Its row stays, marked deleted and
    /// emptied, so a merge with another device sees it went.
    pub fn delete_contact_group(&self, uid: &str, now: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE contact_group SET deleted = 1, addresses = '[]', updated_at = ?2 WHERE uid = ?1",
            params![uid, now],
        )?;
        Ok(())
    }

    /// Every group, in order, with its addresses.
    pub fn address_groups(&self) -> Result<Vec<AddressGroup>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, name, color, signature, send_from, separate_inbox, notify
             FROM address_group ORDER BY position, id",
        )?;
        let mut groups: Vec<AddressGroup> = stmt
            .query_map([], |r| {
                Ok(AddressGroup {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    color: r.get(2)?,
                    signature: r.get(3)?,
                    send_from: r.get(4)?,
                    separate_inbox: r.get(5)?,
                    notify: r.get(6)?,
                    addresses: Vec::new(),
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        let mut stmt = self.conn.prepare_cached(
            "SELECT account, email FROM group_address WHERE grp = ?1 ORDER BY position, rowid",
        )?;
        for g in &mut groups {
            g.addresses = stmt
                .query_map(params![g.id], |r| {
                    Ok(GroupAddress {
                        account: AccountId(r.get(0)?),
                        email: r.get(1)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
        }
        Ok(groups)
    }

    /// Keeps a group, a new one (last) when its id is 0, with exactly its
    /// addresses: one taken from another group leaves that one. Returns
    /// its id.
    pub fn save_address_group(&mut self, g: &AddressGroup) -> Result<i64> {
        let tx = self.conn.transaction()?;
        let changed = if g.id != 0 {
            tx.execute(
                "UPDATE address_group SET name = ?2, color = ?3, signature = ?4, send_from = ?5,
                    separate_inbox = ?6, notify = ?7 WHERE id = ?1",
                params![
                    g.id,
                    g.name,
                    g.color,
                    g.signature,
                    g.send_from,
                    g.separate_inbox,
                    g.notify
                ],
            )?
        } else {
            0
        };
        let id = if changed > 0 {
            g.id
        } else {
            tx.execute(
                "INSERT INTO address_group
                    (name, color, signature, send_from, separate_inbox, notify, position)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6,
                         (SELECT COALESCE(MAX(position), -1) + 1 FROM address_group))",
                params![
                    g.name,
                    g.color,
                    g.signature,
                    g.send_from,
                    g.separate_inbox,
                    g.notify
                ],
            )?;
            tx.last_insert_rowid()
        };
        tx.execute("DELETE FROM group_address WHERE grp = ?1", params![id])?;
        for (i, a) in g.addresses.iter().enumerate() {
            tx.execute(
                "INSERT OR REPLACE INTO group_address (grp, account, email, position)
                 VALUES (?1, ?2, ?3, ?4)",
                params![id, a.account.0, a.email.trim().to_lowercase(), i as i64],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    pub fn delete_address_group(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM address_group WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Whether mail with these recipients makes notices: not when the
    /// address it was written to is in a group with notices off.
    pub fn notifies(&self, account: AccountId, recipients: &str) -> Result<bool> {
        let own = self.own_addresses(account)?;
        let Some(to) =
            crate::groups::written_to(&own, recipients).or(own.first().map(String::as_str))
        else {
            return Ok(true);
        };
        Ok(self
            .conn
            .query_row(
                "SELECT g.notify FROM group_address ga JOIN address_group g ON g.id = ga.grp
                 WHERE ga.account = ?1 AND ga.email = ?2",
                params![account.0, to],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(true))
    }

    /// The group an address is in, if any.
    pub fn group_of(&self, email: &str) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row(
                "SELECT grp FROM group_address WHERE email = ?1",
                params![email.trim()],
                |r| r.get(0),
            )
            .optional()?)
    }
}
