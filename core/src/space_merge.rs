//! How the devices of a sync space merge what they hold, row by row, with
//! no transport: the IMAP folder today, a self-hosted companion later.
//!
//! Every synced row (an account, a signature, a label, a synced
//! setting...) has a global id, the same on every device, and a [Stamp]:
//! a hybrid logical clock (milliseconds, a counter, the device's id). Two
//! devices that change different rows both keep their change; on the same
//! row the larger stamp wins, the same way on every device. A removed row
//! stays as a tombstone until every linked device has seen it (see
//! [horizon]), so a removal is never inferred from a row being absent.
//!
//! Stamps further ahead of a device's clock than [MAX_SKEW] come from one
//! that runs ahead. They stay as they are, and a change made here to a row
//! that carries one is stamped after it ([Local::tick_after]), so the last
//! to change a row wins; they don't move this device's own clock. Who may
//! write, and which copies are taken, is
//! [crate::space_trust]'s.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The space's format: how the content is laid out. A device never writes
/// a format it doesn't know, and old builds (format 1) don't read this one.
pub const FORMAT: u32 = 2;

/// The synced tables and columns this build knows ([SYNCED]). Counted up
/// when they change: a device reads a space of a newer schema (what it
/// understands of it) but never writes one. Not when one is no longer
/// synced (`rule`, once): its rows pass through untouched, like any table
/// this build doesn't know, and older devices keep writing.
pub const SCHEMA: u32 = 1;

/// The pseudo-table of passwords, by the global id of the account, the
/// connected calendar, or the account's separate address-book sign-in
/// (`contacts:<account_gid>`). Never kept in the local database: [Local]
/// keeps a keyed digest in their place.
pub const SECRETS: &str = "secret";

/// Prefix for an account's separate address-book password in [SECRETS],
/// so it never collides with the account's own mail password.
pub const CONTACTS_SECRET_PREFIX: &str = "contacts:";

/// Secret row id for a separate address-book sign-in, scoped to both the
/// account's global id and the CardDAV `(home, username)` pair so two
/// devices with different address-book sign-ins for the same account keep
/// distinct rows and never overwrite each other.
pub fn contacts_secret_id(account_gid: &str, home: &str, username: &str) -> String {
    let book_hash = hash_id(&[
        "contacts",
        &home.trim().to_lowercase(),
        &username.trim().to_lowercase(),
    ]);
    format!("{CONTACTS_SECRET_PREFIX}{account_gid}:{book_hash}")
}

/// The account global id referenced by a `contacts:<account_gid>[:<hash>]`
/// secret row id, or `None` for non-contacts secret ids.
pub fn contacts_secret_account(gid: &str) -> Option<&str> {
    let rest = gid.strip_prefix(CONTACTS_SECRET_PREFIX)?;
    Some(rest.split(':').next().unwrap_or(rest))
}

/// The owning entity global id of a secret row id (`account` gid for
/// account/contacts secrets, `calendar_source` gid for calendar secrets).
pub fn secret_owner(gid: &str) -> &str {
    contacts_secret_account(gid).unwrap_or(gid)
}

/// How far ahead of this device's clock a stamp may be, in milliseconds,
/// and still move it: later ones count for their own rows only.
pub const MAX_SKEW: i64 = 10 * 60 * 1000;

/// Tombstones are kept at least this long, in milliseconds, and until
/// every linked device has been seen since.
pub const TOMBSTONE_MIN: i64 = 30 * 86_400 * 1000;
/// ... but no longer than this, so a device left in a drawer doesn't keep
/// them forever.
pub const TOMBSTONE_MAX: i64 = 365 * 86_400 * 1000;

/// Milliseconds since 1970, by this device's clock.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// When a write happened: a hybrid logical clock. Ordered by time, then
/// counter, then device id, so two devices always agree on which is later.
#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Stamp {
    /// Milliseconds since 1970, as the writing device's clock said, or
    /// later when it had already seen a later stamp.
    pub t: i64,
    pub c: u32,
    pub d: String,
}

impl std::fmt::Debug for Stamp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.t, self.c, self.d)
    }
}

impl Stamp {
    /// The next stamp of `device`, after `last` and every stamp it saw.
    pub fn next(last: &Stamp, device: &str, now_ms: i64) -> Stamp {
        if now_ms > last.t {
            Stamp {
                t: now_ms,
                c: 0,
                d: device.to_owned(),
            }
        } else {
            Stamp {
                t: last.t,
                c: last.c.saturating_add(1),
                d: device.to_owned(),
            }
        }
    }
}

/// One synced row: its stamp, whether it was removed, and its values,
/// references to other rows by their global id. Values this build doesn't
/// know are kept as they came.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub s: Stamp,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub del: bool,
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub v: serde_json::Map<String, Value>,
}

impl std::fmt::Debug for Row {
    // Values can be passwords: never printed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Row({:?}{}, {} values)",
            self.s,
            if self.del { ", removed" } else { "" },
            self.v.len()
        )
    }
}

impl Row {
    /// Whether `self` is the later write of the two. Equal stamps (the
    /// same write seen twice, or a bug) fall back to the content, so every
    /// device still picks the same one.
    pub fn beats(&self, other: &Row) -> bool {
        match self.s.cmp(&other.s) {
            std::cmp::Ordering::Greater => true,
            std::cmp::Ordering::Less => false,
            std::cmp::Ordering::Equal => {
                (self.del, canonical(&self.v)) > (other.del, canonical(&other.v))
            }
        }
    }

    pub fn tombstone(s: Stamp) -> Row {
        Row {
            s,
            del: true,
            v: serde_json::Map::new(),
        }
    }
}

