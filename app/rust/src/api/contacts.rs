//! An account's contacts (`ContactsAccountToApprove`): the address book
//! on the account's own CardDAV server, found with its sign-in, read to
//! suggest recipients and, behind "Sender pictures", for the photos in
//! the cards. Piuma only reads: nothing is ever written to the server.
//!
//! On by default: an account whose address book is found has its
//! contacts on, until the person turns them off (which deletes them from
//! this device). Discovery runs when the account's Contacts card is first
//! shown, or after the first mail check; contacts are read again with the
//! mail check, at most every 30 minutes, and on "Sync now".
//!
//! Accounts that sign in with a provider's page (Google, Microsoft) come
//! later: they say [`ContactsState::Unavailable`].

use std::collections::HashMap;
use std::sync::Mutex;

use flutter_rust_bridge::frb;
use piuma_core::carddav::{Auth, CardDav, CardDavError, Found, RemoteBook};
use piuma_core::contacts::{ContactWrite, RemoteCard};
use piuma_core::store::AddressBook;
use piuma_core::{Account, AccountId, AccountKind, Login};

use super::engine::{engine, now_secs, reader, store, EngineError, ErrorKind};
use crate::credentials;

/// Contacts are read again at most this often with the mail check.
const EVERY: i64 = 30 * 60;
/// An account where no address book was found is looked at again after
/// this long, in case its provider added one.
const LOOK_AGAIN: i64 = 7 * 86_400;

/// What the person chose, or what discovery found, kept per account in
/// the settings (never synced to other devices): "off", "none <unix>"
/// (nothing found then), "manual" (an address typed by hand), or nothing.
fn choice_key(account: i64) -> String {
    format!("contacts.{account}")
}

/// The keychain entry of an address book's own sign-in ("Use another
/// sign-in"); the account's own is used otherwise.
pub fn contacts_key(account: i64) -> String {
    format!("contacts-{account}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactsState {
    /// Never looked for: [look_for_contacts] does.
    Unknown,
    /// Looking for an address book (a few seconds).
    Looking,
    /// No address book found: one can be typed in.
    NotFound,
    /// Turned off: nothing kept on this device.
    Off,
    /// On, in line with the server (or never read yet).
    On,
    /// Reading the server now: `done` of `total` cards.
    Syncing,
    /// The last read failed ([ContactsStatus::problem]); the cards
    /// already here stay and are still suggested.
    Failed,
    /// An account that signs in with a provider's page: not yet.
    Unavailable,
}

/// How the address book signs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactsVia {
    /// Found on its own with the account's sign-in.
    Account,
    /// An address typed by hand, with the account's sign-in.
    Address,
    /// An address typed by hand, with a user name and password of its own.
    OtherSignIn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactsProblem {
    /// The server refused the sign-in.
    SignIn,
    /// An address book is on a server the sign-in is not trusted with
    /// (another domain than the one discovery found): it is not read.
    Untrusted,
    /// The server can't be reached, or answered with an error.
    Unreachable,
    Other,
}

#[derive(Debug, Clone)]
pub struct ContactsStatus {
    pub state: ContactsState,
    /// Cards kept on this device.
    pub count: u32,
    /// When the address books were last read in full, Unix seconds.
    pub synced_at: Option<i64>,
    /// While [ContactsState::Syncing]: cards read so far, of `total`
    /// (0 while counting).
    pub done: u32,
    pub total: u32,
    /// The server's host, as "dav.example.com".
    pub server: String,
    /// The account's email domain, for "Looking for an address book on
    /// example.com…".
    pub domain: String,
    pub via: ContactsVia,
    /// With [ContactsVia::OtherSignIn]: the user name.
    pub username: String,
    pub problem: Option<ContactsProblem>,
}

/// What is going on now, per account.
#[derive(Debug, Clone, Copy)]
enum Activity {
    Looking,
    Syncing { done: u32, total: u32 },
}

static ACTIVITY: Mutex<Option<HashMap<i64, Activity>>> = Mutex::new(None);

fn activity(account: i64) -> Option<Activity> {
    ACTIVITY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(&account).copied())
}

