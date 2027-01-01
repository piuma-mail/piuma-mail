//! The store's side of the sync space: its synced tables as rows with
//! global ids ([crate::space_merge]), and the rows another device won,
//! put in. Local ids never leave the device; references travel as global
//! ids and come back as this device's own.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rusqlite::{params, OptionalExtension};
use serde_json::Value;

use super::senders::refile_inbox;
use super::{from_json, to_json, Result, Store, StoreError};
use crate::space_merge::{self, Base, Key, Local, Row, Tables, SECRETS, SYNCED};
use crate::AccountId;

/// Where the space's bookkeeping is kept, in `space_state`.
const STATE: &str = "local";

/// A password that came in from another device, for the keychain.
/// Carries its `gid` and expected keyed `digest` so the caller confirms
/// durable storage in the keychain before this device marks it known.
pub enum SecretIn {
    Account {
        gid: String,
        digest: String,
        account: AccountId,
        value: String,
    },
    /// A connected calendar's, by its id here.
    Calendar {
        gid: String,
        digest: String,
        source: i64,
        value: String,
    },
    /// An account's separate address-book sign-in ("Use another sign-in").
    Contacts {
        gid: String,
        digest: String,
        account: AccountId,
        value: String,
    },
}

impl std::fmt::Debug for SecretIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SecretIn::Account { account, .. } => write!(f, "SecretIn::Account({}, …)", account.0),
            SecretIn::Calendar { source, .. } => write!(f, "SecretIn::Calendar({source}, …)"),
            SecretIn::Contacts { account, .. } => {
                write!(f, "SecretIn::Contacts({}, …)", account.0)
            }
        }
    }
}

/// An account another device removed that this one keeps until the
/// person says: what would go with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub account: AccountId,
    pub email: String,
    /// Emails waiting in the outbox.
    pub outbox: u32,
    /// Drafts waiting to be uploaded.
    pub drafts: u32,
    /// Changes waiting for the server.
    pub pending: u32,
    /// It holds the space itself.
    pub home: bool,
}

/// What putting the merged rows in did.
#[derive(Debug, Default)]
pub struct Applied {
    /// Some row here changed.
    pub took: bool,
    pub secrets: Vec<SecretIn>,
    /// Accounts added here.
    pub added: Vec<AccountId>,
    /// Accounts the merged state removed, to remove here now.
    pub remove: Vec<AccountId>,
    /// Removals waiting for the person.
    pub held: Vec<Held>,
}

/// The local rowid of each synced row here, by "table/gid".
pub(crate) type Index = HashMap<String, i64>;

fn columns(conn: &rusqlite::Connection, table: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT name FROM pragma_table_info(?1)")?;
    let names = stmt
        .query_map([table], |r| r.get(0))?
        .collect::<std::result::Result<Vec<String>, _>>()?;
    Ok(names)
}

/// Whether an account another device removed waits for the person here:
/// mail, drafts or changes are still to leave with it, or it holds the
/// space (`home`).
fn must_ask(conn: &rusqlite::Connection, account: i64, home: Option<&str>) -> Result<bool> {
    let email: String =
        conn.query_row("SELECT email FROM account WHERE id = ?1", [account], |r| {
            r.get(0)
        })?;
    if home.is_some_and(|h| h.eq_ignore_ascii_case(&email)) {
        return Ok(true);
    }
    for t in ["outbox", "draft_waiting", "pending_change"] {
        let waiting: bool = conn.query_row(
            &format!("SELECT EXISTS (SELECT 1 FROM {t} WHERE account = ?1)"),
            [account],
            |r| r.get(0),
        )?;
        if waiting {
            return Ok(true);
        }
    }
    Ok(false)
}