fn canonical(v: &serde_json::Map<String, Value>) -> String {
    // serde_json's map is ordered by key here (no preserve_order feature).
    serde_json::to_string(v).unwrap_or_default()
}

/// Rows by global id.
pub type Table = BTreeMap<String, Row>;
/// Tables by name.
pub type Tables = BTreeMap<String, Table>;

/// Merges `other` into `into`, row by row. Returns the rows `other` won:
/// those that changed in `into`.
///
/// Columns are only ever added, and a device writes every column it knows,
/// so a column missing from the later write was unknown to its writer: it
/// is kept from the earlier one. An older build that edits a row this way
/// never drops what a newer one put there.
pub fn merge(into: &mut Tables, other: &Tables) -> BTreeSet<(String, String)> {
    let mut won = BTreeSet::new();
    for (name, rows) in other {
        let table = into.entry(name.clone()).or_default();
        let union = name != SECRETS;
        for (gid, row) in rows {
            match table.get_mut(gid) {
                None => {
                    table.insert(gid.clone(), row.clone());
                    won.insert((name.clone(), gid.clone()));
                }
                Some(mine) if row.beats(mine) => {
                    let mut row = row.clone();
                    if union && !row.del && !mine.del {
                        for (c, v) in &mine.v {
                            row.v.entry(c.clone()).or_insert_with(|| v.clone());
                        }
                    }
                    *mine = row;
                    won.insert((name.clone(), gid.clone()));
                }
                Some(mine) => {
                    if union && !row.del && !mine.del {
                        for (c, v) in &row.v {
                            mine.v.entry(c.clone()).or_insert_with(|| v.clone());
                        }
                    }
                }
            }
        }
    }
    won
}

/// The stamp time before which tombstones can go: every linked device was
/// seen after it, and it is at least [TOMBSTONE_MIN] old. `last_seen` in
/// seconds, as devices record it.
pub fn horizon(last_seen: impl IntoIterator<Item = i64>, now_ms: i64) -> i64 {
    let oldest = last_seen
        .into_iter()
        .map(|s| s.saturating_mul(1000))
        .min()
        .unwrap_or(now_ms);
    oldest
        .min(now_ms - TOMBSTONE_MIN)
        .max(now_ms - TOMBSTONE_MAX)
}

/// The name each live label of `labels` goes by on a device, where two
/// can't share one (in any case): by global id, the first with a name
/// keeps it and the others are "Work (2)", "Work (3)". `taken` are names
/// of other labels here. The same on every device with the same labels.
pub fn label_names(labels: &Table, taken: BTreeSet<String>) -> BTreeMap<String, String> {
    let named = || {
        labels
            .iter()
            .filter(|(_, r)| !r.del)
            .filter_map(|(gid, r)| Some((gid, r.v.get("name")?.as_str()?)))
    };
    // As the table compares them: letters of ASCII in any case.
    let mut taken: BTreeSet<String> = taken.iter().map(|n| n.to_ascii_lowercase()).collect();
    let mut out = BTreeMap::new();
    let mut others = Vec::new();
    for (gid, name) in named() {
        if taken.insert(name.to_ascii_lowercase()) {
            out.insert(gid.clone(), name.to_owned());
        } else {
            others.push((gid, name));
        }
    }
    for (gid, name) in others {
        let free = (2..)
            .map(|n| format!("{name} ({n})"))
            .find(|n| taken.insert(n.to_ascii_lowercase()))
            .expect("there is always a free number");
        out.insert(gid.clone(), free);
    }
    out
}

/// Drops tombstones older than `horizon`, and passwords whose account or
/// calendar is gone.
pub fn compact(tables: &mut Tables, horizon: i64) {
    for rows in tables.values_mut() {
        rows.retain(|_, r| !(r.del && r.s.t < horizon));
    }
    let live = |gid: &str| {
        let target = secret_owner(gid);
        tables
            .iter()
            .filter(|(name, _)| name.as_str() != SECRETS)
            .any(|(_, rows)| rows.get(target).is_some_and(|r| !r.del))
    };
    let orphans: Vec<String> = tables
        .get(SECRETS)
        .into_iter()
        .flatten()
        .filter(|(gid, r)| !r.del && !live(gid))
        .map(|(gid, _)| gid.clone())
        .collect();
    if let Some(secrets) = tables.get_mut(SECRETS) {
        for gid in orphans {
            secrets.remove(&gid);
        }
    }
}

/// Whether two sets of tables hold the same rows.
pub fn same(a: &Tables, b: &Tables) -> bool {
    let non_empty = |t: &Tables| -> Vec<(String, String)> {
        t.iter()
            .flat_map(|(n, rows)| {
                rows.iter().map(move |(g, r)| {
                    (
                        format!("{n}/{g}"),
                        format!("{:?}{}{}", r.s, r.del, canonical(&r.v)),
                    )
                })
            })
            .collect()
    };
    non_empty(a) == non_empty(b)
}

// ---- What is synced ------------------------------------------------------

/// How a synced table's rows get their global id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// A random id, kept in `space_map` next to the local one.
    Mapped,
    /// Made from these columns (references by global id, addresses in
    /// lower case): the same row made on two devices is one row.
    Natural(&'static [&'static str]),
}

/// One synced table: how its rows are named, which columns point at other
/// synced rows, and which columns stay on the device.
#[derive(Debug, Clone, Copy)]
pub struct Spec {
    pub table: &'static str,
    pub key: Key,
    /// (column, table it points at).
    pub refs: &'static [(&'static str, &'static str)],
    /// Columns that never travel: the local id and what a device did.
    pub local: &'static [&'static str],
}