/// Marks the account busy; false when it already was.
fn start(account: i64, what: Activity) -> bool {
    let mut held = ACTIVITY.lock().unwrap_or_else(|e| e.into_inner());
    let map = held.get_or_insert_with(HashMap::new);
    if map.contains_key(&account) {
        return false;
    }
    map.insert(account, what);
    true
}

fn set_activity(account: i64, what: Activity) {
    if let Some(m) = ACTIVITY.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        m.insert(account, what);
    }
}

fn finish(account: i64) {
    if let Some(m) = ACTIVITY.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        m.remove(&account);
    }
}

impl From<CardDavError> for EngineError {
    fn from(e: CardDavError) -> Self {
        let kind = match &e {
            CardDavError::WrongPassword => ErrorKind::WrongPassword,
            CardDavError::Certificate(r) => return super::engine::certificate_error(r),
            CardDavError::Insecure(_) => ErrorKind::InsecureConnection,
            CardDavError::NotFound(_)
            | CardDavError::Connect { .. }
            | CardDavError::Status { .. } => ErrorKind::Unreachable,
            _ => ErrorKind::Other,
        };
        EngineError::new(kind, e.to_string())
    }
}

/// What a failed read is kept as, in the address book's `error`.
fn problem_code(e: &CardDavError) -> &'static str {
    match e {
        CardDavError::WrongPassword => "sign-in",
        CardDavError::Untrusted(_) => "untrusted",
        CardDavError::Connect { .. }
        | CardDavError::Status { .. }
        | CardDavError::Certificate(_)
        | CardDavError::NotFound(_) => "unreachable",
        _ => "other",
    }
}

fn problem_of(code: &str) -> ContactsProblem {
    match code {
        "sign-in" => ContactsProblem::SignIn,
        "untrusted" => ContactsProblem::Untrusted,
        "unreachable" => ContactsProblem::Unreachable,
        _ => ContactsProblem::Other,
    }
}

fn host_of(url: &str) -> String {
    piuma_core::calendar::host(url).unwrap_or_default()
}

fn domain_of(email: &str) -> String {
    email
        .rsplit_once('@')
        .map_or("", |(_, d)| d)
        .trim()
        .to_ascii_lowercase()
}

/// The account's user name for its own servers, and its mail host.
fn account_sign_in(account: &Account) -> (String, Option<String>) {
    match &account.kind {
        AccountKind::Imap { imap, username, .. } => (
            if username.trim().is_empty() {
                account.email.clone()
            } else {
                username.clone()
            },
            Some(imap.host.clone()),
        ),
        AccountKind::Jmap {
            session_url,
            username,
        } => (
            if username.trim().is_empty() {
                account.email.clone()
            } else {
                username.clone()
            },
            Some(host_of(session_url)).filter(|h| !h.is_empty()),
        ),
    }
}

/// The CardDAV sign-in of an account: its own (the password it signs in
/// to mail with), or the one kept for its address book. None for an
/// account that signs in with a provider's page.
fn auth(account: &Account, login: &Login, other: Option<&str>) -> Option<Auth> {
    match other {
        Some(username) => Some(Auth::Basic {
            username: username.to_owned(),
            password: credentials::load_key(&contacts_key(account.id.0)).ok()?,
        }),
        None => Some(Auth::Basic {
            username: account_sign_in(account).0,
            password: login.password_text()?.to_owned(),
        }),
    }
}

/// Where an account's contacts stand.
#[frb(sync)]
pub fn contacts_status(account_id: i64) -> Result<ContactsStatus, EngineError> {
    let db = reader()?;
    let account = db
        .account(AccountId(account_id))?
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "unknown account"))?;
    let books = db.address_books(Some(account.id))?;
    let choice = db.setting(&choice_key(account_id))?.unwrap_or_default();
    drop(db);
    Ok(status_of(&account, &books, &choice, activity(account_id)))
}

