//! The people written to and heard from, and the suggestions made of them.

use std::collections::{HashMap, HashSet};

use rusqlite::{params, Connection, OptionalExtension};

use super::{Result, Store, LIVE, PEOPLE};
use crate::automation::machine_address;
use crate::model::AccountId;

/// Keeps who the person wrote to, from the Sent message `?1`/`?2`/`?3` (an
/// account, a mailbox and a uid), found by its key: the senders the inbox
/// always counts as people. Run for each stored message, so it never walks
/// the whole Sent folder (the mail kept before is read by the `written_to`
/// job of `Store::maintain`).
/// The address books' addresses, to match what is typed against: each
/// card's preferred address first, read in index order.
pub(super) const CONTACTS_TO_SUGGEST: &str =
    "SELECT e.email, c.name, c.org, e.label FROM contact_email e
     JOIN contact_card c ON c.id = e.card
     ORDER BY e.pref DESC, e.card";

pub(super) const NOTE_WRITTEN_TO_ONE: &str = "WITH RECURSIVE split(account, rest, email) AS (
        SELECT account, recipients || ' ', '' FROM message
        WHERE account = ?1 AND mailbox = ?2 AND uid = ?3
          AND folder = 'sent' AND recipients <> ''
        UNION ALL
        SELECT account, substr(rest, instr(rest, ' ') + 1), substr(rest, 1, instr(rest, ' ') - 1)
        FROM split WHERE rest <> '')
    INSERT OR IGNORE INTO written_to (account, email)
    SELECT account, lower(email) FROM split WHERE email <> ''";

/// The correspondents whose address, whole name or a word of it starts
/// with `?1` (`?2` is `?1` followed by the last character there is) in any
/// account not being removed, each once with its times in all of those
/// accounts (the name may be known in one, the Sent mail in another):
/// those written to first, the newest first, then those who wrote, the
/// newest first. It reads the keys that match, never the mail; the caller
/// reads as many as it needs.
pub(super) const CORRESPONDENTS_TYPED: &str = "WITH matched(email) AS (
         SELECT DISTINCT k.email FROM correspondent_key k
         WHERE k.key >= ?1 AND k.key < ?2
           AND k.account NOT IN (SELECT account FROM account_removal))
     SELECT c.email, MAX(c.last_to) AS newest_to, MAX(c.last_from) AS newest_from
     FROM matched m JOIN correspondent c ON c.email = m.email
     WHERE c.account NOT IN (SELECT account FROM account_removal)
     GROUP BY c.email
     ORDER BY newest_to DESC, newest_from DESC, c.email";

/// The name `?1`, an address in lower case, gave in their newest message
/// with one, in any account not being removed; empty when none.
pub(super) const CORRESPONDENT_NAME: &str = "SELECT name FROM correspondent
     WHERE email = ?1 AND name <> '' AND account NOT IN (SELECT account FROM account_removal)
     ORDER BY last_from DESC LIMIT 1";

/// When `?1`, an address in lower case, was last written to and last wrote
/// in any account not being removed; 0 never.
pub(super) const CORRESPONDENT_TIMES: &str =
    "SELECT COALESCE(MAX(last_to), 0), COALESCE(MAX(last_from), 0) FROM correspondent
     WHERE email = ?1 AND account NOT IN (SELECT account FROM account_removal)";

/// Whether `?1` wrote a message that counts as a person's ([`PEOPLE`]):
/// what a correspondent never written to must have to be suggested. It
/// reads that sender's mail alone, on its index.
pub(super) fn correspondent_is_person() -> String {
    format!(
        "SELECT EXISTS (SELECT 1 FROM message m
            WHERE lower(m.from_email) = ?1 AND m.hidden = 0 AND {PEOPLE}{LIVE})"
    )
}