/// The synced tables, each after the tables it points at.
pub const SYNCED: &[Spec] = &[
    Spec {
        table: "account",
        key: Key::Natural(&["email"]),
        refs: &[],
        local: &["id"],
    },
    Spec {
        table: "signature",
        key: Key::Mapped,
        refs: &[("account", "account")],
        local: &["id"],
    },
    Spec {
        table: "message_template",
        key: Key::Mapped,
        refs: &[],
        // When a template was used last orders the "/" menu on the device.
        local: &["id", "used_at"],
    },
    Spec {
        table: "address_group",
        key: Key::Mapped,
        refs: &[("signature", "signature")],
        local: &["id"],
    },
    Spec {
        table: "group_address",
        key: Key::Natural(&["email"]),
        refs: &[("grp", "address_group"), ("account", "account")],
        local: &[],
    },
    Spec {
        table: "account_alias",
        key: Key::Natural(&["account", "email"]),
        refs: &[("account", "account")],
        local: &[],
    },
    Spec {
        table: "calendar_source",
        key: Key::Mapped,
        refs: &[("account", "account")],
        local: &["id", "synced"],
    },
    Spec {
        table: "calendar",
        key: Key::Natural(&["source", "url"]),
        refs: &[("source", "calendar_source")],
        local: &["id"],
    },
    Spec {
        table: "label",
        key: Key::Natural(&["keyword"]),
        refs: &[],
        local: &["id"],
    },
    Spec {
        table: "blocked_sender",
        key: Key::Natural(&["email"]),
        refs: &[],
        local: &[],
    },
    Spec {
        table: "muted_sender",
        key: Key::Natural(&["email"]),
        refs: &[],
        local: &[],
    },
    Spec {
        table: "trusted_sender",
        key: Key::Natural(&["email"]),
        refs: &[],
        local: &[],
    },
    Spec {
        table: "vault_paid",
        key: Key::Natural(&["key"]),
        refs: &[],
        local: &[],
    },
    Spec {
        table: "setting",
        key: Key::Natural(&["key"]),
        refs: &[],
        local: &[],
    },
];

pub fn spec(table: &str) -> Option<&'static Spec> {
    SYNCED.iter().find(|s| s.table == table)
}

fn hash_id(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update((p.len() as u64).to_le_bytes());
        h.update(p.as_bytes());
    }
    h.finalize()[..12]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A row's global id from its natural key, with references already
/// global; None when a key column is missing.
pub fn natural_id(spec: &Spec, values: &serde_json::Map<String, Value>) -> Option<String> {
    let Key::Natural(cols) = spec.key else {
        return None;
    };
    let mut parts = vec![spec.table.to_owned()];
    for c in cols {
        let v = values.get(*c)?;
        let s = match v {
            Value::String(s) if *c == "email" => s.trim().to_lowercase(),
            Value::String(s) => s.clone(),
            Value::Null => return None,
            other => other.to_string(),
        };
        parts.push(s);
    }
    let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
    Some(hash_id(&refs))
}

/// An account's global id: from its address, so the same mailbox added on
/// two devices is one account.
pub fn account_id(email: &str) -> String {
    let mut v = serde_json::Map::new();
    v.insert("email".into(), email.into());
    natural_id(spec("account").expect("account is synced"), &v).expect("email given")
}

/// A random global id, for [Key::Mapped] rows.
pub fn new_id() -> String {
    let mut b = [0u8; 12];
    getrandom::fill(&mut b).expect("the system has randomness");
    b.iter().map(|b| format!("{b:02x}")).collect()
}

/// The global id a row of the old format (one whole content, local ids)
/// gets: the same on every device that took that content, where the rows
/// kept the space's ids.
pub fn v1_id(table: &str, id: i64) -> String {
    hash_id(&["v1", table, &id.to_string()])
}

// ---- Settings ------------------------------------------------------------

/// Settings that stay on their device: hints, searches, the space's own
/// bookkeeping, what ran here, per-device notices, desktop startup,
/// per-account contacts choices and draft state.
pub const LOCAL_SETTINGS: &[&str] = &[
    "hint.",
    "search.",
    "space.",
    "nightly.",
    // How far blocked senders were looked for, and what older versions
    // kept of rule suggestions.
    "rules.sorted.",
    "rules.not_now",
    "sign_in.",
    "labels.local.",
    "draft.",
    "calendars.default",
    "storage.",
    "account_restored.",
    // Per-account local numeric ids for address-book discovery/choice.
    "contacts.",
    // Per-device desktop tray / autostart choices.
    "desktop.",
    // Per-device notification preferences (mode, quiet hours, loud accounts,
    // away counters, Vault notification switches).
    "notify.",
    "vault.notify_",
    // Phone-only accelerometer gesture.
    "feedback.shake",
];

/// Settings that name an account and travel, by the account's global id:
/// (prefix, suffix) around the id. `account.<id>.oauth` names the provider
/// an account signs in with (no token: those stay in each device's
/// keychain), so another device asks to sign in with that provider rather
/// than for a password. The certificates trusted for an account
/// (`account.<id>.cert.<host>`) stay on their device.
pub const ACCOUNT_SETTINGS: &[(&str, &str)] =
    &[("account.", ".sign_in_alert"), ("account.", ".oauth")];

/// How a setting key behaves across devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingScope {
    /// Never leaves this device.
    Local,
    /// Travels with the account, translated through its global id.
    AccountScoped,
    /// Travels as-is across devices.
    Synced,
}

/// Classifies a local setting key as device-local, account-scoped synced,
/// or globally synced.
pub fn classify_setting(key: &str) -> SettingScope {
    if LOCAL_SETTINGS.iter().any(|p| key.starts_with(p)) {
        return SettingScope::Local;
    }
    if account_in(key).is_some() {
        return SettingScope::AccountScoped;
    }
    if key.starts_with("account.") {
        return SettingScope::Local;
    }
    SettingScope::Synced
}