fn status_of(
    account: &Account,
    books: &[AddressBook],
    choice: &str,
    now: Option<Activity>,
) -> ContactsStatus {
    let mut s = ContactsStatus {
        state: ContactsState::Unknown,
        count: books.iter().map(|b| b.cards).sum(),
        synced_at: books.iter().filter_map(|b| b.synced).max(),
        done: 0,
        total: 0,
        server: books.first().map(|b| host_of(&b.url)).unwrap_or_default(),
        domain: domain_of(&account.email),
        via: match books.first() {
            Some(b) if !b.username.is_empty() => ContactsVia::OtherSignIn,
            _ if choice == "manual" => ContactsVia::Address,
            _ => ContactsVia::Account,
        },
        username: books
            .first()
            .map(|b| b.username.clone())
            .unwrap_or_default(),
        problem: books
            .iter()
            .find_map(|b| b.error.as_deref())
            .map(problem_of),
    };
    s.state = match now {
        Some(Activity::Looking) => ContactsState::Looking,
        Some(Activity::Syncing { done, total }) if !books.is_empty() => {
            s.done = done;
            s.total = total;
            ContactsState::Syncing
        }
        _ if !books.is_empty() && s.problem.is_some() => ContactsState::Failed,
        _ if !books.is_empty() => ContactsState::On,
        _ if choice == "off" => ContactsState::Off,
        _ if choice == "oauth" => ContactsState::Unavailable,
        _ if choice.starts_with("none") => ContactsState::NotFound,
        _ => ContactsState::Unknown,
    };
    s
}

fn status_now(account_id: i64) -> Result<ContactsStatus, EngineError> {
    contacts_status(account_id)
}

fn signed_in(account_id: i64) -> Result<(Account, Login), EngineError> {
    super::engine::signed_in(AccountId(account_id))
}

/// Looks for the account's address book with its sign-in, and when one is
/// found turns its contacts on and starts reading them (in the
/// background: [contacts_status] says how far it got). Gives where it
/// stands. Does nothing while the account is busy, or once contacts were
/// turned off.
pub async fn look_for_contacts(account_id: i64) -> Result<ContactsStatus, EngineError> {
    let (account, login) = signed_in(account_id)?;
    look(account, login).await;
    status_now(account_id)
}

async fn look(account: Account, login: Login) {
    let id = account.id.0;
    let Some((choice, has_books)) = (|| {
        let db = store().ok()?;
        let choice = db
            .setting(&choice_key(id))
            .ok()
            .flatten()
            .unwrap_or_default();
        let has_books = db
            .address_books(Some(account.id))
            .is_ok_and(|b| !b.is_empty());
        Some((choice, has_books))
    })() else {
        return;
    };
    if choice == "off" || has_books {
        return;
    }
    let Some(auth) = auth(&account, &login, None) else {
        // Google and Microsoft: a later version.
        if let Ok(db) = store() {
            let _ = db.set_setting(&choice_key(id), "oauth");
        }
        return;
    };
    if !start(id, Activity::Looking) {
        return;
    }
    let (_, mail_host) = account_sign_in(&account);
    let found = match CardDav::new(&auth, &login.pins) {
        Ok(dav) => dav.discover(&account.email, mail_host.as_deref()).await,
        Err(e) => Err(e),
    };
    finish(id);
    // Turned off while it looked: nothing is kept.
    let off = store()
        .ok()
        .and_then(|s| s.setting(&choice_key(id)).ok().flatten())
        .is_some_and(|c| c == "off");
    if off {
        return;
    }
    match found {
        Ok(found) => {
            if keep_found(account.id, &found, "").is_ok() {
                if let Ok(db) = store() {
                    let _ = db.set_setting(&choice_key(id), "");
                }
                spawn_sync(account, login);
            }
        }
        Err(e) => {
            piuma_core::feedback::log(
                piuma_core::feedback::Level::Info,
                "contacts",
                &format!("account {id}: no address book ({})", problem_code(&e)),
            );
            if let Ok(db) = store() {
                let _ = db.set_setting(&choice_key(id), &format!("none {}", now_secs()));
            }
        }
    }
}

