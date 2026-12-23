//! Signatures, and the templates for compose's "/".

use rusqlite::params;

use super::{Result, Store};
use crate::model::AccountId;
use crate::signature::{Accent, Logo, Signature, Template};

/// A template for compose's "/": a name, and the subject and text it puts
/// in a message.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MessageTemplate {
    /// 0 for one not kept yet.
    pub id: i64,
    pub name: String,
    pub subject: String,
    pub body: String,
}

impl Store {
    /// Every signature, by account and then in the order they were made.
    pub fn signatures(&self) -> Result<Vec<Signature>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, account, label, template, name, role, company, phone, website,
                    accent, logo_mime, logo, for_new, for_replies
             FROM signature ORDER BY account, id",
        )?;
        let rows = stmt.query_map([], |r| {
            let mime: Option<String> = r.get(10)?;
            let data: Option<Vec<u8>> = r.get(11)?;
            Ok(Signature {
                id: r.get(0)?,
                account: AccountId(r.get(1)?),
                label: r.get(2)?,
                template: Template::from_tag(&r.get::<_, String>(3)?),
                name: r.get(4)?,
                role: r.get(5)?,
                company: r.get(6)?,
                phone: r.get(7)?,
                website: r.get(8)?,
                accent: Accent::from_tag(&r.get::<_, String>(9)?),
                logo: match (mime, data) {
                    (Some(mime), Some(data)) => Some(Logo { mime, data }),
                    _ => None,
                },
                for_new: r.get(12)?,
                for_replies: r.get(13)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Stores a signature, new when its id is 0, and returns its id. When
    /// it becomes the account's signature for new emails or for replies,
    /// the one that had that job loses it.
    pub fn save_signature(&mut self, s: &Signature) -> Result<i64> {
        let tx = self.conn.transaction()?;
        let (mime, data) = match &s.logo {
            Some(l) => (Some(l.mime.as_str()), Some(l.data.as_slice())),
            None => (None, None),
        };
        let id = if s.id == 0 {
            tx.execute(
                "INSERT INTO signature (account, label, template, name, role, company, phone,
                                        website, accent, logo_mime, logo, for_new, for_replies)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    s.account.0,
                    s.label,
                    s.template.tag(),
                    s.name,
                    s.role,
                    s.company,
                    s.phone,
                    s.website,
                    s.accent.tag(),
                    mime,
                    data,
                    s.for_new,
                    s.for_replies
                ],
            )?;
            tx.last_insert_rowid()
        } else {
            tx.execute(
                "UPDATE signature SET account = ?2, label = ?3, template = ?4, name = ?5,
                        role = ?6, company = ?7, phone = ?8, website = ?9, accent = ?10,
                        logo_mime = ?11, logo = ?12, for_new = ?13, for_replies = ?14
                 WHERE id = ?1",
                params![
                    s.id,
                    s.account.0,
                    s.label,
                    s.template.tag(),
                    s.name,
                    s.role,
                    s.company,
                    s.phone,
                    s.website,
                    s.accent.tag(),
                    mime,
                    data,
                    s.for_new,
                    s.for_replies
                ],
            )?;
            s.id
        };
        if s.for_new {
            tx.execute(
                "UPDATE signature SET for_new = 0 WHERE account = ?1 AND id <> ?2",
                params![s.account.0, id],
            )?;
        }
        if s.for_replies {
            tx.execute(
                "UPDATE signature SET for_replies = 0 WHERE account = ?1 AND id <> ?2",
                params![s.account.0, id],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    pub fn delete_signature(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM signature WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Every template, the ones used last first, then by name.
    pub fn message_templates(&self) -> Result<Vec<MessageTemplate>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, name, subject, body FROM message_template
             ORDER BY used_at DESC, name COLLATE NOCASE, id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(MessageTemplate {
                id: r.get(0)?,
                name: r.get(1)?,
                subject: r.get(2)?,
                body: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Keeps a template, a new one when its id is 0. Returns its id.
    pub fn save_message_template(&self, t: &MessageTemplate) -> Result<i64> {
        if t.id != 0 {
            let changed = self.conn.execute(
                "UPDATE message_template SET name = ?2, subject = ?3, body = ?4 WHERE id = ?1",
                params![t.id, t.name, t.subject, t.body],
            )?;
            if changed > 0 {
                return Ok(t.id);
            }
        }
        self.conn.execute(
            "INSERT INTO message_template (name, subject, body) VALUES (?1, ?2, ?3)",
            params![t.name, t.subject, t.body],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn delete_message_template(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM message_template WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Notes that a template was just put in a message, so it lists first.
    pub fn message_template_used(&self, id: i64, now: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE message_template SET used_at = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        Ok(())
    }

    pub fn signature(&self, id: i64) -> Result<Option<Signature>> {
        Ok(self.signatures()?.into_iter().find(|s| s.id == id))
    }
}