/// Marks a global id where a local one stood in a setting's key.
const GLOBAL: char = '@';

/// The local account id in `key`, for a setting of [ACCOUNT_SETTINGS].
fn account_in(key: &str) -> Option<(&'static str, &'static str, &str)> {
    ACCOUNT_SETTINGS.iter().find_map(|(pre, suf)| {
        let id = key.strip_prefix(pre)?.strip_suffix(suf)?;
        (!id.is_empty() && !id.contains('.')).then_some((*pre, *suf, id))
    })
}

/// A local setting's key as the space carries it, or None when it stays
/// here: per-device settings, and any other that names a local account.
pub fn setting_out(key: &str, account_gid: impl Fn(i64) -> Option<String>) -> Option<String> {
    if LOCAL_SETTINGS.iter().any(|p| key.starts_with(p)) {
        return None;
    }
    if let Some((pre, suf, id)) = account_in(key) {
        let gid = account_gid(id.parse().ok()?)?;
        return Some(format!("{pre}{GLOBAL}{gid}{suf}"));
    }
    // Anything else under "account." names a local id: it stays.
    if key.starts_with("account.") {
        return None;
    }
    Some(key.to_owned())
}

/// A key from the space as this device keeps it, or None when it names an
/// account this device doesn't have (or stays on its device).
pub fn setting_in(key: &str, account_local: impl Fn(&str) -> Option<i64>) -> Option<String> {
    if LOCAL_SETTINGS.iter().any(|p| key.starts_with(p)) {
        return None;
    }
    if let Some((pre, suf, id)) = account_in(key) {
        let gid = id.strip_prefix(GLOBAL)?;
        return Some(format!("{pre}{}{suf}", account_local(gid)?));
    }
    if key.starts_with("account.") {
        return None;
    }
    Some(key.to_owned())
}

/// Whether two rows say the same: every column both have. One only one
/// side knows (from a newer version, or missing in the old format) tells
/// nothing.
pub fn same_content(
    a: &serde_json::Map<String, Value>,
    b: &serde_json::Map<String, Value>,
) -> bool {
    let mut both = a
        .iter()
        .filter_map(|(c, v)| Some((v, b.get(c)?)))
        .peekable();
    both.peek().is_some() && both.all(|(x, y)| x == y)
}

/// The account (by global id) a row belongs to, if it goes with one: by
/// its own column, a setting's by its key, a calendar's or its password's
/// by the source, found in `rows`.
pub fn owner(
    table: &str,
    gid: &str,
    values: &serde_json::Map<String, Value>,
    rows: &Tables,
) -> Option<String> {
    let of_source = |source: &str| {
        let source = rows.get("calendar_source")?.get(source)?;
        Some(source.v.get("account")?.as_str()?.to_owned())
    };
    match table {
        "setting" => {
            let (_, _, id) = account_in(values.get("key")?.as_str()?)?;
            Some(id.strip_prefix(GLOBAL)?.to_owned())
        }
        "calendar" => of_source(values.get("source")?.as_str()?),
        SECRETS => {
            let target = secret_owner(gid);
            of_source(target).or_else(|| Some(target.to_owned()))
        }
        _ => {
            let (col, _) = spec(table)?.refs.iter().find(|(_, t)| *t == "account")?;
            Some(values.get(*col)?.as_str()?.to_owned())
        }
    }
}

/// Every setting key that names `account` on this device, local or
/// synced, by (prefix, suffix): removing the account removes them.
pub const ACCOUNT_KEYS: &[(&str, &str)] = &[
    ("account.", ".%"),
    ("notify.loud.", ""),
    ("contacts.", ""),
    ("rules.sorted.", ""),
    ("labels.local.", ""),
    ("nightly.unopened.", ""),
    ("sign_in.told.", ""),
    ("draft.signature.", ".%"),
];

// ---- The old format ------------------------------------------------------

/// Turns the old format's tables (whole rows, the writer's local ids) and
/// passwords (by address) into rows of this format, all stamped as the old
/// content's last write.
pub fn from_v1(
    tables: &serde_json::Map<String, Value>,
    passwords: &[(String, String)],
    stamp: &Stamp,
) -> Tables {
    let mut out = Tables::new();
    // Old local id -> global id, by table.
    let mut ids: BTreeMap<&str, BTreeMap<i64, String>> = BTreeMap::new();
    for spec in SYNCED {
        let rows = tables
            .get(spec.table)
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        for row in rows {
            let Some(mut row) = row.as_object().cloned() else {
                continue;
            };
            let old_id = row.get("id").and_then(Value::as_i64);
            if spec.table == "setting" {
                let Some(key) = row.get("key").and_then(Value::as_str) else {
                    continue;
                };
                let accounts = ids.get("account");
                let Some(key) = setting_out(key, |id| accounts?.get(&id).cloned()) else {
                    continue;
                };
                row.insert("key".into(), key.into());
            }
            let mut ok = true;
            for (col, target) in spec.refs {
                match row.get(*col).and_then(Value::as_i64) {
                    None => {}
                    Some(id) => match ids.get(target).and_then(|m| m.get(&id)) {
                        Some(gid) => {
                            row.insert((*col).into(), gid.clone().into());
                        }
                        None => ok = false,
                    },
                }
            }
            if !ok {
                continue;
            }
            for col in spec.local {
                row.remove(*col);
            }
            let gid = match spec.key {
                Key::Natural(_) => natural_id(spec, &row),
                Key::Mapped => old_id.map(|id| v1_id(spec.table, id)),
            };
            let Some(gid) = gid else { continue };
            if let Some(id) = old_id {
                ids.entry(spec.table).or_default().insert(id, gid.clone());
            }
            out.entry(spec.table.to_owned()).or_default().insert(
                gid,
                Row {
                    s: stamp.clone(),
                    del: false,
                    v: row,
                },
            );
        }
    }
    let accounts: BTreeMap<String, String> = out
        .get("account")
        .into_iter()
        .flatten()
        .filter_map(|(gid, r)| Some((r.v.get("email")?.as_str()?.to_lowercase(), gid.clone())))
        .collect();
    for (name, value) in passwords {
        let (gid, kind) = if let Some(key) = name.strip_prefix("secret:calendar-") {
            let Some(gid) = key
                .parse()
                .ok()
                .and_then(|id: i64| ids.get("calendar_source")?.get(&id).cloned())
            else {
                continue;
            };
            (gid, "calendar")
        } else {
            let Some(gid) = accounts.get(&name.to_lowercase()) else {
                continue;
            };
            (gid.clone(), "account")
        };
        let mut v = serde_json::Map::new();
        v.insert("for".into(), kind.into());
        v.insert("value".into(), value.clone().into());
        out.entry(SECRETS.to_owned()).or_default().insert(
            gid,
            Row {
                s: stamp.clone(),
                del: false,
                v,
            },
        );
    }
    out
}