/// Keeps the address books discovery found, in place of those the
/// account had, with the servers it trusted (`Found::trust`, given back
/// to `CardDav::trust_saved` on every later read). Books it left out as
/// not trusted are said on the first book, not silently dropped.
fn keep_found(account: AccountId, found: &Found, username: &str) -> Result<(), EngineError> {
    keep_books(
        account,
        &found.home,
        &found.books,
        &[],
        Some(&found.trust),
        username,
    )?;
    if !found.untrusted.is_empty() {
        let db = store()?;
        if let Some(first) = db.address_books(Some(account))?.first() {
            db.set_address_book_error(first.id, "untrusted", now_secs())?;
        }
    }
    Ok(())
}

/// Keeps `books` as the account's address books: those it had and no
/// longer lists go, with their cards, except those in `untrusted` (left
/// out of a listing only because their server is not trusted: forgetting
/// them would delete their cards). `trust`, when given, is kept on each.
fn keep_books(
    account: AccountId,
    home: &str,
    books: &[RemoteBook],
    untrusted: &[String],
    trust: Option<&str>,
    username: &str,
) -> Result<(), EngineError> {
    let db = store()?;
    let old = db.address_books(Some(account))?;
    for b in books {
        let id = db.add_address_book(Some(account), "carddav", home, &b.url, &b.name, username)?;
        if let Some(trust) = trust {
            db.set_address_book_trust(id, trust)?;
        }
    }
    for b in old {
        if !books.iter().any(|f| f.url == b.url) && !untrusted.contains(&b.url) {
            db.delete_address_book(b.id)?;
        }
    }
    Ok(())
}

/// Connects the account's contacts to an address typed by the person
/// ("https://dav.example.com/"), with the account's sign-in, or with
/// `username` and `password` when given ("Use another sign-in", kept in
/// the system keychain). Replaces the address books the account had.
pub async fn connect_contacts(
    account_id: i64,
    url: String,
    username: String,
    password: String,
) -> Result<ContactsStatus, EngineError> {
    let (account, login) = signed_in(account_id)?;
    let url = url.trim();
    let url = if url.contains("://") {
        url.to_owned()
    } else {
        format!("https://{url}")
    };
    let username = username.trim().to_owned();
    let auth = if username.is_empty() {
        auth(&account, &login, None)
            .ok_or_else(|| EngineError::new(ErrorKind::WrongPassword, "signed in with OAuth"))?
    } else {
        Auth::Basic {
            username: username.clone(),
            password: password.clone(),
        }
    };
    let (_, mail_host) = account_sign_in(&account);
    let found = CardDav::new(&auth, &login.pins)?
        .discover(&url, mail_host.as_deref())
        .await?;
    if username.is_empty() {
        credentials::forget_key(&contacts_key(account_id));
    } else {
        credentials::save_key(&contacts_key(account_id), &password)?;
    }
    keep_found(account.id, &found, &username)?;
    store()?.set_setting(&choice_key(account_id), "manual")?;
    spawn_sync(account, login);
    status_now(account_id)
}

/// Turns an account's contacts on (looking for its address book again)
/// or off: then they are deleted from this device, and nothing changes on
/// the server.
pub async fn set_contacts_on(
    account_id: i64,
    enabled: bool,
) -> Result<ContactsStatus, EngineError> {
    if enabled {
        store()?.set_setting(&choice_key(account_id), "")?;
        return look_for_contacts(account_id).await;
    }
    forget_contacts(account_id)?;
    store()?.set_setting(&choice_key(account_id), "off")?;
    status_now(account_id)
}

