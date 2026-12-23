//! Searching the mail, its files and its people, and the searches kept.

use rusqlite::{params, OptionalExtension};

use super::bodies::row_to_attachment;
use super::messages::row_to_summary;
use super::{Attachment, Person, Result, Store, LIVE, PEOPLE};
use crate::model::{AccountId, MessageSummary};
use crate::search::Query;

/// The setting with the recent searches, one per line.
const RECENT_SEARCHES: &str = "search.recent";

/// How many recent searches are kept.
pub const RECENT_SEARCHES_KEPT: usize = 5;

impl Store {
    /// Messages matching a search, newest first, with how many match in
    /// all. Hidden messages are left out.
    pub fn search(&self, query: &Query, limit: u32) -> Result<Found> {
        if query.is_empty() {
            return Ok(Found::default());
        }
        let crate::search::Where { sql, args, fts } =
            query.sql(" FROM message m", &self.search_folders(query)?);
        let total: u32 = self.conn.query_row(
            &format!("SELECT COUNT(*){sql}"),
            rusqlite::params_from_iter(&args),
            |r| r.get(0),
        )?;
        // The page first, by rowid alone; then each row with its
        // snippet: snippet() for every match before the sort was most of
        // the time of a common word.
        let mut page_args = args.clone();
        page_args.push(limit.into());
        let rowids: Vec<i64> = {
            let mut stmt = self.conn.prepare(&format!(
                "SELECT m.rowid {sql}
                 ORDER BY m.received_at DESC, m.account, m.uid DESC
                 LIMIT ?{}",
                page_args.len()
            ))?;
            let rows = stmt.query_map(rusqlite::params_from_iter(&page_args), |r| r.get(0))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        let (snippet, from, at) = if fts {
            (
                "snippet(message_fts, 3, char(2), char(3), '…', 14)",
                " FROM message m JOIN message_fts ON message_fts.rowid = m.rowid
                  WHERE message_fts MATCH ?1 AND m.rowid = ?2",
                2,
            )
        } else {
            ("''", " FROM message m WHERE m.rowid = ?1", 1)
        };
        let mut stmt = self.conn.prepare(&format!(
            "SELECT m.account, m.mailbox, m.uid, m.from_name, m.from_email, m.subject, m.preview,
                    m.received_at, m.flags, m.message_id, m.refs, m.reply_to, m.to_list, {snippet},
                    EXISTS (SELECT 1 FROM attachment x
                            WHERE x.account = m.account AND x.mailbox = m.mailbox AND x.uid = m.uid)
             {from}"
        ))?;
        let mut hits = Vec::with_capacity(rowids.len());
        for rowid in rowids {
            let row = |r: &rusqlite::Row| {
                let snippet: String = r.get(13)?;
                Ok(Hit {
                    message: row_to_summary(r)?,
                    // A body snippet only says something when the body matched.
                    snippet: if snippet.contains('\u{2}') {
                        without_quote_marks(&snippet)
                    } else {
                        String::new()
                    },
                    files: r.get(14)?,
                })
            };
            let hit = if at == 2 {
                stmt.query_row(params![args[0], rowid], row)
            } else {
                stmt.query_row(params![rowid], row)
            }
            .optional()?;
            hits.extend(hit);
        }
        Ok(Found { total, hits })
    }

    /// The files of the messages a search finds, newest message first.
    pub fn search_files(
        &self,
        query: &Query,
        limit: u32,
    ) -> Result<Vec<(MessageSummary, Attachment)>> {
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let crate::search::Where { sql, mut args, .. } = query.sql(
            " FROM message m JOIN attachment a USING (account, mailbox, uid)",
            &self.search_folders(query)?,
        );
        args.push(limit.into());
        let mut stmt = self.conn.prepare(&format!(
            "SELECT m.account, m.mailbox, m.uid, m.from_name, m.from_email, m.subject, m.preview,
                    m.received_at, m.flags, m.message_id, m.refs, m.reply_to, m.to_list,
                    a.part, a.name, a.mime, a.size, a.section, a.encoding
             {sql}
             ORDER BY m.received_at DESC, m.account, m.uid DESC, a.part
             LIMIT ?{}",
            args.len()
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(&args), |r| {
            Ok((row_to_summary(r)?, row_to_attachment(r, 13)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Senders whose name or address matches the search's words, the ones
    /// with the most messages first.
    pub fn search_people(&self, query: &Query, limit: u32) -> Result<Vec<Person>> {
        let Some(expr) = query.people_fts() else {
            return Ok(Vec::new());
        };
        let mut stmt = self.conn.prepare(&format!(
            "SELECT MAX(m.from_name), lower(m.from_email), COUNT(*)
             FROM message m JOIN message_fts ON message_fts.rowid = m.rowid
             WHERE message_fts MATCH ?1 AND m.hidden = 0 AND {PEOPLE}
             GROUP BY lower(m.from_email)
             ORDER BY COUNT(*) DESC, MAX(m.received_at) DESC
             LIMIT ?2"
        ))?;
        let people = stmt
            .query_map(params![expr, limit], |r| {
                Ok(Person {
                    name: r.get(0)?,
                    email: r.get(1)?,
                    messages: r.get(2)?,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        Ok(people)
    }

    /// What was searched lately, the newest first.
    pub fn recent_searches(&self) -> Result<Vec<String>> {
        Ok(self
            .setting(RECENT_SEARCHES)?
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(str::to_owned)
            .collect())
    }

    /// Keeps a search at the top of the recent ones (at most
    /// [`RECENT_SEARCHES_KEPT`]), or with `forget` takes it out.
    pub fn note_search(&self, query: &str, forget: bool) -> Result<()> {
        let query = query.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut recent = self.recent_searches()?;
        recent.retain(|q| *q != query);
        if !forget && !query.is_empty() {
            recent.insert(0, query);
        }
        recent.truncate(RECENT_SEARCHES_KEPT);
        self.set_setting(RECENT_SEARCHES, &recent.join("\n"))
    }

    /// Forgets every recent search.
    pub fn clear_searches(&self) -> Result<()> {
        self.set_setting(RECENT_SEARCHES, "")
    }

    /// How many messages on this device a search looks through: all of
    /// them, or one account's with `account:`, or one group's with `group:`.
    pub fn indexed(&self, query: &Query) -> Result<u32> {
        if query.account().is_none() && query.group().is_none() {
            // Every row, counted on the smallest index, less the ones
            // hidden for an undo from their own small one.
            return Ok(self.conn.query_row(
                "SELECT (SELECT COUNT(*) FROM message)
                      - (SELECT COUNT(*) FROM message WHERE hidden = 1)",
                [],
                |r| r.get(0),
            )?);
        }
        let group = query
            .group()
            .map_or(String::new(), |g| crate::groups::Within::Group(g).sql());
        Ok(self.conn.query_row(
            &format!(
                "SELECT COUNT(*) FROM message m
                 WHERE m.hidden IN (0, 2) AND (?1 IS NULL OR m.account IN
                    (SELECT id FROM account WHERE lower(name) = lower(?1) OR lower(email) = lower(?1))){group}"
            ),
            params![query.account()],
            |r| r.get(0),
        )?)
    }

    /// Where each folder a search names with `in:` is.
    fn search_folders(&self, query: &Query) -> Result<crate::search::Folders> {
        let mut out = crate::search::Folders::new();
        for f in query.folders() {
            let places = self.folders_named(f)?;
            out.insert(
                crate::search::folder_key(f),
                places.into_iter().map(|(a, m)| (a.0, m)).collect(),
            );
        }
        Ok(out)
    }

    /// The folders an `in:` value names, in every account: a job (`inbox`,
    /// `sent`, `archive`, `drafts`, `snoozed`, `spam`), or a folder by its
    /// name, its path ("Clients/Acme") or its server name, in any case.
    pub fn folders_named(&self, value: &str) -> Result<Vec<(AccountId, String)>> {
        use crate::search::folder_key;
        let key = folder_key(value);
        let mut out: Vec<(AccountId, String)> = Vec::new();
        if key.is_empty() {
            return Ok(out);
        }
        let mut add = |a: AccountId, m: String| {
            if !out.iter().any(|(x, y)| *x == a && *y == m) {
                out.push((a, m));
            }
        };
        let accounts: Vec<AccountId> = self
            .conn
            .prepare("SELECT id FROM account ORDER BY id")?
            .query_map([], |r| Ok(AccountId(r.get(0)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut roles = self
            .conn
            .prepare("SELECT role, mailbox FROM folder_role WHERE account = ?1")?;
        for a in accounts {
            if key == "inbox" {
                add(a, "INBOX".into());
            }
            for row in roles.query_map(params![a.0], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })? {
                let (role, mailbox) = row?;
                if role == key || folder_key(&mailbox) == key {
                    add(a, mailbox);
                }
            }
            if let Some(junk) = self.junk_mailbox(a)? {
                if matches!(key.as_str(), "spam" | "junk") || folder_key(&junk) == key {
                    add(a, junk);
                }
            }
            let mut path: Vec<String> = Vec::new();
            for f in self.account_folders(a)? {
                path.truncate(f.depth as usize);
                path.push(f.name.clone());
                if f.selectable
                    && (folder_key(&path.join("/")) == key
                        || folder_key(&f.name) == key
                        || folder_key(&f.mailbox) == key)
                {
                    add(a, f.mailbox);
                }
            }
        }
        Ok(out)
    }

    /// The messages at these places as search hits, newest first; ones
    /// gone or hidden meanwhile are left out.
    pub fn search_hits_at(&self, at: &[(AccountId, String, u32)]) -> Result<Vec<Hit>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT m.account, m.mailbox, m.uid, m.from_name, m.from_email, m.subject, m.preview,
                    m.received_at, m.flags, m.message_id, m.refs, m.reply_to, m.to_list,
                    EXISTS (SELECT 1 FROM attachment x
                            WHERE x.account = m.account AND x.mailbox = m.mailbox AND x.uid = m.uid)
               FROM message m
              WHERE m.account = ?1 AND m.mailbox = ?2 AND m.uid = ?3 AND m.hidden IN (0, 2)
                {LIVE}"
        ))?;
        let mut hits: Vec<Hit> = Vec::new();
        for (account, mailbox, uid) in at {
            let hit = stmt
                .query_row(params![account.0, mailbox, uid], |r| {
                    Ok(Hit {
                        message: row_to_summary(r)?,
                        snippet: String::new(),
                        files: r.get(13)?,
                    })
                })
                .optional()?;
            if let Some(hit) = hit {
                let m = &hit.message;
                // One message in two folders (Gmail keeps it in the inbox
                // and All Mail) shows once: where it came first, and the
                // inbox comes first.
                let id = &m.reply.message_id;
                if !hits.iter().any(|h| {
                    h.message.account == m.account
                        && ((h.message.mailbox == m.mailbox && h.message.uid == m.uid)
                            || (!id.is_empty() && h.message.reply.message_id == *id))
                }) {
                    hits.push(hit);
                }
            }
        }
        hits.sort_by(|a, b| {
            (b.message.received_at, a.message.account, b.message.uid).cmp(&(
                a.message.received_at,
                b.message.account,
                a.message.uid,
            ))
        });
        Ok(hits)
    }

    /// The saved searches, in the person's order.
    pub fn saved_searches(&self) -> Result<Vec<SavedSearch>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, uuid, name, query FROM saved_search ORDER BY position, id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(SavedSearch {
                id: r.get(0)?,
                uuid: r.get(1)?,
                name: r.get(2)?,
                query: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Saves a search under a name, last; a search already saved under
    /// that name (in any case) gets the new query instead. Returns its id.
    pub fn save_search(&self, name: &str, query: &str) -> Result<i64> {
        let name = name.trim();
        let query = query.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut uuid = [0u8; 16];
        getrandom::fill(&mut uuid).expect("the system has randomness");
        let uuid: String = uuid.iter().map(|b| format!("{b:02x}")).collect();
        Ok(self.conn.query_row(
            "INSERT INTO saved_search (uuid, name, query, position, updated_at)
             VALUES (?1, ?2, ?3, (SELECT COALESCE(MAX(position), 0) + 1 FROM saved_search), ?4)
             ON CONFLICT (name) DO UPDATE SET query = excluded.query, updated_at = excluded.updated_at
             RETURNING id",
            params![uuid, name, query, crate::pending::now()],
            |r| r.get(0),
        )?)
    }

    /// Renames a saved search. False when another one has that name.
    pub fn rename_saved_search(&self, id: i64, name: &str) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE saved_search SET name = ?2, updated_at = ?3
              WHERE id = ?1 AND NOT EXISTS
                (SELECT 1 FROM saved_search WHERE name = ?2 AND id <> ?1)",
            params![id, name.trim(), crate::pending::now()],
        )?;
        Ok(changed > 0)
    }

    /// Forgets a saved search.
    pub fn delete_saved_search(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM saved_search WHERE id = ?1", params![id])?;
        Ok(())
    }
}

/// A search kept under a name, shown in the sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedSearch {
    pub id: i64,
    /// The same on every device, for the sync space to carry it later.
    pub uuid: String,
    pub name: String,
    /// What was typed, operators included.
    pub query: String,
}

/// A search's answer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    /// How many messages match in all; `hits` holds the newest of them.
    pub total: u32,
    pub hits: Vec<Hit>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub message: MessageSummary,
    /// Where the body matched, with each match between `\u{2}` and
    /// `\u{3}`. Empty when the body didn't match.
    pub snippet: String,
    /// Whether it came with files.
    pub files: bool,
}

/// A body snippet without the `>` that mark quoted replies: the body is
/// indexed as one run of words, so they show as "you! > > > >".
pub(super) fn without_quote_marks(snippet: &str) -> String {
    snippet
        .split(' ')
        .filter(|w| w.is_empty() || !w.chars().all(|c| c == '>'))
        .collect::<Vec<_>>()
        .join(" ")
}