// ---- What each device keeps ----------------------------------------------

/// A row as it was before the changes made here that the space doesn't
/// have yet, and the columns they touched: one changed and changed back is
/// a change too, when the space got the first of the two.
#[derive(Clone, Serialize, Deserialize)]
pub struct Base {
    pub row: Row,
    #[serde(default)]
    pub columns: BTreeSet<String>,
}

/// What this device keeps of the space, in its own database: the rows as
/// last merged (passwords as digests), which of them are in its tables,
/// its clock, and what it accepted last.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Local {
    /// The merged rows; passwords carry `digest` in place of `value`.
    #[serde(default)]
    pub doc: Tables,
    /// "table/gid" of the rows in this device's tables.
    #[serde(default)]
    pub here: BTreeSet<String>,
    /// The columns of each table at the last look, to catch up on columns
    /// an update added.
    #[serde(default)]
    pub columns: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub clock: Stamp,
    /// The membership log as this device trusts it and the newest
    /// generation it took ([crate::space_trust]).
    #[serde(default)]
    pub trust: crate::space_trust::Trust,
    /// The newest copy this device took or wrote, as stored (sealed and
    /// signed, in base64): put back when the folder holds only older ones.
    #[serde(default)]
    pub last_copy: String,
    /// When this device last merged, in milliseconds: before the space's
    /// horizon, it takes the space's word for older rows.
    #[serde(default)]
    pub last_merge: i64,
    /// A merge changed the content key and the recovery phrase (two unlinks
    /// at once): the person writes the new phrase down.
    #[serde(default)]
    pub recovery_changed: bool,
    /// Accounts another device removed that this one keeps until the
    /// person says (mail waiting to go out, drafts, queued changes), with
    /// their rows whose removal waits too ("table/gid").
    #[serde(default)]
    pub held: BTreeMap<String, BTreeSet<String>>,
    /// Accounts another device removed, to remove here.
    #[serde(default)]
    pub removing: BTreeSet<String>,
    /// Of those, the ones the person said to remove (Remove here): they go
    /// whatever still waits.
    #[serde(default)]
    pub confirmed: BTreeSet<String>,
    /// Changes made here that the space doesn't have yet.
    #[serde(default)]
    pub unpushed: bool,
    /// Rows changed here since the space last had this device's version
    /// ("table/gid"), as they were before the first of those changes: what
    /// tells the columns changed here from those another device changed.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub base: BTreeMap<String, Base>,
    /// Notes of the folder this device replaced, or took what they held
    /// from, that are still to be deleted there, by id, with their digest:
    /// left out of every look, and deleted when it can.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub leftover: BTreeMap<String, String>,
    /// Values this device's tables hold in place of the space's
    /// ("table/gid", then by column), which they can't take: a label's
    /// name another label has here. Never taken for a change made here.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub shown: BTreeMap<String, serde_json::Map<String, Value>>,
    /// When each linked device last wrote, in seconds, as the newest copy
    /// that says so has it: a copy by one of them from before that is an
    /// old one.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub seen: BTreeMap<String, i64>,
    /// Whether this device ever merged: until then, what it holds joins
    /// the space without taking the place of what the space has.
    #[serde(default)]
    pub started: bool,
    /// Copies of the space refused as older, at the last round.
    #[serde(default)]
    pub refused: u32,
    /// The space's schema is newer than this build's: it reads, but
    /// doesn't write.
    #[serde(default)]
    pub outdated: bool,
    /// Devices (by id) that removed each other at the last round, with
    /// nothing to tell which came first: this device stopped syncing until
    /// it is linked again.
    #[serde(default)]
    pub conflict: Vec<String>,
    /// The device (by id) that unlinked this one, at the last round: sync
    /// stopped here, and what this device trusts stays until the person
    /// links it again or turns sync off.
    #[serde(default)]
    pub unlinked: String,
    /// After this device unlinked another, or was the first to see one
    /// turn sync off: the mailboxes whose passwords that device knew, until
    /// the person says they changed them.
    #[serde(default)]
    pub exposed: Vec<String>,
    /// That device's name (names, when several), for the same notice.
    #[serde(default)]
    pub exposed_device: String,
    /// Secrets that came in from the space and are still waiting for
    /// durable confirmation from this device's keychain (gid -> expected
    /// keyed digest; never plaintext). While pending, scans skip them so an
    /// old keychain password is never mistaken for a fresh local edit, and
    /// subsequent rounds re-offer them until confirmed.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pending_secrets: BTreeMap<String, String>,
    /// This device's keychain secret no longer matches what the space
    /// expects (or was lost while sync is configured): sync stops without
    /// overwriting the space until the person links again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub identity_lost: bool,
    /// The last round saw significant clock skew against the space or
    /// server (>10 min merge / >5 min pairing).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clock_skew: bool,
    /// Rows to put in again for columns an update added, or another device
    /// changed beside ours ("table/gid"), between a look and the merge.
    #[serde(skip)]
    pub catchup: BTreeSet<String>,
    /// Keyed digests of non-pending secrets observed in this device's
    /// keychain during the last `space_scan`, so `space_apply` doesn't
    /// re-write or mark pending a secret the keychain already holds.
    #[serde(skip)]
    pub scanned_secret_digests: BTreeMap<String, String>,
}