/// Deletes an account's contacts and their sign-in from this device.
pub(crate) fn forget_contacts(account_id: i64) -> Result<(), EngineError> {
    store()?.delete_address_books(AccountId(account_id))?;
    credentials::forget_key(&contacts_key(account_id));
    finish(account_id);
    Ok(())
}

/// With the account's removal: what it chose goes too.
pub(crate) fn forget_account(account_id: i64) {
    let _ = forget_contacts(account_id);
    if let Ok(db) = store() {
        let _ = db.set_setting(&choice_key(account_id), "");
    }
}

/// "Sync now", "Try again": reads the account's address books now, and
/// gives where they stand after.
pub async fn sync_contacts(account_id: i64) -> Result<ContactsStatus, EngineError> {
    let (account, login) = signed_in(account_id)?;
    if store()?.address_books(Some(account.id))?.is_empty() {
        look(account, login).await;
    } else if start(account_id, Activity::Syncing { done: 0, total: 0 }) {
        sync_account(&account, &login).await;
        finish(account_id);
    }
    status_now(account_id)
}

/// Android only, where the app keeps passwords in the Android Keystore:
/// hands an address book's own password over at start.
#[frb(sync)]
pub fn remember_contacts_password(account_id: i64, password: String) {
    #[cfg(target_os = "android")]
    credentials::remember_key(&contacts_key(account_id), &password);
    #[cfg(not(target_os = "android"))]
    let _ = (account_id, password);
}

/// After a mail check of the account went through: reads its contacts
/// when they are 30 minutes old, or looks for its address book the first
/// time (and again after a week when none was found).
pub(crate) fn after_mail_check(account: Account, login: Login) {
    let id = account.id.0;
    let Ok(db) = store() else { return };
    let Ok(books) = db.address_books(Some(account.id)) else {
        return;
    };
    let choice = db
        .setting(&choice_key(id))
        .ok()
        .flatten()
        .unwrap_or_default();
    drop(db);
    let now = now_secs();
    if activity(id).is_some() {
        return;
    }
    if books.is_empty() {
        let look_again = choice
            .strip_prefix("none ")
            .and_then(|at| at.parse::<i64>().ok())
            .is_some_and(|at| now - at > LOOK_AGAIN);
        if choice.is_empty() || look_again {
            let Ok(engine) = engine() else { return };
            engine.runtime.spawn(look(account, login));
        }
        return;
    }
    let last = books
        .iter()
        .map(|b| b.synced.unwrap_or(0).max(b.error_at.unwrap_or(0)))
        .min()
        .unwrap_or(0);
    if now - last >= EVERY {
        spawn_sync(account, login);
    }
}

fn spawn_sync(account: Account, login: Login) {
    let id = account.id.0;
    if !start(id, Activity::Syncing { done: 0, total: 0 }) {
        return;
    }
    let Ok(engine) = engine() else {
        finish(id);
        return;
    };
    engine.runtime.spawn(async move {
        sync_account(&account, &login).await;
        finish(id);
    });
}