impl Store {
    /// What this device keeps of the space; empty before the first round.
    pub fn space_local(&self) -> Result<Local> {
        let saved: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM space_state WHERE key = ?1",
                [STATE],
                |r| r.get(0),
            )
            .optional()?;
        // Nothing saved is a device that never synced (or one from before
        // per-row sync); something saved that doesn't read is damage, and an
        // error: taken for an empty state, it would trust whatever comes.
        match saved {
            None => Ok(Local::default()),
            Some(s) => serde_json::from_str(&s).map_err(|e| StoreError::SpaceState(e.to_string())),
        }
    }

    pub fn set_space_local(&self, local: &Local) -> Result<()> {
        let json = serde_json::to_string(local).expect("serializes");
        self.conn.execute(
            "INSERT OR REPLACE INTO space_state (key, value) VALUES (?1, ?2)",
            params![STATE, json],
        )?;
        Ok(())
    }

    /// Puts `json` in place of what this device keeps of the space, as
    /// damage would.
    #[cfg(test)]
    pub(crate) fn set_space_state_raw(&self, json: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO space_state (key, value) VALUES (?1, ?2)",
            params![STATE, json],
        )?;
        Ok(())
    }

    /// Sync is off here: what this device kept of the space goes, so a
    /// space joined later starts afresh.
    pub fn space_forget(&self) -> Result<()> {
        self.conn
            .execute_batch("DELETE FROM space_state; DELETE FROM space_map;")?;
        Ok(())
    }

    /// The synced rows here, as the space carries them, with their rowids.
    /// `secrets` are passwords by account address, or by
    /// `secret:calendar-<id>`. A row not yet named takes the name of a row
    /// in `joining` (the space, on the first look of a device that joins it)
    /// with the same content, each name once: the same row, from an earlier
    /// stay or made alike on both. Any other gets a name of its own, never
    /// one made from its local id, which a different row elsewhere may have.
    pub(crate) fn space_rows(
        &self,
        secrets: &[(String, String)],
        joining: Option<&Tables>,
    ) -> Result<(Tables, Index)> {
        let mut out = Tables::new();
        let mut index = Index::new();
        // rowid -> gid, by table, for references.
        let mut gids: HashMap<&str, HashMap<i64, String>> = HashMap::new();
        // An account being removed is gone for the space at once (its
        // address carries " (removed N)" meanwhile, which must never
        // travel): with it go the rows and settings that name it.
        let removing: BTreeSet<i64> = {
            let mut stmt = self.conn.prepare("SELECT account FROM account_removal")?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for spec in SYNCED {
            let cols = columns(&self.conn, spec.table)?;
            if cols.is_empty() {
                continue;
            }
            let mapped: HashMap<i64, String> = if spec.key == Key::Mapped {
                let mut stmt = self
                    .conn
                    .prepare("SELECT local, gid FROM space_map WHERE tbl = ?1")?;
                let rows = stmt
                    .query_map([spec.table], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                rows.into_iter()
                    .filter_map(|(l, g)| Some((l.parse().ok()?, g)))
                    .collect()
            } else {
                HashMap::new()
            };
            let mut stmt = self
                .conn
                .prepare(&format!("SELECT rowid, * FROM {}", spec.table))?;
            let names: Vec<String> = stmt.column_names().map(|s| s.to_string()).collect();
            let rows = stmt
                .query_map([], |r| {
                    let rowid: i64 = r.get(0)?;
                    let mut v = serde_json::Map::new();
                    for (i, name) in names.iter().enumerate().skip(1) {
                        v.insert(name.clone(), to_json(r.get_ref(i)?));
                    }
                    Ok((rowid, v))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            drop(stmt);
            let mut seen = HashMap::new();
            let mut taken: BTreeSet<String> = mapped.values().cloned().collect();
            let theirs = joining.and_then(|t| t.get(spec.table));
            'rows: for (rowid, mut v) in rows {
                if spec.table == "account" && removing.contains(&rowid) {
                    continue;
                }
                for col in spec.local {
                    v.remove(*col);
                }
                for (col, target) in spec.refs {
                    if let Some(id) = v.get(*col).and_then(Value::as_i64) {
                        match gids.get(target).and_then(|m| m.get(&id)) {
                            Some(g) => {
                                v.insert((*col).into(), g.clone().into());
                            }
                            // Points at a row that doesn't travel.
                            None => continue 'rows,
                        }
                    }
                }
                if spec.table == "setting" {
                    let key = v.get("key").and_then(Value::as_str).unwrap_or_default();
                    let accounts = gids.get("account");
                    let Some(key) = space_merge::setting_out(key, |id| accounts?.get(&id).cloned())
                    else {
                        continue;
                    };
                    v.insert("key".into(), key.into());
                }
                let gid = match spec.key {
                    Key::Natural(_) => match space_merge::natural_id(spec, &v) {
                        Some(g) => g,
                        None => continue,
                    },
                    Key::Mapped => match mapped.get(&rowid) {
                        Some(g) => g.clone(),
                        None => {
                            let g = theirs
                                .into_iter()
                                .flatten()
                                .find(|(g, r)| {
                                    !r.del
                                        && !taken.contains(*g)
                                        && space_merge::same_content(&r.v, &v)
                                })
                                .map_or_else(space_merge::new_id, |(g, _)| g.clone());
                            taken.insert(g.clone());
                            self.conn.execute(
                                "INSERT OR REPLACE INTO space_map (tbl, local, gid)
                                 VALUES (?1, ?2, ?3)",
                                params![spec.table, rowid.to_string(), g],
                            )?;
                            g
                        }
                    },
                };
                seen.insert(rowid, gid.clone());
                index.insert(Local::key(spec.table, &gid), rowid);
                out.entry(spec.table.to_owned()).or_default().insert(
                    gid,
                    Row {
                        s: space_merge::Stamp::default(),
                        del: false,
                        v,
                    },
                );
            }
            if spec.key == Key::Mapped {
                // Rows gone since: their names go with them.
                for (local, _) in mapped.iter().filter(|(l, _)| !seen.contains_key(l)) {
                    self.conn.execute(
                        "DELETE FROM space_map WHERE tbl = ?1 AND local = ?2",
                        params![spec.table, local.to_string()],
                    )?;
                }
            }
            gids.insert(spec.table, seen);
        }
        // Passwords, by their account's, calendar's, or address-book's global id.
        let accounts: HashMap<String, String> = out
            .get("account")
            .into_iter()
            .flatten()
            .filter_map(|(g, r)| Some((r.v.get("email")?.as_str()?.to_lowercase(), g.clone())))
            .collect();
        for (name, value) in secrets {
            let mut extra_home: Option<String> = None;
            let mut extra_user: Option<String> = None;
            let (gid, kind) = if let Some(id) = name.strip_prefix("secret:calendar-") {
                let Some(g) = id
                    .parse::<i64>()
                    .ok()
                    .and_then(|id| gids.get("calendar_source")?.get(&id).cloned())
                else {
                    continue;
                };
                (g, "calendar")
            } else if let Some(id) = name.strip_prefix("secret:contacts-") {
                let Some(acct_id) = id.parse::<i64>().ok() else {
                    continue;
                };
                let Some(g) = gids.get("account").and_then(|m| m.get(&acct_id)).cloned() else {
                    continue;
                };
                // Only sync an address-book password when this account
                // actually has a separate-sign-in address book, and carry
                // its home/username so receiving devices only apply it to
                // a matching sign-in.
                let book: Option<(String, String)> = self
                    .conn
                    .query_row(
                        "SELECT home, username FROM address_book
                         WHERE account = ?1 AND username != ''
                         ORDER BY id LIMIT 1",
                        [acct_id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                let Some((book_home, book_user)) = book else {
                    continue;
                };
                let cid = space_merge::contacts_secret_id(&g, &book_home, &book_user);
                extra_home = Some(book_home);
                extra_user = Some(book_user);
                (cid, "contacts")
            } else {
                match accounts.get(&name.to_lowercase()) {
                    Some(g) => (g.clone(), "account"),
                    None => continue,
                }
            };
            let mut v = serde_json::Map::new();
            v.insert("for".into(), kind.into());
            v.insert("value".into(), value.clone().into());
            if let Some(h) = extra_home {
                v.insert("home".into(), h.into());
            }
            if let Some(u) = extra_user {
                v.insert("username".into(), u.into());
            }
            out.entry(SECRETS.to_owned()).or_default().insert(
                gid,
                Row {
                    s: space_merge::Stamp::default(),
                    del: false,
                    v,
                },
            );
        }
        Ok((out, index))
    }

    /// Looks at the synced rows here and stamps what changed since the
    /// last look: new and changed rows, and tombstones for rows removed
    /// here. Passwords are compared by `digest(gid, value)`; their removal
    /// is never inferred (an account's removal removes them). A change made
    /// here goes on top of the newest version `remote` (the space) has of
    /// the row ([Local::rebase]). Before the first merge, rows the space
    /// already has are left to it. With `stale_before` (this device last
    /// merged before the space's horizon), a row stamped before it that
    /// the space no longer has was removed elsewhere, its tombstone dropped
    /// since: it is removed here too, not written back. Returns whether
    /// anything changed.
    #[allow(clippy::too_many_arguments)]
    pub fn space_scan(
        &mut self,
        local: &mut Local,
        secrets: &[(String, String)],
        digest: &dyn Fn(&str, &str) -> String,
        device: &str,
        now_ms: i64,
        remote: Option<&Tables>,
        stale_before: Option<i64>,
    ) -> Result<bool> {
        let adopt = remote.filter(|_| !local.started);
        let (mut rows, _) = self.space_rows(secrets, adopt)?;
        // What the tables hold only because they can't take the space's
        // value is no change: the space's stands.
        for (key, shown) in &local.shown {
            let Some((table, gid)) = key.split_once('/') else {
                continue;
            };
            let theirs = local.doc.get(table).and_then(|t| t.get(gid));
            let mine = rows.get_mut(table).and_then(|t| t.get_mut(gid));
            let (Some(theirs), Some(mine)) = (theirs, mine) else {
                continue;
            };
            for (col, here) in shown {
                if mine.v.get(col) == Some(here) {
                    if let Some(v) = theirs.v.get(col) {
                        mine.v.insert(col.clone(), v.clone());
                    }
                }
            }
        }
        // Accounts whose removal waits (for the person, or to be carried
        // out), with their password and rows: neither stamped nor removed.
        let held_accounts: BTreeSet<String> = local
            .held
            .keys()
            .chain(local.removing.iter())
            .cloned()
            .collect();
        let held: BTreeSet<String> = local
            .held
            .iter()
            .flat_map(|(a, rows)| {
                [Local::key("account", a), Local::key(SECRETS, a)]
                    .into_iter()
                    .chain(rows.iter().cloned())
            })
            .chain(
                local
                    .removing
                    .iter()
                    .flat_map(|a| [Local::key("account", a), Local::key(SECRETS, a)]),
            )
            .collect();
        // Their passwords, and their other rows whose removal came in with
        // the account's, wait as they are.
        let waits = |table: &str, gid: &str, row: &Row, prev: Option<&Row>| {
            (table == SECRETS || prev.is_some_and(|p| p.del))
                && space_merge::owner(table, gid, &row.v, &rows)
                    .is_some_and(|a| held_accounts.contains(&a))
        };
        // Columns an update added: their values come from the space, not
        // from the defaults here.
        let mut fresh: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for spec in SYNCED {
            let now = columns(&self.conn, spec.table)?;
            if let Some(before) = local.columns.get(spec.table) {
                let new: BTreeSet<String> = now
                    .iter()
                    .filter(|c| !before.contains(c))
                    .cloned()
                    .collect();
                if !new.is_empty() {
                    fresh.insert(spec.table.to_owned(), new);
                }
            }
            // Known once the space was asked: a look without it can't tell
            // what it has in them.
            if remote.is_some() || !local.columns.contains_key(spec.table) {
                local.columns.insert(spec.table.to_owned(), now);
            }
        }
        let mut changed = false;
        let mut present = BTreeSet::new();
        local.scanned_secret_digests.clear();
        for (table, table_rows) in &rows {
            for (gid, row) in table_rows {
                let key = Local::key(table, gid);
                present.insert(key.clone());
                if held.contains(&key) {
                    continue;
                }
                let doc = local.doc.entry(table.clone()).or_default();
                let prev = doc.get(gid).cloned();
                let last = prev.as_ref().map(|p| p.s.clone()).unwrap_or_default();
                if waits(table, gid, row, prev.as_ref()) {
                    continue;
                }
                if table == SECRETS {
                    // A secret that came in from the space and hasn't been
                    // durably confirmed in this device's keychain yet: skip
                    // scanning it so an old keychain value is never treated
                    // as a fresh local edit that overwrites every device.
                    if local.pending_secrets.contains_key(gid) {
                        continue;
                    }
                    let value = row
                        .v
                        .get("value")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let mine = digest(gid, value);
                    local
                        .scanned_secret_digests
                        .insert(gid.clone(), mine.clone());
                    let known = prev.as_ref().filter(|p| !p.del).and_then(|p| {
                        p.v.get("digest")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .or_else(|| Some(digest(gid, p.v.get("value")?.as_str()?)))
                    });
                    local.here.insert(key);
                    match (prev, known) {
                        (Some(mut p), Some(d)) if d == mine => {
                            // The same: the value is here to write.
                            p.v = row.v.clone();
                            doc.insert(gid.clone(), p);
                        }
                        _ if !local.started
                            && adopt.is_some_and(|a| {
                                a.get(table)
                                    .and_then(|t| t.get(gid))
                                    .is_some_and(|r| !r.del)
                            }) => {}
                        _ => {
                            let s = local.tick_after(&last, device, now_ms);
                            let doc = local.doc.entry(table.clone()).or_default();
                            doc.insert(
                                gid.clone(),
                                Row {
                                    s,
                                    del: false,
                                    v: row.v.clone(),
                                },
                            );
                            changed = true;
                        }
                    }
                    continue;
                }
                let new_cols = fresh.get(table);
                // Rows made here since the last merge are new, not stale.
                let last_merge = local.last_merge;
                let gone_there = |p: &Row| {
                    stale_before.is_some_and(|h| p.s.t < h && p.s.t <= last_merge)
                        && remote.is_some_and(|r| r.get(table).and_then(|t| t.get(gid)).is_none())
                };
                match prev {
                    Some(p) if !p.del && gone_there(&p) => {
                        local
                            .doc
                            .entry(table.clone())
                            .or_default()
                            .insert(gid.clone(), Row::tombstone(p.s));
                        local.here.insert(key);
                    }
                    Some(mut p) if !p.del => {
                        if local.here.contains(&key)
                            && new_cols.is_some_and(|c| c.iter().any(|c| p.v.contains_key(c)))
                        {
                            local.catchup.insert(key.clone());
                        }
                        let differs = row.v.iter().any(|(c, val)| {
                            !new_cols.is_some_and(|n| n.contains(c))
                                && p.v.get(c).is_some_and(|old| old != val)
                        });
                        let missing: Vec<(String, Value)> = row
                            .v
                            .iter()
                            .filter(|(c, _)| !p.v.contains_key(*c))
                            .map(|(c, v)| (c.clone(), v.clone()))
                            .collect();
                        if differs {
                            // What the row was before the first change the
                            // space doesn't have yet: what the changes here
                            // are told from, next to another device's.
                            let base = local.base.entry(key.clone());
                            let base = base.or_insert_with(|| Base {
                                row: p.clone(),
                                columns: BTreeSet::new(),
                            });
                            let edited: Vec<(String, Value)> = row
                                .v
                                .iter()
                                .filter(|(c, val)| {
                                    !new_cols.is_some_and(|n| n.contains(*c))
                                        && p.v.get(*c).is_some_and(|old| old != *val)
                                })
                                .map(|(c, v)| (c.clone(), v.clone()))
                                .collect();
                            base.columns.extend(edited.iter().map(|(c, _)| c.clone()));
                            for (c, v) in missing {
                                p.v.entry(c).or_insert(v);
                            }
                            p.v.extend(edited);
                            p.s = local.tick_after(&last, device, now_ms);
                            changed = true;
                        } else {
                            // Columns the space didn't have: filled in
                            // without counting as a change.
                            p.v.extend(missing);
                        }
                        local
                            .doc
                            .entry(table.clone())
                            .or_default()
                            .insert(gid.clone(), p);
                        local.here.insert(key);
                    }
                    _ => {
                        if !local.started
                            && adopt.is_some_and(|a| {
                                a.get(table)
                                    .and_then(|t| t.get(gid))
                                    .is_some_and(|r| !r.del)
                            })
                        {
                            // The space's version goes in on merge.
                            continue;
                        }
                        // Made again: not the row it was before.
                        local.base.remove(&key);
                        let s = local.tick_after(&last, device, now_ms);
                        local.doc.entry(table.clone()).or_default().insert(
                            gid.clone(),
                            Row {
                                s,
                                del: false,
                                v: row.v.clone(),
                            },
                        );
                        local.here.insert(key);
                        changed = true;
                    }
                }
            }
        }
        // Rows of tables this version doesn't sync (rules) aren't among those
        // looked at above: the stale ones the space no longer has go here, or
        // this device would write them back.
        if let (Some(h), Some(remote)) = (stale_before, remote) {
            let last_merge = local.last_merge;
            for (table, rows) in &mut local.doc {
                if table == SECRETS || space_merge::spec(table).is_some() {
                    continue;
                }
                let theirs = remote.get(table);
                rows.retain(|gid, p| {
                    p.del
                        || p.s.t >= h
                        || p.s.t > last_merge
                        || theirs.is_some_and(|t| t.contains_key(gid))
                });
            }
        }
        // Rows that were here and are gone: removed on this device.
        let gone: Vec<String> = local
            .here
            .iter()
            .filter(|k| !present.contains(*k))
            .cloned()
            .collect();
        for key in gone {
            local.here.remove(&key);
            let Some((table, gid)) = key.split_once('/') else {
                continue;
            };
            for rows in local.held.values_mut() {
                rows.remove(&key);
            }
            // A table this version no longer syncs (rules) isn't looked at,
            // so its rows aren't removed: they stay in the space as they
            // are, for the devices that still use them.
            if table == SECRETS || space_merge::spec(table).is_none() {
                continue;
            }
            // Settings that became device-local in a newer version (e.g.
            // `notify.*`, `desktop.*`, `contacts.*`, `vault.notify_*`,
            // `feedback.shake`) are dropped from `local.here` without
            // emitting a tombstone so un-upgraded devices keep their copies.
            if table == "setting" {
                let is_local = local
                    .doc
                    .get("setting")
                    .and_then(|t| t.get(gid))
                    .and_then(|r| r.v.get("key"))
                    .and_then(Value::as_str)
                    .is_some_and(|k| {
                        space_merge::classify_setting(k) == space_merge::SettingScope::Local
                    });
                if is_local {
                    continue;
                }
            }
            if table == "account" {
                local.removing.remove(gid);
                local.confirmed.remove(gid);
                local.held.remove(gid);
                local.pending_secrets.remove(gid);
                local
                    .pending_secrets
                    .retain(|k, _| space_merge::contacts_secret_account(k) != Some(gid));
            }
            let live = local
                .doc
                .get(table)
                .and_then(|t| t.get(gid))
                .filter(|r| !r.del)
                .map(|r| r.s.clone());
            if let Some(last) = live {
                let s = local.tick_after(&last, device, now_ms);
                local
                    .doc
                    .entry(table.to_owned())
                    .or_default()
                    .insert(gid.to_owned(), Row::tombstone(s));
                changed = true;
            }
        }
        // An account removed here takes its passwords along.
        let dead: Vec<(String, space_merge::Stamp)> = local
            .doc
            .get(SECRETS)
            .into_iter()
            .flatten()
            .filter(|(gid, r)| {
                let target = space_merge::secret_owner(gid);
                !r.del
                    && local
                        .doc
                        .iter()
                        .filter(|(t, _)| t.as_str() != SECRETS)
                        .any(|(_, rows)| rows.get(target).is_some_and(|o| o.del))
            })
            .map(|(gid, r)| (gid.clone(), r.s.clone()))
            .collect();
        for (gid, last) in dead {
            let s = local.tick_after(&last, device, now_ms);
            local.pending_secrets.remove(&gid);
            local
                .doc
                .entry(SECRETS.to_owned())
                .or_default()
                .insert(gid, Row::tombstone(s));
            changed = true;
        }
        if let Some(remote) = remote {
            changed |= local.rebase(remote, device, now_ms);
        }
        local.unpushed |= changed;
        Ok(changed)
    }

    /// What is waiting to leave with an account: the outbox, drafts not
    /// yet uploaded, changes not yet sent to the server.
    pub fn account_waiting(&self, account: AccountId) -> Result<(u32, u32, u32)> {
        let count = |table: &str| -> Result<u32> {
            Ok(self.conn.query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE account = ?1"),
                [account.0],
                |r| r.get(0),
            )?)
        };
        Ok((
            count("outbox")?,
            count("draft_waiting")?,
            count("pending_change")?,
        ))
    }

    /// Puts in the rows of `merged` this device doesn't hold as they are:
    /// those another device `won`, those that couldn't go in before (a row
    /// whose account wasn't here yet), and removals. An account is removed
    /// only through the bookkeeping in `local` (see [Applied::remove]),
    /// and never while mail waits to leave with it, or when it holds the
    /// space (`home`): the person is asked. `local` is saved in the same
    /// transaction (its passwords as `digest`s), so what came in and what
    /// this device knows of the space never part.
    pub fn space_apply(
        &mut self,
        local: &mut Local,
        merged: &Tables,
        won: &BTreeSet<(String, String)>,
        home: Option<&str>,
        digest: &dyn Fn(&str, &str) -> String,
    ) -> Result<Applied> {
        let (mine, mut index) = self.space_rows(&[], None)?;
        let mut out = Applied::default();
        let tx = self.conn.transaction()?;
        let mut settings = false;
        // Which accounts go, and which wait, comes before any row does: a
        // row of an account that stays for now stays with it.
        let accounts = merged.get("account");
        // Added again since its removal: it stays, without the rows removed
        // with it.
        let back = |gid: &String| accounts.and_then(|t| t.get(gid)).is_some_and(|r| !r.del);
        local.removing.retain(|gid| !back(gid));
        local.confirmed.retain(|gid| !back(gid));
        local.held.retain(|gid, _| !back(gid));
        let going: BTreeSet<String> = accounts
            .into_iter()
            .flatten()
            .filter(|(_, r)| r.del)
            .map(|(gid, _)| gid.clone())
            .chain(local.removing.iter().cloned())
            .collect();
        for gid in &going {
            let Some(&rowid) = index.get(&Local::key("account", gid)) else {
                continue;
            };
            if local.held.contains_key(gid) {
                continue;
            }
            if local.confirmed.contains(gid) {
                // Said by the person, but mail written since waits again.
                if super::accounts::unsent_in(&tx, AccountId(rowid))? == (0, 0) {
                    continue;
                }
                local.confirmed.remove(gid);
                local.removing.remove(gid);
                local.held.insert(gid.clone(), BTreeSet::new());
                continue;
            }
            // One already on its way out is looked at again right before it
            // goes: mail queued, a draft saved or a change made since the
            // removal came in (or since a round that couldn't finish it)
            // keeps it here, waiting for the person, like a removal that
            // found them at once.
            if must_ask(&tx, rowid, home)? {
                local.removing.remove(gid);
                local.held.insert(gid.clone(), BTreeSet::new());
            } else {
                local.removing.insert(gid.clone());
            }
        }
        // Removals first, last table first.
        for spec in SYNCED.iter().rev().filter(|s| s.table != "account") {
            let Some(rows) = merged.get(spec.table) else {
                continue;
            };
            for (gid, _) in rows.iter().filter(|(_, r)| r.del) {
                let key = Local::key(spec.table, gid);
                let Some(&rowid) = index.get(&key) else {
                    continue;
                };
                // A row of an account whose removal waits waits with it;
                // one of an account about to go goes with the account.
                let owner = mine
                    .get(spec.table)
                    .and_then(|t| t.get(gid))
                    .and_then(|r| space_merge::owner(spec.table, gid, &r.v, &mine));
                if let Some(owner) = owner {
                    if let Some(rows) = local.held.get_mut(&owner) {
                        rows.insert(key);
                        continue;
                    }
                    if local.removing.contains(&owner) {
                        continue;
                    }
                }
                tx.execute(
                    &format!("DELETE FROM {} WHERE rowid = ?1", spec.table),
                    [rowid],
                )?;
                if spec.key == Key::Mapped {
                    tx.execute(
                        "DELETE FROM space_map WHERE tbl = ?1 AND local = ?2",
                        params![spec.table, rowid.to_string()],
                    )?;
                }
                settings |= spec.table == "setting";
                index.remove(&key);
                local.here.remove(&key);
                out.took = true;
            }
        }
        // The labels' names here. Those that change all step aside first: two
        // may be trading theirs.
        let none = BTreeMap::new();
        let labels = merged.get("label").unwrap_or(&none);
        let was = |gid: &str| mine.get("label")?.get(gid)?.v.get("name")?.as_str();
        let names_here = {
            let unknown = |gid: &&String| labels.get(*gid).is_none_or(|r| r.del);
            let taken = mine
                .get("label")
                .into_iter()
                .flat_map(|t| t.keys())
                .filter(unknown)
                .filter(|gid| index.contains_key(&Local::key("label", gid)))
                .filter_map(|gid| Some(was(gid)?.to_owned()))
                .collect();
            space_merge::label_names(labels, taken)
        };
        let mut renamed = BTreeSet::new();
        for (gid, name) in &names_here {
            if let Some(rowid) = index.get(&Local::key("label", gid)) {
                if was(gid) != Some(name) {
                    tx.execute(
                        "UPDATE label SET name = char(1) || keyword WHERE rowid = ?1",
                        [rowid],
                    )?;
                    renamed.insert(gid.clone());
                }
            }
        }
        for gid in &renamed {
            tx.execute(
                "UPDATE label SET name = ?2 WHERE rowid = ?1",
                params![index[&Local::key("label", gid)], names_here[gid]],
            )?;
            out.took = true;
        }
        // Then what is new or changed, first table first.
        for spec in SYNCED {
            let Some(rows) = merged.get(spec.table) else {
                continue;
            };
            let cols = columns(&tx, spec.table)?;
            let required: Vec<String> = {
                let mut stmt =
                    tx.prepare("SELECT name FROM pragma_table_info(?1) WHERE \"notnull\" = 1")?;
                let names = stmt
                    .query_map([spec.table], |r| r.get(0))?
                    .collect::<std::result::Result<Vec<String>, _>>()?;
                names
            };
            for (gid, row) in rows.iter().filter(|(_, r)| !r.del) {
                let key = Local::key(spec.table, gid);
                let wanted = won.contains(&(spec.table.to_owned(), gid.clone()))
                    || !local.here.contains(&key)
                    || local.catchup.contains(&key)
                    // A label's name told apart was set above.
                    || local.shown.get(&key).is_some_and(|cols| {
                        spec.table != "label" || cols.keys().any(|c| c != "name")
                    });
                if !wanted {
                    continue;
                }
                let mut values: Vec<(String, rusqlite::types::Value)> = Vec::new();
                let mut ok = true;
                for c in &cols {
                    if spec.local.contains(&c.as_str()) {
                        continue;
                    }
                    let Some(v) = row.v.get(c) else { continue };
                    if let Some((_, target)) = spec.refs.iter().find(|(rc, _)| rc == c) {
                        match v.as_str() {
                            None => values.push((c.clone(), rusqlite::types::Value::Null)),
                            Some(g) => match index.get(&Local::key(target, g)) {
                                Some(&id) => values.push((c.clone(), id.into())),
                                // Gone, or not here yet: an optional link
                                // is left empty, a required one waits.
                                None if !required.contains(c) => {
                                    values.push((c.clone(), rusqlite::types::Value::Null))
                                }
                                None => {
                                    ok = false;
                                    break;
                                }
                            },
                        }
                        continue;
                    }
                    if spec.table == "setting" && c == "key" {
                        let accounts = &index;
                        let k = space_merge::setting_in(v.as_str().unwrap_or_default(), |g| {
                            accounts.get(&Local::key("account", g)).copied()
                        });
                        match k {
                            Some(k) => values.push((c.clone(), k.into())),
                            None => {
                                ok = false;
                                break;
                            }
                        }
                        continue;
                    }
                    values.push((c.clone(), from_json(v)));
                }
                if !ok || values.is_empty() {
                    continue;
                }
                let name = names_here.get(gid).filter(|_| spec.table == "label");
                if let Some(name) = name {
                    for (_, v) in values.iter_mut().filter(|(c, _)| c == "name") {
                        *v = name.clone().into();
                    }
                }
                let names: Vec<&str> = values.iter().map(|(c, _)| c.as_str()).collect();
                let done = match index.get(&key) {
                    Some(&rowid) => {
                        let set = names
                            .iter()
                            .map(|c| format!("{c} = ?"))
                            .collect::<Vec<_>>()
                            .join(", ");
                        let mut params: Vec<rusqlite::types::Value> =
                            values.iter().map(|(_, v)| v.clone()).collect();
                        params.push(rowid.into());
                        tx.execute(
                            &format!("UPDATE {} SET {set} WHERE rowid = ?", spec.table),
                            rusqlite::params_from_iter(params),
                        )
                        .map(|_| rowid)
                    }
                    None => {
                        let mut names = names.clone();
                        let mut params: Vec<rusqlite::types::Value> =
                            values.iter().map(|(_, v)| v.clone()).collect();
                        if spec.table == "account" {
                            // A new id, never one a removed account had.
                            let id: i64 = tx.query_row(
                                "SELECT MAX(COALESCE((SELECT MAX(id) FROM account), 0),
                                            COALESCE((SELECT next FROM account_id_floor), 0)) + 1",
                                [],
                                |r| r.get(0),
                            )?;
                            names.push("id");
                            params.push(id.into());
                        }
                        let verb = match spec.table {
                            // Keyed tables with natural primary keys: replace
                            // cleanly even across case-insensitive duplicates.
                            "setting" | "blocked_sender" | "muted_sender" | "trusted_sender"
                            | "vault_paid" => "INSERT OR REPLACE",
                            _ => "INSERT",
                        };
                        let marks = vec!["?"; names.len()].join(", ");
                        let sql = format!(
                            "{verb} INTO {} ({}) VALUES ({marks})",
                            spec.table,
                            names.join(", ")
                        );
                        tx.execute(&sql, rusqlite::params_from_iter(params))
                            .map(|_| tx.last_insert_rowid())
                    }
                };
                // A row this version can't take (a column it lacks a value
                // for): it stays in the space, for a later version. One that
                // is here stays as it is, and doesn't count as changed here.
                let Ok(rowid) = done else {
                    let here = mine.get(spec.table).and_then(|t| t.get(gid));
                    if let Some(here) = here.filter(|_| index.contains_key(&key)) {
                        let differs = here
                            .v
                            .iter()
                            .filter(|(c, v)| row.v.get(*c).is_some_and(|x| x != *v))
                            .map(|(c, v)| (c.clone(), v.clone()))
                            .collect();
                        local.shown.insert(key, differs);
                    }
                    continue;
                };
                local.shown.remove(&key);
                if spec.key == Key::Mapped {
                    tx.execute(
                        "INSERT OR REPLACE INTO space_map (tbl, local, gid) VALUES (?1, ?2, ?3)",
                        params![spec.table, rowid.to_string(), gid],
                    )?;
                }
                if spec.table == "account" && !index.contains_key(&key) {
                    out.added.push(AccountId(rowid));
                }
                index.insert(key.clone(), rowid);
                local.here.insert(key);
                settings |= spec.table == "setting";
                out.took = true;
            }
        }
        for (gid, name) in &names_here {
            let key = Local::key("label", gid);
            let theirs = labels[gid].v.get("name").and_then(Value::as_str);
            if theirs != Some(name) && index.contains_key(&key) {
                let shown = local.shown.entry(key).or_default();
                shown.insert("name".into(), name.clone().into());
            } else if let Some(shown) = local.shown.get_mut(&key) {
                shown.remove("name");
            }
        }
        local
            .shown
            .retain(|key, cols| !cols.is_empty() && index.contains_key(key));
        local.catchup.clear();
        // Passwords: for the keychain, once their account or calendar is here.
        // Marked pending until the caller confirms durable keychain storage
        // (`space_sync::confirm_secrets`), so an interrupted round never lets
        // an old keychain password look like a fresh local edit.
        for (gid, row) in merged.get(SECRETS).into_iter().flatten() {
            let key = Local::key(SECRETS, gid);
            if row.del {
                local.pending_secrets.remove(gid);
                local.here.remove(&key);
                continue;
            }
            if !(won.contains(&(SECRETS.to_owned(), gid.clone()))
                || !local.here.contains(&key)
                || local.pending_secrets.contains_key(gid))
            {
                continue;
            }
            let Some(value) = row.v.get("value").and_then(Value::as_str) else {
                continue;
            };
            let d = digest(gid, value);
            if !local.pending_secrets.contains_key(gid)
                && local.scanned_secret_digests.get(gid) == Some(&d)
            {
                local.here.insert(key);
                continue;
            }
            let secret =
                match row.v.get("for").and_then(Value::as_str) {
                    Some("calendar") => index.get(&Local::key("calendar_source", gid)).map(|&id| {
                        SecretIn::Calendar {
                            gid: gid.clone(),
                            digest: d.clone(),
                            source: id,
                            value: value.to_owned(),
                        }
                    }),
                    Some("contacts") => space_merge::contacts_secret_account(gid)
                        .and_then(|agid| index.get(&Local::key("account", agid)))
                        .and_then(|&id| {
                            // Only apply a separate address-book password when
                            // this device actually has a separate-sign-in book
                            // for the account matching the secret's home and
                            // username (when carried), avoiding orphan
                            // keychain entries and repeated re-offers.
                            let book: Option<(String, String)> = tx
                                .query_row(
                                    "SELECT home, username FROM address_book
                                     WHERE account = ?1 AND username != ''
                                     ORDER BY id LIMIT 1",
                                    [id],
                                    |r| Ok((r.get(0)?, r.get(1)?)),
                                )
                                .optional()
                                .ok()
                                .flatten();
                            let (book_home, book_user) = book?;
                            if let Some(h) = row.v.get("home").and_then(Value::as_str) {
                                if !h.eq_ignore_ascii_case(&book_home) {
                                    return None;
                                }
                            }
                            if let Some(u) = row.v.get("username").and_then(Value::as_str) {
                                if !u.eq_ignore_ascii_case(&book_user) {
                                    return None;
                                }
                            }
                            Some(SecretIn::Contacts {
                                gid: gid.clone(),
                                digest: d.clone(),
                                account: AccountId(id),
                                value: value.to_owned(),
                            })
                        }),
                    _ => index
                        .get(&Local::key("account", gid))
                        .map(|&id| SecretIn::Account {
                            gid: gid.clone(),
                            digest: d.clone(),
                            account: AccountId(id),
                            value: value.to_owned(),
                        }),
                };
            if let Some(s) = secret {
                out.secrets.push(s);
                local.pending_secrets.insert(gid.clone(), d);
                out.took = true;
            }
        }
        if settings {
            // Newsletters may have been turned on or off on another device.
            refile_inbox(&tx)?;
        }
        // What this device now knows of the space goes with what came in.
        let mut kept = local.clone();
        crate::space_sync::strip(&mut kept.doc, digest);
        tx.execute(
            "INSERT OR REPLACE INTO space_state (key, value) VALUES (?1, ?2)",
            params![STATE, serde_json::to_string(&kept).expect("serializes")],
        )?;
        tx.commit()?;
        for gid in &local.removing {
            if let Some(&id) = index.get(&Local::key("account", gid)) {
                out.remove.push(AccountId(id));
            }
        }
        for gid in local.held.keys() {
            let Some(&id) = index.get(&Local::key("account", gid)) else {
                continue;
            };
            let email: String =
                self.conn
                    .query_row("SELECT email FROM account WHERE id = ?1", [id], |r| {
                        r.get(0)
                    })?;
            let (outbox, drafts, pending) = self.account_waiting(AccountId(id))?;
            out.held.push(Held {
                account: AccountId(id),
                home: home.is_some_and(|h| h.eq_ignore_ascii_case(&email)),
                email,
                outbox,
                drafts,
                pending,
            });
        }
        Ok(out)
    }

    /// The global id of an account here.
    pub fn account_gid(&self, account: AccountId) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT email FROM account WHERE id = ?1",
                [account.0],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .map(|e| space_merge::account_id(&e)))
    }
}