impl Local {
    pub fn key(table: &str, gid: &str) -> String {
        format!("{table}/{gid}")
    }

    /// Takes the time of `rows` in, so this device's next stamps come
    /// after them: those no later than `limit` (this device's clock plus
    /// [MAX_SKEW]).
    pub fn observe(&mut self, rows: &Tables, limit: i64) {
        for row in rows.values().flat_map(|t| t.values()) {
            if row.s.t <= limit && (row.s.t, row.s.c) > (self.clock.t, self.clock.c) {
                self.clock = Stamp {
                    t: row.s.t,
                    c: row.s.c,
                    d: self.clock.d.clone(),
                };
            }
        }
    }

    pub fn tick(&mut self, device: &str, now_ms: i64) -> Stamp {
        let s = Stamp::next(&self.clock, device, now_ms);
        self.clock = s.clone();
        s
    }

    /// [Self::tick], for a row last written at `seen`: always after it, also
    /// when a clock that ran ahead wrote it.
    pub fn tick_after(&mut self, seen: &Stamp, device: &str, now_ms: i64) -> Stamp {
        let s = self.tick(device, now_ms);
        if (s.t, s.c) > (seen.t, seen.c) {
            return s;
        }
        match seen.c.checked_add(1) {
            Some(c) => Stamp { t: seen.t, c, ..s },
            None => match seen.t.checked_add(1) {
                Some(t) => Stamp { t, c: 0, ..s },
                None => Stamp {
                    t: seen.t,
                    c: seen.c,
                    ..s
                },
            },
        }
    }

    /// Puts the changes made here and not yet in the space on top of what
    /// `remote` (the space) has of the same rows, column by column: a
    /// column changed on one side only keeps that change; one changed on
    /// both takes the later write's. A row that ends up with something of
    /// each side is a write of its own, stamped after both. Returns whether
    /// there was one.
    pub fn rebase(&mut self, remote: &Tables, device: &str, now_ms: i64) -> bool {
        let mut wrote = false;
        for key in self.base.keys().cloned().collect::<Vec<_>>() {
            let Some((table, gid)) = key.split_once('/') else {
                continue;
            };
            let Base { row: base, columns } = &self.base[&key];
            let mine = self.doc.get(table).and_then(|t| t.get(gid));
            let Some(mine) = mine.filter(|m| !m.del) else {
                // Removed here since.
                self.base.remove(&key);
                continue;
            };
            let Some(theirs) = remote
                .get(table)
                .and_then(|t| t.get(gid))
                .filter(|r| !r.del && r.beats(base))
            else {
                continue;
            };
            let mut v = theirs.v.clone();
            for (c, val) in &mine.v {
                let before = base.v.get(c);
                let here = columns.contains(c);
                let there = theirs.v.get(c) != before;
                if !theirs.v.contains_key(c) || (here && (!there || mine.beats(theirs))) {
                    v.insert(c.clone(), val.clone());
                }
            }
            let row = if v == theirs.v {
                theirs.clone()
            } else if v == mine.v && mine.beats(theirs) {
                mine.clone()
            } else {
                wrote = true;
                let last = mine.s.clone().max(theirs.s.clone());
                Row {
                    s: self.tick_after(&last, device, now_ms),
                    del: false,
                    v,
                }
            };
            if row.s == theirs.s {
                self.base.remove(&key);
            } else {
                // What changed here is told from the space's version now.
                let columns = row
                    .v
                    .iter()
                    .filter(|(c, v)| theirs.v.get(*c).is_some_and(|t| t != *v))
                    .map(|(c, _)| c.clone())
                    .collect();
                let base = Base {
                    row: theirs.clone(),
                    columns,
                };
                self.base.insert(key.clone(), base);
            }
            self.doc
                .entry(table.to_owned())
                .or_default()
                .insert(gid.to_owned(), row);
            self.catchup.insert(key);
        }
        wrote
    }
}