/// The newest message `?1` wrote in account `?2` that counts for
/// `correspondent.last_from` (see [`Seen::sender`]); with `?3` 1, the
/// newest with a name.
pub(super) const CORRESPONDENT_LAST_FROM: &str =
    "SELECT from_name, max(received_at, 1) FROM message INDEXED BY message_by_sender
     WHERE lower(from_email) = ?1 AND account = ?2 AND hidden = 0 AND newsletter = 0
       AND folder NOT IN ('sent', 'drafts', 'newsletters') AND (?3 = 0 OR from_name <> '')
     ORDER BY received_at DESC LIMIT 1";

/// Rows of `correspondent_change` one call of [`note_correspondents`]
/// reads.
const CORRESPONDENT_CHANGES: i64 = 5_000;

/// A message as `correspondent` reads it: one that came (or changed) or,
/// with `gone`, one that went (as it was).
pub(super) struct Seen {
    account: i64,
    folder: String,
    newsletter: bool,
    from_email: String,
    from_name: String,
    recipients: String,
    at: i64,
    gone: bool,
}

impl Seen {
    pub(super) fn read(r: &rusqlite::Row<'_>, gone: bool) -> rusqlite::Result<Self> {
        Ok(Seen {
            account: r.get(0)?,
            folder: r.get(1)?,
            newsletter: r.get::<_, i64>(2)? != 0,
            from_email: r.get(3)?,
            from_name: r.get(4)?,
            recipients: r.get(5)?,
            // 0 is "never" in `correspondent`: mail with no date counts
            // as the oldest there is.
            at: r.get::<_, i64>(6)?.max(1),
            gone,
        })
    }

    /// Who wrote it, in lower case, when it counts as written to the
    /// person: not Sent mail, a draft or a newsletter. Whether the sender
    /// is a person is asked as a suggestion is made
    /// ([`correspondent_is_person`]), since it changes with what the person
    /// does.
    fn sender(&self) -> Option<String> {
        let counts = !self.newsletter
            && !self.from_email.is_empty()
            && !matches!(self.folder.as_str(), "sent" | "drafts" | "newsletters");
        counts.then(|| self.from_email.to_ascii_lowercase())
    }

    /// Who it was written to, in lower case: the recipients of Sent mail.
    fn written_to(&self) -> Vec<String> {
        if self.folder != "sent" {
            return Vec::new();
        }
        self.recipients
            .split_whitespace()
            .map(str::to_ascii_lowercase)
            .collect()
    }
}

/// What a correspondent is found by: the address, the whole name and each
/// word of it (split as [`Store::suggest_recipients`] splits), in lower
/// case. The address is kept in ASCII lower case, as SQL's `lower()` makes
/// it, and is also found by its Unicode lower case, which is how what is
/// typed is read.
fn correspondent_keys(email: &str, name: &str) -> Vec<String> {
    let mut keys = vec![email.to_owned(), email.to_lowercase()];
    let name = name.to_lowercase();
    if !name.trim().is_empty() {
        keys.extend(
            name.split(|c: char| c.is_whitespace() || c == '.' || c == '-')
                .filter(|w| !w.is_empty())
                .map(str::to_owned),
        );
        keys.push(name);
    }
    keys.sort();
    keys.dedup();
    keys
}