/// Reads every address book of the account; a failure is kept on the
/// book, whose cards stay.
async fn sync_account(account: &Account, login: &Login) {
    let id = account.id.0;
    let Ok(books) = store().and_then(|s| Ok(s.address_books(Some(account.id))?)) else {
        return;
    };
    let Some(first) = books.first() else { return };
    let other = (!first.username.is_empty()).then(|| first.username.clone());
    let now = now_secs();
    let fail = |books: &[AddressBook], code: &str| {
        if let Ok(db) = store() {
            for b in books {
                let _ = db.set_address_book_error(b.id, code, now);
            }
        }
    };
    let Some(auth) = auth(account, login, other.as_deref()) else {
        fail(&books, "sign-in");
        return;
    };
    let dav = match CardDav::new(&auth, &login.pins) {
        Ok(dav) => dav,
        Err(e) => {
            fail(&books, problem_code(&e));
            return;
        }
    };
    // The servers its discovery trusted, as it trusted them: another
    // shard of the same provider stays trusted, nothing else does.
    let home = first.home.clone();
    let (_, mail_host) = account_sign_in(account);
    let email = other.is_none().then_some(account.email.as_str());
    dav.trust_saved(&home, &first.trust, email, mail_host.as_deref());
    // Address books added on the server since come in; those gone go.
    // A listing that fails changes nothing: the books kept are read.
    let mut books = books;
    let mut untrusted = false;
    if !home.is_empty() {
        if let Ok(remote) = dav.address_books(&home).await {
            if !remote.books.is_empty() {
                let kept = keep_books(
                    account.id,
                    &home,
                    &remote.books,
                    &remote.untrusted,
                    None,
                    other.as_deref().unwrap_or(""),
                );
                if kept.is_ok() {
                    if let Ok(b) = store().and_then(|s| Ok(s.address_books(Some(account.id))?)) {
                        books = b;
                    }
                }
            }
            // New books on servers not trusted: said, never read.
            untrusted = remote
                .untrusted
                .iter()
                .any(|u| !books.iter().any(|b| &b.url == u));
        }
    }
    let mut failed = false;
    let (mut done, mut total) = (0u32, 0u32);
    for book in &books {
        let Ok(known) = store().and_then(|s| Ok(s.contact_etags(book.id)?)) else {
            continue;
        };
        let result = dav
            .sync(&book.url, &book.state, &known, |w| {
                match w {
                    ContactWrite::Planned(n) => {
                        total = total.saturating_add(n as u32);
                        set_activity(id, Activity::Syncing { done, total });
                        return Ok(());
                    }
                    ContactWrite::Cards(cards) => {
                        let small = with_thumbnails(cards);
                        write(book.id, &ContactWrite::Cards(&small))?;
                        done = done.saturating_add(cards.len() as u32);
                        set_activity(id, Activity::Syncing { done, total });
                        return Ok(());
                    }
                    _ => {}
                }
                write(book.id, &w)
            })
            .await;
        if let Err(e) = result {
            failed = true;
            if let Ok(db) = store() {
                let _ = db.set_address_book_error(book.id, problem_code(&e), now_secs());
            }
            piuma_core::feedback::log(
                piuma_core::feedback::Level::Warn,
                "contacts",
                &format!("account {id}: can't read an address book ({e})"),
            );
        }
    }
    if untrusted && !failed {
        if let (Some(b), Ok(db)) = (books.first(), store()) {
            let _ = db.set_address_book_error(b.id, "untrusted", now_secs());
        }
    }
}

fn write(book: i64, w: &ContactWrite) -> Result<(), String> {
    store()
        .map_err(|e| e.detail)?
        .write_contacts(book, w, now_secs())
        .map_err(|e| e.to_string())
}