/// Brings back to `limit` (the server's clock plus [MAX_SKEW]) what this
/// `device` stamped later in `mine`, by a clock of its own that runs
/// ahead: still after what `space` has of those rows. A row the space has
/// with a stamp as late keeps its own, made after that one.
pub fn clamp_own(mine: &mut Tables, space: &Tables, device: &str, limit: i64) {
    for (table, rows) in mine {
        let theirs = space.get(table);
        for (gid, row) in rows.iter_mut() {
            if row.s.t <= limit || row.s.d != device {
                continue;
            }
            match theirs.and_then(|t| t.get(gid)) {
                Some(r) if r.s.t > limit => {}
                Some(r) if r.s.t == limit => {
                    if let Some(c) = r.s.c.checked_add(1) {
                        row.s.t = limit;
                        row.s.c = row.s.c.max(c);
                    }
                }
                _ => row.s.t = limit,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(t: i64, d: &str, v: &str) -> Row {
        let mut m = serde_json::Map::new();
        m.insert("v".into(), v.into());
        Row {
            s: Stamp {
                t,
                c: 0,
                d: d.into(),
            },
            del: false,
            v: m,
        }
    }

    #[test]
    fn the_later_write_wins_the_same_way_everywhere() {
        let a = row(10, "a", "x");
        let b = row(10, "b", "y");
        assert!(b.beats(&a) && !a.beats(&b));
        let mut one = Tables::new();
        one.entry("t".into())
            .or_default()
            .insert("1".into(), a.clone());
        let mut two = Tables::new();
        two.entry("t".into())
            .or_default()
            .insert("1".into(), b.clone());
        let mut x = one.clone();
        merge(&mut x, &two);
        let mut y = two.clone();
        merge(&mut y, &one);
        assert!(same(&x, &y));
        assert_eq!(x["t"]["1"].v["v"], "y");
        // A column the later writer didn't know stays.
        let mut newer = row(5, "a", "x");
        newer.v.insert("future".into(), "kept".into());
        let mut one = Tables::new();
        one.entry("t".into()).or_default().insert("1".into(), newer);
        let mut two = Tables::new();
        two.entry("t".into())
            .or_default()
            .insert("1".into(), row(10, "b", "y"));
        let mut x = one.clone();
        merge(&mut x, &two);
        let mut y = two.clone();
        merge(&mut y, &one);
        assert!(same(&x, &y));
        assert_eq!(
            (&x["t"]["1"].v["v"], &x["t"]["1"].v["future"]),
            (&"y".into(), &"kept".into())
        );
    }

    #[test]
    fn the_clock_moves_past_what_it_saw() {
        let s = Stamp::next(&Stamp::default(), "a", 100);
        assert_eq!((s.t, s.c), (100, 0));
        // A clock that went back still makes later stamps.
        let s2 = Stamp::next(&s, "a", 50);
        assert!(s2 > s);
        let mut l = Local::default();
        let mut far = Tables::new();
        far.entry("t".into())
            .or_default()
            .insert("1".into(), row(5_000, "b", "z"));
        // One too far ahead moves it only for the row that carries it.
        l.observe(&far, 4_000);
        assert_eq!(l.tick("a", 100).t, 100);
        let seen = &far["t"]["1"].s;
        assert!(l.tick_after(seen, "a", 200) > *seen);
        assert_eq!(l.tick("a", 300).t, 300);
        let last = Stamp {
            t: 5_000,
            c: u32::MAX,
            d: "z".into(),
        };
        assert!(l.tick_after(&last, "a", 400) > last);
        // None comes after the last there can be: never one before it.
        let end = Stamp {
            t: i64::MAX,
            ..last
        };
        assert_eq!(l.tick_after(&end, "z", 400), end);
        l.observe(&far, 5_000);
        assert!(l.tick("a", 100).t >= 5_000);
    }

    #[test]
    fn tombstones_wait_for_every_device() {
        let now = 400 * 86_400 * 1000;
        // A device seen 40 days ago holds them back.
        let seen = now / 1000 - 40 * 86_400;
        assert_eq!(horizon([seen, now / 1000], now), seen * 1000);
        // None older than 30 days goes, a year is the most.
        assert_eq!(horizon([now / 1000], now), now - TOMBSTONE_MIN);
        assert_eq!(horizon([0], now), now - TOMBSTONE_MAX);
        let mut t = Tables::new();
        t.entry("t".into())
            .or_default()
            .insert("old".into(), Row::tombstone(Stamp::default()));
        t.entry("t".into()).or_default().insert(
            "new".into(),
            Row::tombstone(Stamp {
                t: now,
                ..Stamp::default()
            }),
        );
        compact(&mut t, now - 1);
        assert_eq!(t["t"].keys().collect::<Vec<_>>(), ["new"]);
    }

    #[test]
    fn settings_name_accounts_by_their_global_id() {
        let gid = |id: i64| (id == 3).then(|| "abc".to_owned());
        // Notification settings stay per device now.
        assert_eq!(setting_out("notify.loud.3", gid), None);
        assert_eq!(setting_out("notify.mode", gid), None);
        assert_eq!(setting_out("vault.notify_due", gid), None);
        assert_eq!(setting_out("vault.notify_parcels", gid), None);
        assert_eq!(setting_out("desktop.keep_running", gid), None);
        assert_eq!(setting_out("desktop.start_at_login", gid), None);
        assert_eq!(setting_out("contacts.3", gid), None);
        assert_eq!(setting_out("feedback.shake", gid), None);
        // Account-scoped synced settings travel by global id.
        assert_eq!(
            setting_out("account.3.sign_in_alert", gid).as_deref(),
            Some("account.@abc.sign_in_alert")
        );
        assert_eq!(
            setting_out("account.3.oauth", gid).as_deref(),
            Some("account.@abc.oauth")
        );
        // Device-local, or an account this build doesn't know to translate.
        assert_eq!(setting_out("account.3.junk", gid), None);
        assert_eq!(setting_out("account.3.cert.imap.example.org", gid), None);
        assert_eq!(setting_out("draft.signature.3.Drafts.9", gid), None);
        assert_eq!(setting_out("rules.sorted.3", gid), None);
        assert_eq!(setting_out("account.4.sign_in_alert", gid), None);
        assert_eq!(
            setting_out("appearance.theme", gid).as_deref(),
            Some("appearance.theme")
        );
        // How designed emails open travels with the other reading choices.
        assert_eq!(
            setting_out("appearance.open_in", gid).as_deref(),
            Some("appearance.open_in")
        );
        let local = |g: &str| (g == "abc").then_some(7);
        assert_eq!(
            setting_in("account.@abc.sign_in_alert", local).as_deref(),
            Some("account.7.sign_in_alert")
        );
        assert_eq!(setting_in("account.@zzz.sign_in_alert", local), None);
        // An old device's local id never lands on another account here.
        assert_eq!(setting_in("account.3.sign_in_alert", local), None);
        // Notification settings from an older device never overwrite local ones.
        assert_eq!(setting_in("notify.loud.@abc", local), None);
        assert_eq!(setting_in("notify.mode", local), None);
    }

    /// Every known setting key and prefix in the codebase is explicitly
    /// classified as Local, AccountScoped, or Synced so no new setting with
    /// local numeric IDs or device-specific behavior leaks across devices.
    #[test]
    fn every_known_setting_key_is_classified() {
        let local_keys = [
            "hint.swipe_played",
            "search.recent",
            "space.device",
            "space.devices",
            "space.home",
            "space.seen",
            "space.synced_at",
            "space.last_error",
            "space.last_error_at",
            "space.last_attempt",
            "space.identity_lost",
            "nightly.unopened.archived",
            "nightly.unopened.1",
            "rules.sorted.1",
            "rules.not_now",
            "sign_in.told.1",
            "labels.local.1",
            "draft.signature.1.Drafts.42",
            "calendars.default",
            "storage.keep_days",
            "storage.update_backup_to",
            "account_restored.1",
            "contacts.1",
            "desktop.keep_running",
            "desktop.start_at_login",
            "notify.mode",
            "notify.quiet",
            "notify.quiet_from",
            "notify.quiet_to",
            "notify.weekends",
            "notify.while_quiet",
            "notify.loud.1",
            "notify.away.emails",
            "notify.away.names",
            "notify.away.people",
            "vault.notify_parcels",
            "vault.notify_due",
            "feedback.shake",
            "account.1.cert.imap.example.org",
            "account.1.folders",
            "account.1.quota",
            "account.1.junk",
        ];
        for key in local_keys {
            assert_eq!(
                classify_setting(key),
                SettingScope::Local,
                "{key} must stay local"
            );
            assert_eq!(setting_out(key, |_| Some("gid".into())), None, "{key}");
        }

        let account_scoped_keys = ["account.1.sign_in_alert", "account.1.oauth"];
        for key in account_scoped_keys {
            assert_eq!(
                classify_setting(key),
                SettingScope::AccountScoped,
                "{key} must be account-scoped"
            );
            assert!(
                setting_out(key, |_| Some("gid".into()))
                    .unwrap()
                    .contains("@gid"),
                "{key}"
            );
        }

        let synced_keys = [
            "appearance.theme",
            "appearance.compact",
            "appearance.preview_lines",
            "appearance.translate_into",
            "appearance.language",
            "appearance.open_in",
            "privacy.block_remote_images",
            "privacy.stop_pixels",
            "privacy.clean_links",
            "privacy.warn_links",
            "privacy.verified_sender",
            "privacy.sender_pictures",
            "privacy.website_icons",
            "feature.newsletters",
            "feature.vault",
            "feature.attachments",
            "feature.in_short",
            "feature.translate",
            "feature.found_dates",
            "list.order",
            "list.threads",
            "list.swipe_right",
            "list.swipe_left",
            "compose.reply_below",
            "compose.quote_selection",
            "compose.plain.matteo@posta.it",
            "newsletters.archive_read",
            "newsletters.archive_unopened",
            "calendars.conflicts",
            "calendars.find_dates",
            "groups.reply_as_written",
        ];
        for key in synced_keys {
            assert_eq!(
                classify_setting(key),
                SettingScope::Synced,
                "{key} must sync globally"
            );
            assert_eq!(
                setting_out(key, |_| Some("gid".into())).as_deref(),
                Some(key),
                "{key}"
            );
        }

        // Verify every prefix in LOCAL_SETTINGS is represented above.
        for prefix in LOCAL_SETTINGS {
            assert!(
                local_keys.iter().any(|k| k.starts_with(prefix)),
                "LOCAL_SETTINGS entry {prefix:?} is untested"
            );
        }
        // Verify every pattern in ACCOUNT_SETTINGS is represented above.
        for (pre, suf) in ACCOUNT_SETTINGS {
            assert!(
                account_scoped_keys
                    .iter()
                    .any(|k| k.starts_with(pre) && k.ends_with(suf)),
                "ACCOUNT_SETTINGS entry ({pre:?}, {suf:?}) is untested"
            );
        }
    }

    #[test]
    fn what_this_device_stamped_ahead_is_brought_back() {
        let table = |rows: &[(&str, i64, &str)]| {
            let rows = rows
                .iter()
                .map(|(gid, t, d)| ((*gid).to_owned(), row(*t, d, "x")));
            Tables::from([("t".to_owned(), rows.collect::<Table>())])
        };
        let mut mine = table(&[
            ("new", 9_000, "a"),
            ("now", 5, "a"),
            ("theirs", 9_000, "b"),
            ("after", 9_001, "a"),
            ("level", 9_000, "a"),
        ]);
        let space = table(&[("after", 9_000, "b"), ("level", 1_000, "b")]);
        clamp_own(&mut mine, &space, "a", 1_000);
        let t = |gid: &str| mine["t"][gid].s.t;
        assert_eq!((t("new"), t("now")), (1_000, 5));
        assert_eq!((t("theirs"), t("after")), (9_000, 9_001));
        assert!(mine["t"]["level"].beats(&space["t"]["level"]));
        assert_eq!(t("level"), 1_000);
    }
}