/// Brings `correspondent` up to date with messages that came or went:
/// those that came only move the times forward; for those that went, the
/// times are read again from the mail kept (the sender's on its index,
/// one pass over an account's Sent mail for its recipients).
pub(super) fn note_seen(conn: &Connection, seen: &[Seen]) -> Result<()> {
    let mut wrote = conn.prepare_cached(
        "INSERT INTO correspondent (email, account, name, last_from) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (email, account) DO UPDATE SET
            name = CASE WHEN excluded.name <> ''
                         AND (excluded.last_from >= last_from OR name = '')
                        THEN excluded.name ELSE name END,
            last_from = max(last_from, excluded.last_from)",
    )?;
    let mut written = conn.prepare_cached(
        "INSERT INTO correspondent (email, account, last_to) VALUES (?1, ?2, ?3)
         ON CONFLICT (email, account) DO UPDATE SET last_to = max(last_to, excluded.last_to)",
    )?;
    let mut address_key = conn.prepare_cached(
        "INSERT OR IGNORE INTO correspondent_key (key, email, account) VALUES (?1, ?2, ?3)",
    )?;
    let mut address_keys = |email: &str, account: i64| -> Result<()> {
        for key in correspondent_keys(email, "") {
            address_key.execute(params![key, email, account])?;
        }
        Ok(())
    };
    // Whose name may have changed, and whose times are read again.
    let mut rekey: HashSet<(String, i64)> = HashSet::new();
    let mut from_gone: HashSet<(String, i64)> = HashSet::new();
    let mut to_gone: HashMap<i64, HashSet<String>> = HashMap::new();
    for s in seen {
        if s.gone {
            if let Some(email) = s.sender() {
                from_gone.insert((email, s.account));
            }
            for email in s.written_to() {
                to_gone.entry(s.account).or_default().insert(email);
            }
            continue;
        }
        if let Some(email) = s.sender() {
            wrote.execute(params![email, s.account, s.from_name, s.at])?;
            rekey.insert((email, s.account));
        }
        for email in s.written_to() {
            written.execute(params![email, s.account, s.at])?;
            address_keys(&email, s.account)?;
        }
    }
    let mut last_from = conn.prepare_cached(CORRESPONDENT_LAST_FROM)?;
    let mut set_from = conn.prepare_cached(
        "INSERT INTO correspondent (email, account, name, last_from) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (email, account) DO UPDATE SET
            name = excluded.name, last_from = excluded.last_from",
    )?;
    let mut set_to = conn.prepare_cached(
        "INSERT INTO correspondent (email, account, last_to) VALUES (?1, ?2, ?3)
         ON CONFLICT (email, account) DO UPDATE SET last_to = excluded.last_to",
    )?;
    let mut forget = conn.prepare_cached(
        "DELETE FROM correspondent
         WHERE email = ?1 AND account = ?2 AND last_to = 0 AND last_from = 0",
    )?;
    for (email, account) in &from_gone {
        let at: i64 = last_from
            .query_row(params![email, account, 0], |r| r.get(1))
            .optional()?
            .unwrap_or(0);
        let name: String = last_from
            .query_row(params![email, account, 1], |r| r.get(0))
            .optional()?
            .unwrap_or_default();
        set_from.execute(params![email, account, name, at])?;
        forget.execute(params![email, account])?;
        rekey.insert((email.clone(), *account));
    }
    for (account, emails) in &to_gone {
        let mut newest: HashMap<&str, i64> = HashMap::new();
        let mut stmt = conn.prepare_cached(
            "SELECT recipients, received_at FROM message
             WHERE folder = 'sent' AND account = ?1 AND hidden = 0",
        )?;
        let rows = stmt.query_map([account], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?;
        for row in rows {
            let (recipients, at) = row?;
            for email in recipients.split_whitespace() {
                if let Some(email) = emails.get(email.to_ascii_lowercase().as_str()) {
                    let to = newest.entry(email.as_str()).or_default();
                    *to = (*to).max(at.max(1));
                }
            }
        }
        for email in emails {
            let at = newest.get(email.as_str()).copied().unwrap_or(0);
            set_to.execute(params![email, account, at])?;
            address_keys(email, *account)?;
            forget.execute(params![email, account])?;
        }
    }
    let mut name_of =
        conn.prepare_cached("SELECT name FROM correspondent WHERE email = ?1 AND account = ?2")?;
    let mut unkey =
        conn.prepare_cached("DELETE FROM correspondent_key WHERE email = ?1 AND account = ?2")?;
    let mut key = conn.prepare_cached(
        "INSERT OR IGNORE INTO correspondent_key (key, email, account) VALUES (?1, ?2, ?3)",
    )?;
    for (email, account) in &rekey {
        let Some(name) = name_of
            .query_row(params![email, account], |r| r.get::<_, String>(0))
            .optional()?
        else {
            continue;
        };
        unkey.execute(params![email, account])?;
        for k in correspondent_keys(email, &name) {
            key.execute(params![k, email, account])?;
        }
    }
    Ok(())
}

/// Brings `correspondent` up to date with up to [`CORRESPONDENT_CHANGES`]
/// of the changes waiting; true when more are left. Changes of an account
/// gone or being removed are dropped.
pub(super) fn note_correspondents(conn: &Connection) -> Result<bool> {
    let (seen, last, read) = {
        let live: HashSet<i64> = conn
            .prepare_cached(
                "SELECT id FROM account
                 WHERE id NOT IN (SELECT account FROM account_removal)",
            )?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut stmt = conn.prepare_cached(
            "SELECT account, folder, newsletter, from_email, from_name, recipients,
                    received_at, gone, id
             FROM correspondent_change ORDER BY id LIMIT ?1",
        )?;
        let mut rows = stmt.query([CORRESPONDENT_CHANGES])?;
        let (mut seen, mut last, mut read) = (Vec::new(), 0i64, 0i64);
        while let Some(r) = rows.next()? {
            let s = Seen::read(r, r.get::<_, i64>(7)? != 0)?;
            last = r.get(8)?;
            read += 1;
            if live.contains(&s.account) {
                seen.push(s);
            }
        }
        (seen, last, read)
    };
    if read == 0 {
        return Ok(false);
    }
    note_seen(conn, &seen)?;
    conn.execute("DELETE FROM correspondent_change WHERE id <= ?1", [last])?;
    Ok(read == CORRESPONDENT_CHANGES)
}

impl Store {
    /// Brings the people the mail knows up to date with what came, went
    /// or changed since (see `correspondent`). Only on the connection that
    /// writes: a reader ([`Self::open_reader`]) sees them as they were when
    /// the writer last brought them up to date.
    fn note_correspondents(&self) -> Result<()> {
        if self.reader {
            return Ok(());
        }
        let waiting: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM correspondent_change)",
            [],
            |r| r.get(0),
        )?;
        if waiting {
            let tx = self.conn.unchecked_transaction()?;
            while note_correspondents(&tx)? {}
            tx.commit()?;
        }
        Ok(())
    }

    /// The people the person writes to most since `since` (Unix seconds),
    /// then the ones who write most, each with the account their newest
    /// message came to: the "Frequent contacts" of an empty search. Once
    /// anything sent is on the device, only people written to are listed,
    /// so shops and services that write often stay out.
    pub fn frequent_people(&self, since: i64, limit: u32) -> Result<Vec<(Person, AccountId)>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT MAX(m.from_name), lower(m.from_email), COUNT(*),
                    (SELECT n.account FROM message n WHERE lower(n.from_email) = lower(m.from_email)
                     ORDER BY n.received_at DESC LIMIT 1),
                    MAX(m.received_at)
             FROM message m
             WHERE m.hidden = 0 AND m.received_at >= ?1 AND {PEOPLE}
             GROUP BY lower(m.from_email)"
        ))?;
        let mut people = stmt
            .query_map(params![since], |r| {
                Ok((
                    Person {
                        name: r.get(0)?,
                        email: r.get(1)?,
                        messages: r.get(2)?,
                    },
                    AccountId(r.get(3)?),
                    r.get::<_, i64>(4)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut written: HashMap<String, u32> = HashMap::new();
        let mut stmt = self.conn.prepare(
            "SELECT recipients FROM message
             WHERE folder = 'sent' AND hidden = 0 AND received_at >= ?1",
        )?;
        for row in stmt.query_map(params![since], |r| r.get::<_, String>(0))? {
            for email in row?.split_whitespace() {
                *written.entry(email.to_lowercase()).or_default() += 1;
            }
        }
        let to = |p: &Person| written.get(&p.email).copied().unwrap_or(0);
        if people.iter().any(|(p, _, _)| to(p) > 0) {
            people.retain(|(p, _, _)| to(p) > 0);
        }
        people.sort_by(|(a, _, a_at), (b, _, b_at)| {
            (to(b), b.messages, b_at).cmp(&(to(a), a.messages, a_at))
        });
        Ok(people
            .into_iter()
            .take(limit as usize)
            .map(|(p, account, _)| (p, account))
            .collect())
    }

    /// The names and addresses of the people in the mail on this device,
    /// those who wrote most first, up to `limit`, then up to `limit` of
    /// the address books' cards: what a problem report's
    /// log must never carry ([`crate::feedback::set_known_people`]).
    pub fn known_people(&self, limit: u32) -> Result<(Vec<String>, Vec<String>)> {
        let mut stmt = self.conn.prepare(
            "SELECT MAX(from_name), lower(from_email) FROM message
             WHERE from_email IS NOT NULL AND from_email != ''
             GROUP BY lower(from_email) ORDER BY COUNT(*) DESC LIMIT ?1",
        )?;
        let mut names = Vec::new();
        let mut addresses = Vec::new();
        let mut seen_names: HashSet<String> = HashSet::new();
        let mut seen_addresses: HashSet<String> = HashSet::new();
        for row in stmt.query_map(params![limit], |r| {
            Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?))
        })? {
            let (name, email) = row?;
            if let Some(name) = name.filter(|n| !n.trim().is_empty()) {
                seen_names.insert(name.clone());
                names.push(name);
            }
            seen_addresses.insert(email.clone());
            addresses.push(email);
        }
        // The people in the address books, whose names and addresses are
        // just as private.
        let mut stmt = self.conn.prepare(
            "SELECT c.name, e.email FROM contact_card c
             LEFT JOIN contact_email e ON e.card = c.id
             ORDER BY c.id LIMIT ?1",
        )?;
        for row in stmt.query_map(params![limit], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })? {
            let (name, email) = row?;
            if !name.trim().is_empty() && seen_names.insert(name.clone()) {
                names.push(name);
            }
            if let Some(email) = email.filter(|e| seen_addresses.insert(e.clone())) {
                addresses.push(email);
            }
        }
        Ok((names, addresses))
    }

    /// The people to suggest while an address is typed, as on
    /// `ComposeSuggest`: whose name or address starts with `typed` (any word
    /// of the name, or of a contact's organization), first those written
    /// to, then the address books' contacts, then those who wrote, the
    /// most recent first (contacts by name). Mail machines, newsletters
    /// and the person's own addresses are left out; a contact's address is
    /// kept even when it looks like a machine's, since the person saved
    /// it. It reads the people the mail knows (`correspondent`) by what
    /// is typed, on their index, never the whole mailbox.
    pub fn suggest_recipients(&self, typed: &str, limit: usize) -> Result<Vec<Suggestion>> {
        let typed = typed.trim().to_lowercase();
        if typed.is_empty() {
            return Ok(Vec::new());
        }
        self.note_correspondents()?;
        let own: HashSet<String> = self
            .conn
            .prepare(
                "SELECT lower(email) FROM account UNION SELECT lower(email) FROM account_alias",
            )?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let words = |text: &str| -> bool {
            let text = text.to_lowercase();
            text.starts_with(&typed)
                || text
                    .split(|c: char| c.is_whitespace() || c == '.' || c == '-')
                    .any(|w| w.starts_with(&typed))
        };
        // Address -> (name, label) of the contacts that match, the
        // preferred address of a card first when two cards share one.
        let mut contacts: HashMap<String, (String, String)> = HashMap::new();
        let mut stmt = self.conn.prepare(CONTACTS_TO_SUGGEST)?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (email, name, org, label) = row?;
            if own.contains(&email) || contacts.contains_key(&email) {
                continue;
            }
            if email.starts_with(&typed) || words(&name) || (!org.is_empty() && words(&org)) {
                contacts.insert(email, (name, label));
            }
        }
        // Address -> (name, last written to, last wrote) of the people the
        // mail knows whose address or name starts with what is typed: read
        // in the order they are suggested in, each once across the
        // accounts, until `limit` of them (contacts aside) are in.
        let mut known: HashMap<String, (String, i64, i64)> = HashMap::new();
        let mut people = 0;
        let end = format!("{typed}{}", char::MAX);
        let mut matched = self.conn.prepare_cached(CORRESPONDENTS_TYPED)?;
        let mut is_person = self.conn.prepare_cached(&correspondent_is_person())?;
        let mut name_of = self.conn.prepare_cached(CORRESPONDENT_NAME)?;
        let mut rows = matched.query(params![typed, end])?;
        while people < limit {
            let Some(r) = rows.next()? else {
                break;
            };
            let (email, to, from): (String, i64, i64) = (r.get(0)?, r.get(1)?, r.get(2)?);
            let contact = contacts.contains_key(&email);
            // Written to, or a person who wrote (not a list or a machine,
            // which the person may have answered meanwhile).
            let keep = contact
                || (!own.contains(&email)
                    && !machine_address(&email)
                    && (to > 0 || is_person.query_row([&email], |r| r.get(0))?));
            if !keep {
                continue;
            }
            let name: String = name_of
                .query_row([&email], |r| r.get(0))
                .optional()?
                .unwrap_or_default();
            known.insert(email, (name, to, from));
            if !contact {
                people += 1;
            }
        }
        drop(rows);
        // The contacts the mail knows by another key (their card's name or
        // organization): written to, they are suggested with those written
        // to, and with the name in their mail when the card has none.
        let mut times = self.conn.prepare_cached(CORRESPONDENT_TIMES)?;
        for email in contacts.keys() {
            if !known.contains_key(email) {
                let (to, from): (i64, i64) =
                    times.query_row([email], |r| Ok((r.get(0)?, r.get(1)?)))?;
                let name: String = name_of
                    .query_row([email], |r| r.get(0))
                    .optional()?
                    .unwrap_or_default();
                known.insert(email.clone(), (name, to, from));
            }
        }
        let mut found: Vec<(String, (String, i64, i64))> = known.into_iter().collect();
        // Written to first, newest first; then contacts, by name; then who
        // wrote, newest first.
        let tier = |email: &str, at: &(String, i64, i64)| {
            if at.1 > 0 {
                2
            } else if contacts.contains_key(email) {
                1
            } else {
                0
            }
        };
        let contact_name = |email: &str| {
            contacts
                .get(email)
                .map(|(n, _)| n.to_lowercase())
                .unwrap_or_default()
        };
        found.sort_by(|(a_email, a), (b_email, b)| {
            let (ta, tb) = (tier(a_email, a), tier(b_email, b));
            tb.cmp(&ta)
                .then_with(|| match ta {
                    2 => b.1.cmp(&a.1),
                    1 => contact_name(a_email).cmp(&contact_name(b_email)),
                    _ => b.2.cmp(&a.2),
                })
                .then_with(|| a_email.cmp(b_email))
        });
        Ok(found
            .into_iter()
            .take(limit)
            .map(|(email, (name, written, _))| {
                let (from_contacts, contact_name, label) = match contacts.get(&email) {
                    Some((n, l)) => (true, n.clone(), l.clone()),
                    None => (false, String::new(), String::new()),
                };
                Suggestion {
                    // The name the person saved wins over the one in mail.
                    name: if contact_name.is_empty() {
                        name
                    } else {
                        contact_name
                    },
                    email,
                    written_to: written > 0,
                    from_contacts,
                    label,
                }
            })
            .collect())
    }
}

/// Someone who wrote to the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    pub email: String,
    pub messages: u32,
}

/// Someone suggested while an address is typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub name: String,
    /// The address, lowercase.
    pub email: String,
    /// Written to from here ("Wrote to"), or only wrote ("Wrote to you").
    pub written_to: bool,
    /// In one of the person's address books ("Contact").
    pub from_contacts: bool,
    /// The address book's label for this address ("work", "home"), or
    /// empty.
    pub label: String,
}