/// The cards with their photos as small square thumbnails, as the store
/// keeps them; a photo that isn't a picture is dropped.
fn with_thumbnails(cards: &[RemoteCard]) -> Vec<RemoteCard> {
    cards
        .iter()
        .map(|c| {
            let mut c = c.clone();
            c.card.photo = c
                .card
                .photo
                .as_deref()
                .and_then(piuma_core::contacts::thumbnail);
            c
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use piuma_core::contacts::BookState;
    use piuma_core::{Security, Server};

    fn account() -> Account {
        let server = |host: &str| Server {
            host: host.into(),
            port: 993,
            security: Security::Tls,
        };
        Account {
            id: AccountId(3),
            name: "Work".into(),
            email: "alex@example.com".into(),
            sender_name: String::new(),
            color: "#2F8F83".into(),
            kind: AccountKind::Imap {
                imap: server("imap.example.com"),
                smtp: server("smtp.example.com"),
                username: String::new(),
            },
        }
    }

    fn book(cards: u32, synced: Option<i64>, error: Option<&str>, username: &str) -> AddressBook {
        AddressBook {
            id: 1,
            account: Some(AccountId(3)),
            kind: "carddav".into(),
            home: "https://dav.example.com/alex/".into(),
            url: "https://dav.example.com/alex/contacts/".into(),
            name: "Contacts".into(),
            username: username.into(),
            state: BookState::default(),
            synced,
            error: error.map(str::to_owned),
            error_at: error.map(|_| 50),
            cards,
            trust: String::new(),
        }
    }

    #[test]
    fn the_card_says_where_contacts_stand() {
        let a = account();
        let s = status_of(&a, &[], "", None);
        assert_eq!(s.state, ContactsState::Unknown);
        assert_eq!(s.domain, "example.com");
        assert_eq!(
            status_of(&a, &[], "", Some(Activity::Looking)).state,
            ContactsState::Looking
        );
        assert_eq!(status_of(&a, &[], "off", None).state, ContactsState::Off);
        assert_eq!(
            status_of(&a, &[], "none 12", None).state,
            ContactsState::NotFound
        );
        assert_eq!(
            status_of(&a, &[], "oauth", None).state,
            ContactsState::Unavailable
        );

        let on = status_of(&a, &[book(412, Some(40), None, "")], "", None);
        assert_eq!(
            (on.state, on.count, on.synced_at, on.server.as_str(), on.via),
            (
                ContactsState::On,
                412,
                Some(40),
                "dav.example.com",
                ContactsVia::Account
            )
        );
        let syncing = status_of(
            &a,
            &[book(1200, None, None, "")],
            "",
            Some(Activity::Syncing {
                done: 1200,
                total: 3480,
            }),
        );
        assert_eq!(
            (syncing.state, syncing.done, syncing.total),
            (ContactsState::Syncing, 1200, 3480)
        );
        // A failed read keeps the cards, and says why.
        let failed = status_of(&a, &[book(412, Some(40), Some("sign-in"), "")], "", None);
        assert_eq!(
            (failed.state, failed.problem, failed.count),
            (ContactsState::Failed, Some(ContactsProblem::SignIn), 412)
        );
        // A book on a server not trusted with the sign-in is said.
        assert_eq!(
            status_of(&a, &[book(3, Some(40), Some("untrusted"), "")], "", None).problem,
            Some(ContactsProblem::Untrusted)
        );
        assert_eq!(
            problem_code(&CardDavError::Untrusted(
                "https://elsewhere.example.net/".into()
            )),
            "untrusted"
        );
        // Typed by hand, with the account's sign-in or another one.
        assert_eq!(
            status_of(&a, &[book(1, None, None, "")], "manual", None).via,
            ContactsVia::Address
        );
        let other = status_of(&a, &[book(1, None, None, "alex2")], "manual", None);
        assert_eq!(
            (other.via, other.username.as_str()),
            (ContactsVia::OtherSignIn, "alex2")
        );
        // Turned off while it was looking: off wins once it is done.
        assert_eq!(status_of(&a, &[], "off", None).state, ContactsState::Off);
    }

    #[test]
    fn an_account_signs_in_to_its_address_book_as_it_does_to_mail() {
        let mut a = account();
        assert_eq!(
            account_sign_in(&a),
            (
                "alex@example.com".to_owned(),
                Some("imap.example.com".to_owned())
            )
        );
        if let AccountKind::Imap { username, .. } = &mut a.kind {
            *username = "alex".into();
        }
        assert_eq!(account_sign_in(&a).0, "alex");
        let pw = Login::password("secret");
        match auth(&a, &pw, None) {
            Some(Auth::Basic { username, .. }) => assert_eq!(username, "alex"),
            other => panic!("{other:?}"),
        }
        let jmap = Account {
            kind: AccountKind::Jmap {
                session_url: "https://api.example.com/jmap/session".into(),
                username: String::new(),
            },
            ..account()
        };
        assert_eq!(
            account_sign_in(&jmap),
            (
                "alex@example.com".to_owned(),
                Some("api.example.com".to_owned())
            )
        );
    }
}
