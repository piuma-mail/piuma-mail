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
//! Google accounts read their contacts from Google's CardDAV server with
//! the account's OAuth token, once the person granted the contacts scope
//! (new sign-ins ask for it; accounts added before ask once, from the
//! card: [`ContactsState::NeedsConsent`]). The token goes to Google's
//! CardDAV server alone (`carddav::provider_carddav`), never to an
//! address typed by hand. Microsoft accounts read theirs from Microsoft
//! Graph (`piuma_core::graph`, `Contacts.Read`), with a token of its own
//! that goes to `graph.microsoft.com` alone; the same states and choices
//! apply, but the sign-in asks for mail alone, so a Microsoft account
//! starts at [`ContactsState::NeedsConsent`] and `Contacts.Read` is asked
//! for only from the card ("Allow in the browser").

use std::collections::HashMap;
use std::sync::Mutex;

use flutter_rust_bridge::frb;
use piuma_core::carddav::{Auth, CardDav, CardDavError, Found, RemoteBook};
use piuma_core::contacts::{BookState, ContactWrite};
use piuma_core::graph::Graph;
use piuma_core::store::AddressBook;
use piuma_core::{Account, AccountId, AccountKind, Login, Store};

use super::engine::{engine, now_secs, reader, store, EngineError, ErrorKind, StoreGuard};
use crate::credentials;

/// Contacts are read again at most this often with the mail check.
const EVERY: i64 = 30 * 60;
/// An account where no address book was found is looked at again after
/// this long, in case its provider added one.
const LOOK_AGAIN: i64 = 7 * 86_400;

/// What the person chose, or what discovery found, kept per account in
/// the settings (never synced to other devices): "off", "none <unix>"
/// (nothing found then), "manual" (an address typed by hand), "oauth" (a
/// provider Piuma reads no contacts from), "consent" (Google, Microsoft: the
/// contacts scope never granted), "declined" (not granted on the
/// provider's page), or nothing.
fn choice_key(account: i64) -> String {
    format!("contacts.{account}")
}

/// The keychain entry of an address book's own sign-in ("Use another
/// sign-in"); the account's own is used otherwise. Only touched with the
/// store held, so it always goes with the address books kept.
pub(crate) fn contacts_key(account: i64) -> String {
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
    /// An account that signs in with the page of a provider Piuma reads
    /// no contacts from.
    Unavailable,
    /// The contacts scope never granted: a Google account added before
    /// contacts, or any Microsoft account until the person allows it
    /// (the sign-in asks for mail alone). "Allow in the browser"
    /// ([allow_contacts]).
    NeedsConsent,
    /// The contacts scope not granted on the provider's page.
    ConsentDeclined,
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
    /// The provider's own server, with the account's OAuth sign-in
    /// ([ContactsStatus::provider]).
    Provider,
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
    /// The provider whose page the account signs in with, when it reads
    /// contacts that way ("Google", "Microsoft"); empty otherwise.
    pub provider: String,
}

/// What is going on now, per account.
#[frb(ignore)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Activity {
    Looking,
    Syncing { done: u32, total: u32 },
}

/// What runs for each account, and since when it counts.
#[frb(ignore)]
#[derive(Default)]
struct Activities {
    /// Moves on whenever what is on its way for an account stops counting
    /// (its contacts turned off, the account removed, another address
    /// typed): a look or a sync started before writes nothing after.
    generation: HashMap<i64, u64>,
    /// The look or sync running for an account, with the generation it
    /// started in.
    now: HashMap<i64, (u64, Activity)>,
}

static ACTIVITY: Mutex<Option<Activities>> = Mutex::new(None);

/// Never called while holding [`ACTIVITY`]; may be called while holding
/// the store (the store is always taken first).
fn activities<R>(f: impl FnOnce(&mut Activities) -> R) -> R {
    let mut held = ACTIVITY.lock().unwrap_or_else(|e| e.into_inner());
    f(held.get_or_insert_with(Activities::default))
}

fn activity(account: i64) -> Option<Activity> {
    activities(|a| a.now.get(&account).map(|(_, what)| *what))
}

/// What a look, a sync or a connection started in: it may write what it
/// found only while that is still the account's generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ticket {
    account: i64,
    generation: u64,
}

impl Ticket {
    fn current(&self) -> bool {
        activities(|a| a.generation.get(&self.account).copied().unwrap_or(0) == self.generation)
    }

    /// The store, to keep what was found, while it still counts: the
    /// account's generation is the one this started in, the account is
    /// still there and its contacts aren't off. Checked with the store
    /// held, so turning contacts off (which moves the generation on
    /// before deleting) can't slip in between.
    fn store(&self) -> Option<StoreGuard<'static>> {
        let db = store().ok()?;
        let counts = self.current()
            && db.account(AccountId(self.account)).ok().flatten().is_some()
            && db
                .setting(&choice_key(self.account))
                .ok()
                .flatten()
                .as_deref()
                != Some("off");
        counts.then_some(db)
    }
}

/// Everything on its way for the account stops counting: what it would
/// still write is dropped, and the account is free for a new look or
/// sync at once. Gives the new generation.
fn move_on(account: i64) -> Ticket {
    activities(|a| {
        let g = a.generation.entry(account).or_insert(0);
        *g += 1;
        a.now.remove(&account);
        Ticket {
            account,
            generation: *g,
        }
    })
}

/// A look or a sync running: the account is busy until it is dropped,
/// also when the task panics or is cancelled.
struct Busy {
    ticket: Ticket,
}

/// Marks the account busy; None when it already was.
fn start(account: i64, what: Activity) -> Option<Busy> {
    activities(|a| {
        if a.now.contains_key(&account) {
            return None;
        }
        let generation = a.generation.get(&account).copied().unwrap_or(0);
        a.now.insert(account, (generation, what));
        Some(Busy {
            ticket: Ticket {
                account,
                generation,
            },
        })
    })
}

impl Busy {
    fn set(&self, what: Activity) {
        let t = self.ticket;
        activities(|a| {
            if let Some(now) = a.now.get_mut(&t.account) {
                if now.0 == t.generation {
                    now.1 = what;
                }
            }
        });
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        let t = self.ticket;
        // Only its own: a newer one started since stays.
        activities(|a| {
            if a.now
                .get(&t.account)
                .is_some_and(|(g, _)| *g == t.generation)
            {
                a.now.remove(&t.account);
            }
        });
    }
}

impl From<CardDavError> for EngineError {
    fn from(e: CardDavError) -> Self {
        let kind = match &e {
            CardDavError::WrongPassword => ErrorKind::WrongPassword,
            CardDavError::Certificate(r) => return super::engine::certificate_error(r),
            CardDavError::Insecure(_) => ErrorKind::InsecureConnection,
            CardDavError::Untrusted(_) => ErrorKind::Untrusted,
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

/// The provider whose contacts an OAuth sign-in reads (its id: "google",
/// "microsoft"), when it has a contacts scope and a server for them:
/// CardDAV, or Microsoft Graph.
fn contacts_provider(provider: &str) -> Option<&'static piuma_core::oauth::Provider> {
    piuma_core::oauth::provider(provider).filter(|p| {
        p.contacts_scope.is_some()
            && (piuma_core::carddav::provider_carddav(&p.id).is_some()
                || piuma_core::graph::serves(&p.id))
    })
}

/// The address book kind a provider's contacts are kept as.
fn provider_kind(provider: &piuma_core::oauth::Provider) -> &'static str {
    if piuma_core::graph::serves(&provider.id) {
        "graph"
    } else {
        "carddav"
    }
}

/// What reads an account's address books: a CardDAV client, or Graph.
enum Reader {
    Dav(CardDav),
    Graph(Graph),
}

impl Reader {
    /// Reads the provider's server with `auth`, its token: Graph, or its
    /// CardDAV server alone (`CardDav::trust_provider`).
    fn for_provider(
        auth: &Auth,
        login: &Login,
        provider: &piuma_core::oauth::Provider,
    ) -> Result<Self, CardDavError> {
        if piuma_core::graph::serves(&provider.id) {
            let Auth::Bearer(token) = auth else {
                return Err(CardDavError::WrongPassword);
            };
            return Ok(Reader::Graph(Graph::new(token)?));
        }
        let dav = CardDav::new(auth, &login.pins)?;
        dav.trust_provider(&provider.id);
        Ok(Reader::Dav(dav))
    }

    /// The address book kind it reads.
    fn kind(&self) -> &'static str {
        match self {
            Reader::Dav(_) => "carddav",
            Reader::Graph(_) => "graph",
        }
    }

    /// Whether a request to `url` may carry the sign-in now.
    fn trusts(&self, url: &str) -> bool {
        match self {
            Reader::Dav(dav) => dav.trusts(url),
            Reader::Graph(graph) => graph.trusts(url),
        }
    }

    async fn sync<F>(
        &self,
        book: &str,
        state: &BookState,
        known: &HashMap<String, String>,
        write: F,
    ) -> Result<piuma_core::carddav::Synced, CardDavError>
    where
        F: FnMut(ContactWrite<'_>) -> Result<(), String>,
    {
        match self {
            Reader::Dav(dav) => dav.sync(book, state, known, write).await,
            Reader::Graph(graph) => graph.sync(book, state, known, write).await,
        }
    }
}

/// As [contacts_provider], for a login.
fn login_provider(login: &Login) -> Option<&'static piuma_core::oauth::Provider> {
    contacts_provider(&login.session()?.provider().id)
}

/// The provider an account signs in with, from the settings.
fn account_provider(db: &Store, account: i64) -> Option<&'static piuma_core::oauth::Provider> {
    let id = db.setting(&crate::login::oauth_key(account)).ok()??;
    contacts_provider(&id)
}

/// The choice as it counts for an account whose provider has contacts:
/// "oauth", kept by a version that had none for it, counts as nothing.
fn choice_for(choice: String, provider: bool) -> String {
    if provider && choice == "oauth" {
        String::new()
    } else {
        choice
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
    let provider = account_provider(&db, account_id);
    let choice = choice_for(
        db.setting(&choice_key(account_id))?.unwrap_or_default(),
        provider.is_some(),
    );
    drop(db);
    let mut s = status_with(
        &account,
        &books,
        &choice,
        activity(account_id),
        provider.map(|p| p.name.as_str()),
    );
    // Before a book is kept, the provider's server is where it is looked
    // for: not the email's domain (a Google Workspace one).
    if s.server.is_empty() {
        if let Some(p) = provider {
            if piuma_core::graph::serves(&p.id) {
                s.server = host_of(piuma_core::graph::origin());
            } else if let Some((_, origin)) = piuma_core::carddav::provider_carddav(&p.id) {
                s.server = host_of(origin);
            }
        }
    }
    Ok(s)
}

#[cfg(test)]
fn status_of(
    account: &Account,
    books: &[AddressBook],
    choice: &str,
    now: Option<Activity>,
) -> ContactsStatus {
    status_with(account, books, choice, now, None)
}

/// Where contacts stand; `provider` names the provider an account that
/// signs in with its page reads them from.
fn status_with(
    account: &Account,
    books: &[AddressBook],
    choice: &str,
    now: Option<Activity>,
    provider: Option<&str>,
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
            _ if provider.is_some() => ContactsVia::Provider,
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
        provider: provider.unwrap_or_default().to_owned(),
    };
    // Google took the contacts scope back: the cards stay, and the card
    // asks for it again.
    let consent_gone = books.iter().any(|b| b.error.as_deref() == Some("consent"));
    s.state = match now {
        Some(Activity::Looking) => ContactsState::Looking,
        Some(Activity::Syncing { done, total }) if !books.is_empty() => {
            s.done = done;
            s.total = total;
            ContactsState::Syncing
        }
        // Left unticked on the provider's page: the cards kept stay
        // counted, never read again until the person allows it. Said so
        // also over a "consent" a sync kept before the person answered.
        _ if choice == "declined" => {
            s.problem = None;
            ContactsState::ConsentDeclined
        }
        _ if !books.is_empty() && consent_gone => {
            s.problem = None;
            ContactsState::NeedsConsent
        }
        _ if !books.is_empty() && s.problem.is_some() => ContactsState::Failed,
        _ if !books.is_empty() => ContactsState::On,
        _ if choice == "off" => ContactsState::Off,
        _ if choice == "oauth" => ContactsState::Unavailable,
        _ if choice == "consent" => ContactsState::NeedsConsent,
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

/// The account's choice, and whether it has address books.
fn choice_and_books(account: AccountId) -> Option<(String, bool)> {
    let db = store().ok()?;
    let choice = db
        .setting(&choice_key(account.0))
        .ok()
        .flatten()
        .unwrap_or_default();
    let has_books = !db.address_books(Some(account)).ok()?.is_empty();
    Some((choice, has_books))
}

async fn look(account: Account, login: Login) {
    let id = account.id.0;
    let Some((choice, has_books)) = choice_and_books(account.id) else {
        return;
    };
    // Left unticked on the provider's page: never asked again until the
    // person allows it ([after_consent] clears it then).
    if choice == "off" || choice == "manual" || choice == "declined" || has_books {
        return;
    }
    if login.is_oauth() {
        match login_provider(&login) {
            Some(provider) => look_provider(account, login, provider).await,
            // A provider without contacts.
            None => {
                if let Ok(db) = store() {
                    let _ = db.set_setting(&choice_key(id), "oauth");
                }
            }
        }
        return;
    }
    let Some(auth) = auth(&account, &login, None) else {
        return;
    };
    let Some(busy) = start(id, Activity::Looking) else {
        return;
    };
    let (_, mail_host) = account_sign_in(&account);
    let found = match CardDav::new(&auth, &login.pins) {
        Ok(dav) => dav.discover(&account.email, mail_host.as_deref()).await,
        Err(e) => Err(e),
    };
    found_or_not(account, login, busy, found, "carddav");
}

/// What the account's OAuth sign-in lets it read: a token for the
/// provider's contacts server, or why not.
enum ProviderSignIn {
    Token(Auth),
    /// The person never granted the contacts scope, or took it back.
    NoConsent,
    Failed(piuma_core::oauth::TokenError),
}

/// The token for the provider's contacts server: Google's mail token,
/// which carries the contacts scope, or Microsoft's own for Graph
/// (`Session::contacts_token`).
async fn provider_sign_in(login: &Login) -> ProviderSignIn {
    let Some(session) = login.session() else {
        return ProviderSignIn::NoConsent;
    };
    signed_with(session.contacts_token().await)
}

/// After the provider's server refused the token in hand (401 or 403): a
/// new one, as mail does once, unless the person took the contacts scope
/// back meanwhile.
async fn provider_renewed(login: &Login) -> ProviderSignIn {
    let Some(session) = login.session() else {
        return ProviderSignIn::NoConsent;
    };
    signed_with(session.renew_contacts_token().await)
}

fn signed_with(
    token: Result<Option<piuma_core::oauth::Zeroizing<String>>, piuma_core::oauth::TokenError>,
) -> ProviderSignIn {
    match token {
        Ok(Some(token)) => ProviderSignIn::Token(Auth::Bearer(token.to_string())),
        Ok(None) => ProviderSignIn::NoConsent,
        Err(e) => ProviderSignIn::Failed(e),
    }
}

/// What the address books say when the provider gave no token.
fn token_code(e: &piuma_core::oauth::TokenError) -> &'static str {
    match e {
        piuma_core::oauth::TokenError::Rejected(_) => "sign-in",
        piuma_core::oauth::TokenError::Offline(_) => "unreachable",
    }
}

/// A reader of the provider's server, with a new token after the one in
/// hand was refused; else the code the address books keep.
async fn renewed_reader(
    login: &Login,
    provider: &piuma_core::oauth::Provider,
) -> Result<Reader, &'static str> {
    match provider_renewed(login).await {
        ProviderSignIn::Token(auth) => {
            Reader::for_provider(&auth, login, provider).map_err(|e| problem_code(&e))
        }
        ProviderSignIn::NoConsent => Err("consent"),
        ProviderSignIn::Failed(e) => Err(token_code(&e)),
    }
}

/// [look] for an account that signs in with a provider's page: its
/// provider's server alone (CardDAV, or Graph), with its token, once the
/// person granted the contacts scope. Without it, the card asks for it.
async fn look_provider(
    account: Account,
    login: Login,
    provider: &'static piuma_core::oauth::Provider,
) {
    let id = account.id.0;
    let Some(busy) = start(id, Activity::Looking) else {
        return;
    };
    let kind = provider_kind(provider);
    let discover = |auth: Auth| {
        let pins = login.pins.clone();
        let email = account.email.clone();
        async move {
            if kind == "graph" {
                let Auth::Bearer(token) = &auth else {
                    return Err(CardDavError::WrongPassword);
                };
                // Graph's contacts folders: the default one always is.
                let listed = Graph::new(token)?.books().await?;
                return Ok(Found {
                    home: piuma_core::graph::home(),
                    books: listed.books,
                    untrusted: Vec::new(),
                    trust: String::new(),
                });
            }
            match CardDav::new(&auth, &pins) {
                Ok(dav) => dav
                    .discover_provider(&provider.id)
                    .await
                    .unwrap_or(Err(CardDavError::NotFound(email))),
                Err(e) => Err(e),
            }
        }
    };
    let mut signed = provider_sign_in(&login).await;
    let mut renewed = false;
    let found = loop {
        let auth = match signed {
            ProviderSignIn::Token(auth) => auth,
            ProviderSignIn::NoConsent => {
                if let Some(db) = busy.ticket.store() {
                    let choice = db.setting(&choice_key(id)).ok().flatten();
                    let has_books = db
                        .address_books(Some(account.id))
                        .is_ok_and(|b| !b.is_empty());
                    // Left unticked stays said so; typed or found
                    // meanwhile stays as it is.
                    if !has_books && !matches!(choice.as_deref(), Some("declined" | "manual")) {
                        let _ = db.set_setting(&choice_key(id), "consent");
                    }
                }
                return;
            }
            ProviderSignIn::Failed(e) => {
                piuma_core::feedback::log(
                    piuma_core::feedback::Level::Info,
                    "contacts",
                    &format!("account {id}: no token for contacts ({e})"),
                );
                break Err(CardDavError::WrongPassword);
            }
        };
        let found = discover(auth).await;
        // The token refused (401, 403): a new one, once, as mail does.
        if matches!(found, Err(CardDavError::WrongPassword)) && !renewed {
            // Turned off, or signed in again, meanwhile: no new token.
            if !busy.ticket.current() {
                return;
            }
            renewed = true;
            signed = provider_renewed(&login).await;
            continue;
        }
        break found;
    };
    found_or_not(account, login, busy, found, kind);
}

/// Keeps what a look found (address books of `kind`) and starts reading
/// it, or says nothing was found.
fn found_or_not(
    account: Account,
    login: Login,
    busy: Busy,
    found: Result<Found, CardDavError>,
    kind: &str,
) {
    let id = account.id.0;
    let ticket = busy.ticket;
    let kept = match found {
        Ok(found) => keep_looked(ticket, &found, kind),
        Err(e) => {
            piuma_core::feedback::log(
                piuma_core::feedback::Level::Info,
                "contacts",
                &format!("account {id}: no address book ({})", problem_code(&e)),
            );
            if let Some(db) = ticket.store() {
                // Typed by hand, or left unticked on the provider's page
                // meanwhile: stays said so.
                let kept = db
                    .setting(&choice_key(id))
                    .ok()
                    .flatten()
                    .is_some_and(|c| c == "manual" || c == "declined");
                let has_books = db
                    .address_books(Some(account.id))
                    .is_ok_and(|b| !b.is_empty());
                if !kept && !has_books {
                    let _ = db.set_setting(&choice_key(id), &format!("none {}", now_secs()));
                }
            }
            false
        }
    };
    drop(busy);
    if kept {
        spawn_sync(account, login);
    }
}

/// After a sign-in with the provider's page (a new account, signing in
/// again, "Allow in the browser"): what the person granted decides what
/// the card says next. Granted, the account looks for its address book
/// again; left unticked, the card says so. A page that didn't ask for
/// contacts (`asked` false: Microsoft's sign-in, which asks for mail
/// alone) changes the card only when contacts were granted before; else
/// it stays as it was, and a new account's card asks for the OK
/// ([`ContactsState::NeedsConsent`]).
pub(crate) fn after_consent(account_id: i64, provider: &str, granted: Option<bool>, asked: bool) {
    if contacts_provider(provider).is_none() {
        return;
    }
    let Ok(db) = store() else { return };
    // A look or sync on its way with the old sign-in stops counting: it
    // would hold the account busy, and could write "consent" over what
    // the person just granted. Under the store's lock, as
    // [forget_held] does.
    move_on(account_id);
    if db.account(AccountId(account_id)).ok().flatten().is_none() {
        return;
    }
    let choice = db
        .setting(&choice_key(account_id))
        .ok()
        .flatten()
        .unwrap_or_default();
    // What the person chose stays: off, or an address typed by hand.
    if choice == "off" || choice == "manual" {
        return;
    }
    // Not asked on this page, and not granted before: nothing new said,
    // but for a new account the card asks for the OK straight away,
    // without a look that would only learn so.
    if !asked && granted != Some(true) {
        let has_books = db
            .address_books(Some(AccountId(account_id)))
            .is_ok_and(|b| !b.is_empty());
        if granted == Some(false) && choice.is_empty() && !has_books {
            let _ = db.set_setting(&choice_key(account_id), "consent");
        }
        return;
    }
    let next = match granted {
        Some(false) => "declined",
        // Granted, or not said: looked for again.
        _ => "",
    };
    // Books kept since the scope was taken back say so until a sync
    // goes through again.
    let _ = db.set_setting(&choice_key(account_id), next);
}

/// Keeps what a look found, unless it no longer counts: contacts turned
/// off or the account removed meanwhile, or an address typed by hand (or
/// found by another look) since, which stays.
fn keep_looked(ticket: Ticket, found: &Found, kind: &str) -> bool {
    let account = AccountId(ticket.account);
    let Some(db) = ticket.store() else {
        return false;
    };
    let typed = db
        .setting(&choice_key(ticket.account))
        .ok()
        .flatten()
        .is_some_and(|c| c == "manual");
    if typed
        || db
            .address_books(Some(account))
            .map_or(true, |b| !b.is_empty())
    {
        return false;
    }
    keep_found(&db, account, found, "", kind).is_ok()
        && db.set_setting(&choice_key(ticket.account), "").is_ok()
}

/// Keeps the address books discovery found, in place of those the
/// account had, with the servers it trusted (`Found::trust`, given back
/// to `CardDav::trust_saved` on every later read). Books it left out as
/// not trusted are said on the first book, not silently dropped.
fn keep_found(
    db: &Store,
    account: AccountId,
    found: &Found,
    username: &str,
    kind: &str,
) -> Result<(), EngineError> {
    keep_books(
        db,
        account,
        BooksFound {
            kind,
            home: &found.home,
            books: &found.books,
            untrusted: &[],
            trust: &found.trust,
            username,
            replace_all: true,
        },
    )?;
    if !found.untrusted.is_empty() {
        if let Some(first) = db.address_books(Some(account))?.first() {
            db.set_address_book_error(first.id, "untrusted", now_secs())?;
        }
    }
    Ok(())
}

/// Address books a look or a listing found.
struct BooksFound<'a> {
    /// "carddav" or "graph".
    kind: &'a str,
    home: &'a str,
    books: &'a [RemoteBook],
    /// Left out of the listing only because their server is not trusted.
    untrusted: &'a [String],
    /// The servers their discovery trusted.
    trust: &'a str,
    username: &'a str,
    /// Whether they replace every address book the account had (a look,
    /// an address typed), or only those of their `kind` (a listing).
    replace_all: bool,
}

/// Keeps `books` as the account's address books, each with `trust` (the
/// servers their discovery trusted: a book that comes in later is
/// trusted as those found with it, never more). Those it had and no
/// longer lists go, with their cards, except those in `untrusted` (left
/// out of a listing only because their server is not trusted: forgetting
/// them would delete their cards).
fn keep_books(db: &Store, account: AccountId, found: BooksFound) -> Result<(), EngineError> {
    let BooksFound {
        kind,
        home,
        books,
        untrusted,
        trust,
        username,
        replace_all,
    } = found;
    let old = db.address_books(Some(account))?;
    for b in books {
        let id = db.add_address_book(Some(account), kind, home, &b.url, &b.name, username)?;
        db.set_address_book_trust(id, trust)?;
    }
    for b in old {
        // A listing only of books of its kind: Graph's folders say
        // nothing of a CardDAV book, and the other way round.
        let replaced = replace_all || b.kind == kind;
        if replaced && !books.iter().any(|f| f.url == b.url) && !untrusted.contains(&b.url) {
            db.delete_address_book(b.id)?;
        }
    }
    Ok(())
}

/// The address book's own sign-in ("Use another sign-in").
#[derive(Debug, Clone)]
pub struct ContactsSignIn {
    pub username: String,
    pub password: String,
}

/// An address typed by the person, as one to sign in to: https only, and
/// never with a user name or password inside it (they'd travel with
/// every request, and be kept in the clear).
fn typed_address(typed: &str) -> Result<String, EngineError> {
    let typed = typed.trim();
    let address = if typed.contains("://") {
        typed.to_owned()
    } else {
        format!("https://{typed}")
    };
    let url = url::Url::parse(&address)
        .map_err(|e| EngineError::new(ErrorKind::Unreachable, e.to_string()))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(EngineError::new(
            ErrorKind::Other,
            "a user name or password inside the address",
        ));
    }
    if url.scheme() != "https" {
        return Err(EngineError::new(
            ErrorKind::InsecureConnection,
            format!("{address} is not a secure (https) address"),
        ));
    }
    // As the URL says it (host lowercased, no default port, no empty
    // user info), so it compares with what the server lists.
    Ok(url.into())
}

/// The sign-in for an address typed by the person: `other` when given,
/// which needs a user name (and never falls back to the account's
/// password, which must not go to a server the person merely typed with
/// another sign-in in mind), else the account's own.
fn typed_sign_in(
    account: &Account,
    login: &Login,
    other: Option<&ContactsSignIn>,
) -> Result<Auth, EngineError> {
    match other {
        Some(s) => {
            let username = s.username.trim();
            if username.is_empty() {
                return Err(EngineError::new(
                    ErrorKind::WrongPassword,
                    "another sign-in needs a user name",
                ));
            }
            Ok(Auth::Basic {
                username: username.to_owned(),
                password: s.password.clone(),
            })
        }
        None => auth(account, login, None)
            .ok_or_else(|| EngineError::new(ErrorKind::WrongPassword, "signed in with OAuth")),
    }
}

/// Connects the account's contacts to an address typed by the person
/// ("https://dav.example.com/"), with the account's sign-in, or with
/// `other` ("Use another sign-in", its password kept in the system
/// keychain). Replaces the address books the account had; a look or a
/// sync on its way for the account stops counting.
pub async fn connect_contacts(
    account_id: i64,
    url: String,
    other: Option<ContactsSignIn>,
) -> Result<ContactsStatus, EngineError> {
    let (account, login) = signed_in(account_id)?;
    let url = typed_address(&url)?;
    let auth = typed_sign_in(&account, &login, other.as_ref())?;
    // A sync of the old address still on its way writes nothing more.
    let ticket = move_on(account_id);
    let (_, mail_host) = account_sign_in(&account);
    let found = CardDav::new(&auth, &login.pins)?
        .discover(&url, mail_host.as_deref())
        .await?;
    keep_connected(ticket, &found, other.as_ref())?;
    spawn_sync(account, login);
    status_now(account_id)
}

/// Keeps the address books found at an address typed by the person, and
/// the sign-in of their own, while `ticket` still counts. The keychain
/// changes with the store held, as everything else that touches the
/// address book's password does: the new password before the books that
/// need it, the old one forgotten only once the books no longer do, and
/// what was there before put back when keeping them fails.
fn keep_connected(
    ticket: Ticket,
    found: &Found,
    other: Option<&ContactsSignIn>,
) -> Result<(), EngineError> {
    let account = AccountId(ticket.account);
    let db = ticket
        .store()
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "contacts changed meanwhile"))?;
    let key = contacts_key(account.0);
    let username = match other {
        Some(s) => s.username.trim(),
        None => "",
    };
    let before = match other {
        Some(s) => {
            let before = credentials::load_key(&key).ok();
            credentials::save_key(&key, &s.password)?;
            before
        }
        None => None,
    };
    let kept = keep_found(&db, account, found, username, "carddav")
        .and_then(|()| Ok(db.set_setting(&choice_key(account.0), "manual")?));
    if let Err(e) = kept {
        if other.is_some() {
            match before {
                Some(p) => {
                    let _ = credentials::save_key(&key, &p);
                }
                None => credentials::forget_key(&key),
            }
        }
        return Err(e);
    }
    // A look or a sync started while this one connected (of what the
    // account had before) writes nothing either.
    move_on(account.0);
    if other.is_none() {
        credentials::forget_key(&key);
    }
    Ok(())
}

/// Turns an account's contacts on (looking for its address book again)
/// or off: then they are deleted from this device, and nothing changes on
/// the server.
pub async fn set_contacts_on(
    account_id: i64,
    enabled: bool,
) -> Result<ContactsStatus, EngineError> {
    if enabled {
        // Signed in first: an account that can't look stays off, not
        // "never looked for" with nothing looking.
        let (account, login) = signed_in(account_id)?;
        store()?.set_setting(&choice_key(account_id), "")?;
        look(account, login).await;
        return status_now(account_id);
    }
    {
        // Off first, then everything else with the store still held: a
        // look, a sync or turning them on again can't keep anything in
        // between.
        let db = store()?;
        db.set_setting(&choice_key(account_id), "off")?;
        forget_held(&db, account_id)?;
    }
    status_now(account_id)
}

/// Deletes an account's contacts and their sign-in from this device. A
/// look or a sync on its way writes nothing after.
pub(crate) fn forget_contacts(account_id: i64) -> Result<(), EngineError> {
    forget_held(&*store()?, account_id)
}

/// As [forget_contacts], with the store held.
fn forget_held(db: &Store, account_id: i64) -> Result<(), EngineError> {
    move_on(account_id);
    db.delete_address_books(AccountId(account_id))?;
    credentials::forget_key(&contacts_key(account_id));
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
    sync_or_look(account, login).await?;
    status_now(account_id)
}

/// As [sync_contacts], once signed in: looks for an address book when
/// there is none, and reads them otherwise. Nothing once turned off, or
/// while the provider's page was left unticked (as [look] and
/// [due_after]): no token asked for, no "Syncing" shown.
async fn sync_or_look(account: Account, login: Login) -> Result<(), EngineError> {
    let (choice, empty) = {
        let db = store()?;
        let choice = db.setting(&choice_key(account.id.0))?.unwrap_or_default();
        (choice, db.address_books(Some(account.id))?.is_empty())
    };
    if empty {
        look(account, login).await;
    } else if matches!(choice.as_str(), "off" | "declined") {
        // Nothing to read with.
    } else if let Some(busy) = start(account.id.0, Activity::Syncing { done: 0, total: 0 }) {
        sync_account(&account, &login, &busy).await;
    }
    Ok(())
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

/// What a mail check of an account leads to for its contacts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Due {
    Nothing,
    Look,
    Sync,
}

/// Reads contacts when they are [EVERY] old, looks for an address book
/// the first time (and again after [LOOK_AGAIN] when none was found);
/// nothing once turned off, for an account that signs in with a page
/// without contacts, or while Google waits for the person's OK (never
/// asked for on a mail check).
#[cfg(test)]
fn due(books: &[AddressBook], choice: &str, now: i64) -> Due {
    due_after(books, choice, now, LOOK_AGAIN)
}

/// As [due], looking again `look_again` seconds after nothing was found:
/// a provider's server is always there, so a look that failed there
/// failed for a while only, and is tried again after [EVERY].
fn due_after(books: &[AddressBook], choice: &str, now: i64, look_again: i64) -> Due {
    if matches!(choice, "off" | "oauth" | "consent" | "declined") {
        return Due::Nothing;
    }
    if books.is_empty() {
        let look_again = choice
            .strip_prefix("none ")
            .and_then(|at| at.parse::<i64>().ok())
            .is_some_and(|at| now - at > look_again);
        return if choice.is_empty() || look_again {
            Due::Look
        } else {
            Due::Nothing
        };
    }
    let last = books
        .iter()
        .map(|b| b.synced.unwrap_or(0).max(b.error_at.unwrap_or(0)))
        .min()
        .unwrap_or(0);
    if now - last >= EVERY {
        Due::Sync
    } else {
        Due::Nothing
    }
}

/// After a mail check of the account went through: reads its contacts
/// or looks for its address book, as [due] says.
pub(crate) fn after_mail_check(account: Account, login: Login) {
    let id = account.id.0;
    let Ok(db) = store() else { return };
    let Ok(books) = db.address_books(Some(account.id)) else {
        return;
    };
    let provider = login.is_oauth() && login_provider(&login).is_some();
    let choice = choice_for(
        db.setting(&choice_key(id))
            .ok()
            .flatten()
            .unwrap_or_default(),
        provider,
    );
    drop(db);
    if activity(id).is_some() {
        return;
    }
    let look_again = if provider { EVERY } else { LOOK_AGAIN };
    match due_after(&books, &choice, now_secs(), look_again) {
        Due::Nothing => {}
        Due::Look => {
            let Ok(engine) = engine() else { return };
            engine.runtime.spawn(look(account, login));
        }
        Due::Sync => spawn_sync(account, login),
    }
}

fn spawn_sync(account: Account, login: Login) {
    let Some(busy) = start(account.id.0, Activity::Syncing { done: 0, total: 0 }) else {
        return;
    };
    let Ok(engine) = engine() else {
        return;
    };
    engine.runtime.spawn(async move {
        sync_account(&account, &login, &busy).await;
        drop(busy);
    });
}

/// Whether two addresses name the same collection, with or without the
/// final slash.
fn same_collection(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

/// Reads every address book of the account; a failure is kept on the
/// book, whose cards stay. Writes nothing once `busy` no longer counts
/// (contacts turned off, the account removed, another address typed).
async fn sync_account(account: &Account, login: &Login, busy: &Busy) {
    let id = account.id.0;
    let ticket = busy.ticket;
    let Some((books, choice)) = ticket.store().and_then(|db| {
        let books = db.address_books(Some(account.id)).ok()?;
        let choice = db
            .setting(&choice_key(id))
            .ok()
            .flatten()
            .unwrap_or_default();
        Some((books, choice))
    }) else {
        return;
    };
    let Some(first) = books.first().cloned() else {
        return;
    };
    let other = (!first.username.is_empty()).then(|| first.username.clone());
    // Kept on the books being read, or on the first one kept when none
    // is: what went wrong is said, and the next mail check waits.
    let fail = |books: &[AddressBook], code: &str| {
        if let Some(db) = ticket.store() {
            let ids: Vec<i64> = if books.is_empty() {
                vec![first.id]
            } else {
                books.iter().map(|b| b.id).collect()
            };
            for b in ids {
                let _ = db.set_address_book_error(b, code, now_secs());
            }
        }
    };
    // An OAuth sign-in reads its provider's server, with its token.
    let provider = if other.is_none() && login.is_oauth() {
        login_provider(login)
    } else {
        None
    };
    let auth = match provider {
        Some(_) => match provider_sign_in(login).await {
            ProviderSignIn::Token(auth) => auth,
            ProviderSignIn::NoConsent => {
                fail(&books, "consent");
                return;
            }
            ProviderSignIn::Failed(e) => {
                fail(&books, token_code(&e));
                return;
            }
        },
        None => match auth(account, login, other.as_deref()) {
            Some(auth) => auth,
            None => {
                fail(&books, "sign-in");
                return;
            }
        },
    };
    let made = match provider {
        Some(p) => Reader::for_provider(&auth, login, p),
        None => CardDav::new(&auth, &login.pins).map(Reader::Dav),
    };
    let mut reader = match made {
        Ok(reader) => reader,
        Err(e) => {
            fail(&books, problem_code(&e));
            return;
        }
    };
    let home = first.home.clone();
    let mut books = books;
    // Books kept on a server not trusted say so themselves ([skipped]);
    // this is for those only a listing named, which have no row.
    let mut untrusted = false;
    match (&reader, provider) {
        // The provider's server and nothing else, whatever was kept: a
        // book anywhere else is never read with the token.
        (_, Some(_)) => {
            let (on, off) = readable(&reader, books);
            skipped(ticket, &off);
            books = on;
        }
        (Reader::Dav(dav), None) => {
            // The servers its discovery trusted, as it trusted them:
            // another shard of the same provider stays trusted, nothing
            // else does. Only a book found with the account's own sign-in
            // may fall back on the account's email domain and mail
            // server; one typed by hand, or with a sign-in of its own,
            // never widens to them.
            let (_, mail_host) = account_sign_in(account);
            let email = (other.is_none() && choice != "manual").then_some(account.email.as_str());
            dav.trust_saved(&home, &first.trust, email, mail_host.as_deref());
            // The home is the caller's, listed or not (`address_books`).
            dav.trust_home(&home);
        }
        (Reader::Graph(_), None) => {}
    }
    // A provider's server refused the token: a new one, once.
    let mut renewed = false;
    // Address books added on the server since come in; those gone go.
    // A listing that fails changes nothing: the books kept are read. An
    // address book's own address, typed as the home, has nothing more to
    // list (and listing it would name every card on every sync). Graph
    // lists its contacts folders.
    let home_is_book = books.iter().any(|b| same_collection(&b.url, &home));
    let home_listed = provider.is_none() || reader.trusts(&home);
    let listing = match &reader {
        Reader::Dav(_) => !home.is_empty() && !home_is_book && home_listed,
        Reader::Graph(_) => true,
    };
    if listing {
        let listed = loop {
            let listed = match &reader {
                Reader::Dav(dav) => dav.address_books(&home).await,
                Reader::Graph(graph) => graph.books().await,
            };
            if let (Err(CardDavError::WrongPassword), Some(p), false) = (&listed, provider, renewed)
            {
                if !ticket.current() {
                    return;
                }
                renewed = true;
                match renewed_reader(login, p).await {
                    Ok(r) => {
                        reader = r;
                        continue;
                    }
                    Err(code) => {
                        fail(&books, code);
                        return;
                    }
                }
            }
            break listed;
        };
        let kind = reader.kind();
        let home = match &reader {
            Reader::Dav(_) => home.clone(),
            Reader::Graph(_) => piuma_core::graph::home(),
        };
        match listed {
            Ok(remote) => {
                if !remote.books.is_empty() {
                    if let Some(db) = ticket.store() {
                        let kept = keep_books(
                            &db,
                            account.id,
                            BooksFound {
                                kind,
                                home: &home,
                                books: &remote.books,
                                untrusted: &remote.untrusted,
                                trust: &first.trust,
                                username: other.as_deref().unwrap_or(""),
                                replace_all: false,
                            },
                        );
                        if kept.is_ok() {
                            if let Ok(b) = db.address_books(Some(account.id)) {
                                books = b;
                            }
                        }
                    }
                }
                // New books on servers not trusted: said, never read.
                untrusted |= remote
                    .untrusted
                    .iter()
                    .any(|u| !books.iter().any(|b| &b.url == u));
            }
            // The home answered from a server not trusted with the
            // sign-in: said, and the books kept are still read.
            Err(CardDavError::Untrusted(_)) => untrusted = true,
            Err(_) => {}
        }
    }
    let (books, off) = readable(&reader, books);
    skipped(ticket, &off);
    let mut failed = false;
    let (mut done, mut total) = (0u32, 0u32);
    'books: for book in &books {
        if !ticket.current() {
            return;
        }
        // Counted again from here when the sync starts over.
        let (done_before, total_before) = (done, total);
        let result = loop {
            // Read again after a renewal: cards the refused attempt kept
            // are not fetched twice.
            let Ok(known) = store().and_then(|s| Ok(s.contact_etags(book.id)?)) else {
                continue 'books;
            };
            (done, total) = (done_before, total_before);
            let result = reader
                .sync(&book.url, &book.state, &known, |w| {
                    match w {
                        ContactWrite::Planned(n) => {
                            // Stops before the cards are fetched.
                            if !ticket.current() {
                                return Err("contacts changed meanwhile".to_owned());
                            }
                            total = total.saturating_add(n as u32);
                            busy.set(Activity::Syncing { done, total });
                            return Ok(());
                        }
                        // Photos come as thumbnails already (`carddav`).
                        ContactWrite::Cards(cards) => {
                            write(ticket, book.id, &w)?;
                            done = done.saturating_add(cards.len() as u32);
                            busy.set(Activity::Syncing { done, total });
                            return Ok(());
                        }
                        _ => {}
                    }
                    write(ticket, book.id, &w)
                })
                .await;
            if let (Err(CardDavError::WrongPassword), Some(p), false) = (&result, provider, renewed)
            {
                if !ticket.current() {
                    return;
                }
                renewed = true;
                match renewed_reader(login, p).await {
                    Ok(r) => {
                        reader = r;
                        continue;
                    }
                    Err(code) => {
                        fail(&books, code);
                        return;
                    }
                }
            }
            break result;
        };
        if let Err(e) = result {
            if !ticket.current() {
                return;
            }
            failed = true;
            if let Some(db) = ticket.store() {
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
        let first = books.first().map(|b| b.id).or(Some(first.id));
        if let (Some(b), Some(db)) = (first, ticket.store()) {
            let _ = db.set_address_book_error(b, "untrusted", now_secs());
        }
    }
}

/// The address books a sync may read, and those left out: only those of
/// the reader's kind, on a server trusted with the sign-in, are read. One
/// kept from before (`keep_books` keeps those a listing now puts on
/// another server) is said, never sent the sign-in; `CardDav::sync` and
/// `Graph::sync` refuse them too with a provider's token.
fn readable(reader: &Reader, books: Vec<AddressBook>) -> (Vec<AddressBook>, Vec<AddressBook>) {
    books
        .into_iter()
        .partition(|b| b.kind == reader.kind() && reader.trusts(&b.url))
}

/// Says on each address book left out that its server isn't trusted,
/// with the time: the next mail check waits [EVERY] before trying again,
/// as after any other failure, instead of trying each time.
fn skipped(ticket: Ticket, off: &[AddressBook]) {
    if off.is_empty() {
        return;
    }
    if let Some(db) = ticket.store() {
        for b in off {
            let _ = db.set_address_book_error(b.id, "untrusted", now_secs());
        }
    }
}

/// Keeps what a sync read, while `ticket` still counts.
fn write(ticket: Ticket, book: i64, w: &ContactWrite) -> Result<(), String> {
    ticket
        .store()
        .ok_or_else(|| "contacts changed meanwhile".to_owned())?
        .write_contacts(book, w, now_secs())
        .map_err(|e| e.to_string())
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

    // The tests below share the engine opened in memory: each has its own
    // account.

    fn open() {
        std::env::set_var("PIUMA_TEST_MEMORY_KEYCHAIN", "1");
        super::super::engine::open_engine(":memory:".into()).unwrap();
    }

    fn added(email: &str) -> Account {
        let a = Account {
            email: email.into(),
            ..account()
        };
        let id = store().unwrap().add_account(&a).unwrap();
        Account { id, ..a }
    }

    fn found(urls: &[&str], trust: &str) -> Found {
        Found {
            home: "https://dav.example.com/alex/".into(),
            books: urls
                .iter()
                .map(|u| RemoteBook {
                    url: (*u).into(),
                    name: "Contacts".into(),
                })
                .collect(),
            untrusted: Vec::new(),
            trust: trust.into(),
        }
    }

    fn block_on<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }

    fn books_of(a: &Account) -> Vec<AddressBook> {
        store().unwrap().address_books(Some(a.id)).unwrap()
    }

    #[test]
    fn a_typed_address_is_https_with_no_sign_in_inside() {
        assert_eq!(
            typed_address(" dav.example.com/alex/ ").unwrap(),
            "https://dav.example.com/alex/"
        );
        // As the server would list it: compares with what it lists.
        assert_eq!(
            typed_address("https://DAV.Example.com:443/alex/").unwrap(),
            "https://dav.example.com/alex/"
        );
        assert_eq!(
            typed_address("https://@dav.example.com").unwrap(),
            "https://dav.example.com/"
        );
        for typed in [
            "https://alex:secret@dav.example.com/",
            "https://alex@dav.example.com/",
            "alex:secret@dav.example.com",
        ] {
            assert_eq!(typed_address(typed).unwrap_err().kind, ErrorKind::Other);
        }
        assert_eq!(
            typed_address("http://dav.example.com/").unwrap_err().kind,
            ErrorKind::InsecureConnection
        );
    }

    #[test]
    fn another_sign_in_never_uses_the_account_password() {
        let a = account();
        let login = Login::password("account-secret");
        let own = |username: &str, password: &str| ContactsSignIn {
            username: username.into(),
            password: password.into(),
        };
        // No user name: refused, not the account's password instead.
        for blank in ["", "   "] {
            assert_eq!(
                typed_sign_in(&a, &login, Some(&own(blank, "")))
                    .unwrap_err()
                    .kind,
                ErrorKind::WrongPassword
            );
        }
        match typed_sign_in(&a, &login, Some(&own(" alex2 ", ""))).unwrap() {
            Auth::Basic { username, password } => {
                assert_eq!((username.as_str(), password.as_str()), ("alex2", ""))
            }
            other => panic!("{other:?}"),
        }
        match typed_sign_in(&a, &login, None).unwrap() {
            Auth::Basic { password, .. } => assert_eq!(password, "account-secret"),
            other => panic!("{other:?}"),
        }

        // The same through the bridge: refused before anything is sent,
        // and nothing changes.
        open();
        let a = added("connect.refused@example.com");
        credentials::save(a.id, "account-secret").unwrap();
        let connect = |url: &str, other: Option<ContactsSignIn>| {
            block_on(connect_contacts(a.id.0, url.into(), other)).unwrap_err()
        };
        assert_eq!(
            connect("https://dav.example.com/", Some(own("", ""))).kind,
            ErrorKind::WrongPassword
        );
        assert_eq!(
            connect("https://alex:secret@dav.example.com/", None).kind,
            ErrorKind::Other
        );
        assert_eq!(
            connect("http://dav.example.com/", Some(own("alex2", "x"))).kind,
            ErrorKind::InsecureConnection
        );
        assert!(books_of(&a).is_empty());
        assert!(credentials::load_key(&contacts_key(a.id.0)).is_err());
    }

    fn other(username: &str, password: &str) -> ContactsSignIn {
        ContactsSignIn {
            username: username.into(),
            password: password.into(),
        }
    }

    fn key_of(a: &Account) -> Option<String> {
        credentials::load_key(&contacts_key(a.id.0)).ok()
    }

    #[test]
    fn a_connection_keeps_its_password_only_with_its_books() {
        open();
        let a = added("connect.keychain@example.com");
        let id = a.id.0;
        let typed = found(&["https://contacts.example.org/alex/"], "");

        // Its own sign-in: the password and the books, together.
        keep_connected(move_on(id), &typed, Some(&other(" alex2 ", "one"))).unwrap();
        assert_eq!(key_of(&a).as_deref(), Some("one"));
        assert_eq!(books_of(&a)[0].username, "alex2");

        // Turned off while a second connection was on its way: it keeps
        // nothing, and leaves no password behind.
        let ticket = move_on(id);
        block_on(set_contacts_on(id, false)).unwrap();
        assert_eq!(key_of(&a), None);
        assert!(keep_connected(ticket, &typed, Some(&other("alex3", "two"))).is_err());
        assert_eq!(key_of(&a), None);
        assert!(books_of(&a).is_empty());

        // Overtaken by another connection: the one kept, and its
        // password, stay.
        store().unwrap().set_setting(&choice_key(id), "").unwrap();
        let late = move_on(id);
        keep_connected(move_on(id), &typed, Some(&other("alex2", "one"))).unwrap();
        assert!(keep_connected(late, &typed, None).is_err());
        assert!(keep_connected(late, &typed, Some(&other("alex4", "three"))).is_err());
        assert_eq!(key_of(&a).as_deref(), Some("one"));
        assert_eq!(books_of(&a)[0].username, "alex2");

        // The account's sign-in instead: the old password goes once the
        // books no longer need it.
        keep_connected(move_on(id), &typed, None).unwrap();
        assert_eq!(key_of(&a), None);
        assert_eq!(books_of(&a)[0].username, "");
    }

    #[test]
    fn turned_off_everything_goes_at_once() {
        open();
        let a = added("off.at.once@example.com");
        let id = a.id.0;
        let typed = found(&["https://contacts.example.org/alex/"], "");
        keep_connected(move_on(id), &typed, Some(&other("alex2", "one"))).unwrap();
        let before = move_on(id);
        block_on(set_contacts_on(id, false)).unwrap();
        // What was on its way before counts no more, and nothing is left.
        assert!(!before.current());
        assert!(books_of(&a).is_empty());
        assert_eq!(key_of(&a), None);
        assert_eq!(contacts_status(id).unwrap().state, ContactsState::Off);
    }

    #[test]
    fn turned_back_on_without_a_sign_in_it_stays_off() {
        open();
        // No password kept for the account: it can't look.
        let a = added("on.unreadable@example.com");
        let id = a.id.0;
        block_on(set_contacts_on(id, false)).unwrap();
        assert!(block_on(set_contacts_on(id, true)).is_err());
        assert_eq!(contacts_status(id).unwrap().state, ContactsState::Off);
    }

    #[test]
    fn a_book_that_comes_in_later_is_trusted_as_its_discovery_was() {
        let store = Store::open_in_memory().unwrap();
        let a = store.add_account(&account()).unwrap();
        let first = found(&["https://dav.example.com/alex/a/"], "kept-trust");
        keep_books(
            &store,
            a,
            BooksFound {
                kind: "carddav",
                home: &first.home,
                books: &first.books,
                untrusted: &[],
                trust: &first.trust,
                username: "",
                replace_all: false,
            },
        )
        .unwrap();
        // The next listing: the first book gone, another one in.
        let kept = store.address_books(Some(a)).unwrap()[0].trust.clone();
        let next = found(&["https://dav.example.com/alex/b/"], "");
        keep_books(
            &store,
            a,
            BooksFound {
                kind: "carddav",
                home: &next.home,
                books: &next.books,
                untrusted: &[],
                trust: &kept,
                username: "",
                replace_all: false,
            },
        )
        .unwrap();
        let books = store.address_books(Some(a)).unwrap();
        assert_eq!(
            books
                .iter()
                .map(|b| (b.url.as_str(), b.trust.as_str()))
                .collect::<Vec<_>>(),
            [("https://dav.example.com/alex/b/", "kept-trust")]
        );
    }

    #[test]
    fn contacts_turned_off_meanwhile_never_come_back() {
        open();
        let a = added("turned.off@example.com");
        let id = a.id.0;
        let look = start(id, Activity::Looking).unwrap();
        block_on(set_contacts_on(id, false)).unwrap();
        // The look that was on its way finds a book: it isn't kept.
        assert!(!keep_looked(
            look.ticket,
            &found(&["https://dav.example.com/alex/c/"], ""),
            "carddav"
        ));
        assert!(books_of(&a).is_empty());
        assert_eq!(
            contacts_status(id).unwrap().state,
            ContactsState::Off,
            "still off"
        );

        // A sync on its way when they were turned off writes nothing.
        store().unwrap().set_setting(&choice_key(id), "").unwrap();
        let ticket = start(id, Activity::Looking).unwrap();
        assert!(keep_looked(
            ticket.ticket,
            &found(&["https://dav.example.com/alex/c/"], ""),
            "carddav"
        ));
        drop(ticket);
        let sync = start(id, Activity::Syncing { done: 0, total: 0 }).unwrap();
        let book = books_of(&a)[0].id;
        block_on(set_contacts_on(id, false)).unwrap();
        let done = BookState {
            sync_token: Some("t1".into()),
            ctag: None,
        };
        assert!(write(sync.ticket, book, &ContactWrite::Done(&done)).is_err());
        assert!(books_of(&a).is_empty());
        // The account is free again at once; the old sync ending doesn't
        // end the new one.
        let again = start(id, Activity::Looking).unwrap();
        drop(sync);
        assert_eq!(activity(id), Some(Activity::Looking));
        drop(again);
        assert_eq!(activity(id), None);
    }

    #[test]
    fn a_removed_account_gets_no_contacts_back() {
        open();
        let a = added("removed@example.com");
        let id = a.id.0;
        let look = start(id, Activity::Looking).unwrap();
        forget_account(id);
        assert!(!keep_looked(
            look.ticket,
            &found(&["https://dav.example.com/alex/c/"], ""),
            "carddav"
        ));
        assert!(books_of(&a).is_empty());
        drop(look);

        // One whose removal started is gone for contacts too.
        let b = added("removing@example.com");
        let look = start(b.id.0, Activity::Looking).unwrap();
        store().unwrap().start_removing_account(b.id).unwrap();
        assert!(look.ticket.store().is_none());
    }

    #[test]
    fn a_look_leaves_an_address_typed_meanwhile_alone() {
        open();
        let a = added("typed.meanwhile@example.com");
        let id = a.id.0;
        let look = start(id, Activity::Looking).unwrap();
        {
            let db = store().unwrap();
            let typed = found(&["https://contacts.example.org/alex/"], "");
            keep_found(&db, a.id, &typed, "alex2", "carddav").unwrap();
            db.set_setting(&choice_key(id), "manual").unwrap();
        }
        assert!(!keep_looked(
            look.ticket,
            &found(&["https://dav.example.com/alex/c/"], ""),
            "carddav"
        ));
        let books = books_of(&a);
        assert_eq!(
            (
                books.len(),
                books[0].url.as_str(),
                books[0].username.as_str()
            ),
            (1, "https://contacts.example.org/alex/", "alex2")
        );
        assert_eq!(
            store()
                .unwrap()
                .setting(&choice_key(id))
                .unwrap()
                .as_deref(),
            Some("manual")
        );
    }

    #[test]
    fn a_look_or_sync_that_panics_leaves_the_account_free() {
        let id = 9_001;
        let busy = start(id, Activity::Syncing { done: 0, total: 0 }).unwrap();
        assert!(start(id, Activity::Looking).is_none());
        let task = std::thread::spawn(move || {
            let _busy = busy;
            panic!("cut short");
        });
        assert!(task.join().is_err());
        assert_eq!(activity(id), None);
    }

    #[test]
    fn a_mail_check_reads_contacts_every_half_hour_and_never_when_off() {
        let now = 1_000_000;
        let synced = |at| book(3, Some(at), None, "");
        assert_eq!(due(&[synced(now - 60)], "", now), Due::Nothing);
        assert_eq!(due(&[synced(now - EVERY)], "", now), Due::Sync);
        assert_eq!(due(&[synced(now - 60)], "manual", now), Due::Nothing);
        // A failed read waits as long as a good one.
        let failed = AddressBook {
            error_at: Some(now - 60),
            ..book(3, Some(now - 2 * EVERY), Some("unreachable"), "")
        };
        assert_eq!(due(&[failed], "", now), Due::Nothing);
        // The book read longest ago decides.
        assert_eq!(
            due(&[synced(now - 60), synced(now - EVERY - 1)], "", now),
            Due::Sync
        );
        assert_eq!(due(&[], "", now), Due::Look);
        assert_eq!(due(&[], "manual", now), Due::Nothing);
        assert_eq!(due(&[], &format!("none {}", now - 60), now), Due::Nothing);
        assert_eq!(
            due(&[], &format!("none {}", now - LOOK_AGAIN - 1), now),
            Due::Look
        );
        for skipped in ["off", "oauth"] {
            assert_eq!(due(&[], skipped, now), Due::Nothing);
            assert_eq!(due(&[synced(0)], skipped, now), Due::Nothing);
        }
    }

    #[test]
    fn a_contact_photo_shows_only_with_sender_pictures_on() {
        use piuma_core::contacts::{Card, CardEmail, RemoteCard};
        open();
        let a = added("photos@example.com");
        let email = "photo.only@example.net";
        {
            let db = store().unwrap();
            let book = db
                .add_address_book(
                    Some(a.id),
                    "carddav",
                    "https://dav.example.com/alex/",
                    "https://dav.example.com/alex/p/",
                    "Contacts",
                    "",
                )
                .unwrap();
            let card = RemoteCard {
                href: "1.vcf".into(),
                etag: "\"1\"".into(),
                card: Card {
                    name: "Photo Only".into(),
                    emails: vec![CardEmail {
                        email: email.into(),
                        ..CardEmail::default()
                    }],
                    photo: Some(vec![1, 2, 3]),
                    ..Card::default()
                },
            };
            db.write_contacts(book, &ContactWrite::Cards(&[card]), 10)
                .unwrap();
        }
        let picture = || {
            block_on(super::super::engine::sender_picture(
                email.into(),
                None,
                None,
                None,
                false,
            ))
            .unwrap()
        };
        let key = super::super::engine::SENDER_PICTURES;
        store().unwrap().set_setting(key, "false").unwrap();
        assert_eq!(picture(), None);
        store().unwrap().set_setting(key, "true").unwrap();
        assert_eq!(picture(), Some(vec![1, 2, 3]));
    }

    const CARDDAV_SCOPE: &str = "https://www.googleapis.com/auth/carddav";

    /// A Google sign-in that never reaches Google: its token is good for
    /// an hour, and the person granted mail, and contacts when `contacts`.
    fn google_login(contacts: bool) -> Login {
        google_login_with("never-used", "ya29.test", contacts)
    }

    /// As [google_login], with the token in hand and the refresh token the
    /// test server answers for ([GoogleServer]).
    fn google_login_with(refresh: &str, token: &str, contacts: bool) -> Login {
        use piuma_core::oauth::{Client, Grant, Session, Stored, Zeroizing};
        let base = &google_server().base;
        let mut provider = piuma_core::oauth::provider("google").unwrap().clone();
        provider.token_url = format!("{base}/token");
        let stored = Stored {
            provider: "google".into(),
            client: Client {
                client_id: "test".into(),
                client_secret: None,
                tenant: None,
            },
            refresh_token: refresh.into(),
        };
        let session = Session::with_provider(provider, stored, |_| Ok(()));
        let mut scopes = vec!["https://mail.google.com/".to_owned()];
        if contacts {
            scopes.push(CARDDAV_SCOPE.into());
        }
        block_on(session.seed_grant(&Grant {
            access_token: Zeroizing::new(token.into()),
            refresh_token: None,
            expires_in: 3600,
            scopes: Some(scopes),
        }));
        Login::oauth(std::sync::Arc::new(session))
    }

    /// What a test server was sent: "METHOD path authorization".
    type Seen = std::sync::Arc<Mutex<Vec<String>>>;

    /// A server on this computer, one thread per connection, answering
    /// each request with `answer(method, path, authorization, body)`.
    fn serve(
        answer: impl Fn(&str, &str, &str, &str) -> (u16, String) + Send + Sync + 'static,
    ) -> (String, Seen) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen: Seen = Default::default();
        let kept = seen.clone();
        let answer = std::sync::Arc::new(answer);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let (answer, kept) = (answer.clone(), kept.clone());
                std::thread::spawn(move || {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let (head, body) = loop {
                        let n = stream.read(&mut chunk).unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        let text = String::from_utf8_lossy(&buf).to_string();
                        let Some(end) = text.find("\r\n\r\n") else {
                            continue;
                        };
                        let length = text[..end]
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                            })
                            .unwrap_or(0);
                        if buf.len() >= end + 4 + length {
                            break (text[..end].to_owned(), text[end + 4..].to_owned());
                        }
                    };
                    let mut first = head.lines().next().unwrap_or("").split(' ');
                    let (method, path) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
                    let auth = head
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("authorization")
                                .then(|| v.trim().to_owned())
                        })
                        .unwrap_or_default();
                    kept.lock().unwrap().push(format!("{method} {path} {auth}"));
                    let (status, body) = answer(method, path, &auth, &body);
                    let kind = if body.starts_with('{') {
                        "application/json"
                    } else {
                        "application/xml"
                    };
                    let _ = stream.write_all(
                        format!(
                            "HTTP/1.1 {status} X\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    );
                });
            }
        });
        (base, seen)
    }

    /// Stands for Google in these tests, for the whole run: its CardDAV
    /// server (one address book, one card, for "tok-good" only; any
    /// other token is refused) and its token endpoint, which answers by
    /// refresh token: "rt-renew" a new token with the contacts scope,
    /// "rt-revoked" one without it, "rt-rejected" a refusal,
    /// "rt-offline" a server error.
    struct GoogleServer {
        base: String,
        seen: Seen,
    }

    const LISTS: &str = "/u/lists/";
    const DEFAULT_BOOK: &str = "/u/lists/default/";

    /// The other address book the listing names, on a server not
    /// trusted with the token ([untrusted_server]).
    static ELSEWHERE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

    fn google_server() -> &'static GoogleServer {
        static SERVER: std::sync::OnceLock<GoogleServer> = std::sync::OnceLock::new();
        SERVER.get_or_init(|| {
            piuma_core::jmap::allow_loopback_http_for_tests();
            let ms = |inner: &str| {
                format!(
                    r#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav">{inner}</d:multistatus>"#
                )
            };
            let book_at = |href: &str| {
                format!("<d:response><d:href>{href}</d:href><d:propstat><d:prop><d:resourcetype><d:collection/><c:addressbook/></d:resourcetype><d:displayname>Contacts</d:displayname></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>")
            };
            let card = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:1\r\nFN:Ada Lovelace\r\nEMAIL:ada@example.org\r\nEND:VCARD\r\n";
            let (base, seen) = serve(move |method, path, auth, body| {
                if method == "POST" && path == "/token" {
                    let scopes = |contacts: bool| {
                        let mut s = "https://mail.google.com/".to_owned();
                        if contacts {
                            s = format!("{s} {CARDDAV_SCOPE}");
                        }
                        s
                    };
                    let grant = |scope: String| {
                        (
                            200,
                            format!(r#"{{"access_token":"tok-good","expires_in":3600,"scope":"{scope}"}}"#),
                        )
                    };
                    return if body.contains("refresh_token=rt-renew") {
                        grant(scopes(true))
                    } else if body.contains("refresh_token=rt-revoked") {
                        grant(scopes(false))
                    } else if body.contains("refresh_token=rt-offline") {
                        (503, "{}".into())
                    } else {
                        (400, r#"{"error":"invalid_grant"}"#.into())
                    };
                }
                // "tok-mixed" is "tok-good" whose listing also names the
                // book elsewhere.
                let mixed = auth == "Bearer tok-mixed";
                if auth != "Bearer tok-good" && !mixed {
                    return (401, String::new());
                }
                match (method, path) {
                    ("PROPFIND", "/.well-known/carddav") => (
                        207,
                        ms(&format!("<d:response><d:href>/.well-known/carddav</d:href><d:propstat><d:prop><c:addressbook-home-set><d:href>{LISTS}</d:href></c:addressbook-home-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>")),
                    ),
                    ("PROPFIND", LISTS) => {
                        let mut inner = book_at(DEFAULT_BOOK);
                        if let Some(other) = ELSEWHERE.get().filter(|_| mixed) {
                            inner.push_str(&book_at(other));
                        }
                        (207, ms(&inner))
                    }
                    ("REPORT", DEFAULT_BOOK) if body.contains("addressbook-multiget") => (
                        207,
                        ms(&format!(
                            "<d:response><d:href>{DEFAULT_BOOK}1.vcf</d:href><d:propstat><d:prop><d:getetag>\"e1\"</d:getetag><c:address-data>{card}</c:address-data></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
                        )),
                    ),
                    ("REPORT", DEFAULT_BOOK) => (
                        207,
                        ms(&format!(
                            "<d:response><d:href>{DEFAULT_BOOK}1.vcf</d:href><d:propstat><d:prop><d:getetag>\"e1\"</d:getetag></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response><d:sync-token>t1</d:sync-token>"
                        )),
                    ),
                    _ => (404, String::new()),
                }
            });
            piuma_core::carddav::serve_provider_for_tests("google", &base);
            GoogleServer { base, seen }
        })
    }

    /// A server not trusted with Google's token: whatever it is sent is
    /// kept, to show nothing ever was.
    fn untrusted_server() -> &'static (String, Seen) {
        static SERVER: std::sync::OnceLock<(String, Seen)> = std::sync::OnceLock::new();
        SERVER.get_or_init(|| {
            let (base, seen) = serve(|_, _, _, _| (207, String::new()));
            let _ = ELSEWHERE.set(format!("{base}/evil/lists/default/"));
            (base, seen)
        })
    }

    /// Keeps Google's address book for `a`, as a look finds it, with
    /// `more` books besides.
    fn keep_google_book(a: &Account, more: &[&str]) {
        let base = &google_server().base;
        let mut urls = vec![format!("{base}{DEFAULT_BOOK}")];
        urls.extend(more.iter().map(|u| (*u).to_owned()));
        let found = Found {
            home: format!("{base}{LISTS}"),
            books: urls
                .into_iter()
                .map(|url| RemoteBook {
                    url,
                    name: "Contacts".into(),
                })
                .collect(),
            untrusted: Vec::new(),
            trust: base.clone(),
        };
        keep_found(&store().unwrap(), a.id, &found, "", "carddav").unwrap();
    }

    fn sync_now(a: &Account, login: &Login) {
        let busy = start(a.id.0, Activity::Syncing { done: 0, total: 0 }).unwrap();
        block_on(sync_account(a, login, &busy));
        drop(busy);
    }

    fn google_account(email: &str) -> Account {
        let a = added(email);
        store()
            .unwrap()
            .set_setting(&crate::login::oauth_key(a.id.0), "google")
            .unwrap();
        a
    }

    fn choice_of(a: &Account) -> String {
        store()
            .unwrap()
            .setting(&choice_key(a.id.0))
            .unwrap()
            .unwrap_or_default()
    }

    #[test]
    fn google_says_what_it_needs_and_where_contacts_come_from() {
        let a = account();
        let google = |books: &[AddressBook], choice: &str| {
            status_with(&a, books, choice, None, Some("Google"))
        };
        let s = google(&[], "consent");
        assert_eq!(s.state, ContactsState::NeedsConsent);
        assert_eq!(s.provider, "Google");
        assert_eq!(s.via, ContactsVia::Provider);
        assert_eq!(
            google(&[], "declined").state,
            ContactsState::ConsentDeclined
        );
        let on = google(&[book(286, Some(40), None, "")], "");
        assert_eq!(
            (on.state, on.via),
            (ContactsState::On, ContactsVia::Provider)
        );
        // The scope taken back: the cards stay, and the card asks again.
        let gone = google(&[book(286, Some(40), Some("consent"), "")], "");
        assert_eq!(gone.state, ContactsState::NeedsConsent);
        assert_eq!((gone.count, gone.problem), (286, None));
        // Left unticked with books kept: said so, never On, the cards
        // still counted.
        let kept = google(&[book(286, Some(40), None, "")], "declined");
        assert_eq!(kept.state, ContactsState::ConsentDeclined);
        assert_eq!((kept.count, kept.problem), (286, None));
        // Password accounts never say so.
        assert_eq!(status_of(&a, &[], "", None).provider, "");
        // "oauth", kept before Google had contacts, counts as nothing.
        assert_eq!(choice_for("oauth".into(), true), "");
        assert_eq!(choice_for("oauth".into(), false), "oauth");
        assert_eq!(choice_for("consent".into(), true), "consent");
        assert!(contacts_provider("google").is_some());
        assert!(contacts_provider("microsoft").is_some());
        assert!(contacts_provider("nobody").is_none());
    }

    #[test]
    fn google_s_ok_is_never_asked_for_on_a_mail_check() {
        let now = 1_000_000;
        for waiting in ["consent", "declined"] {
            assert_eq!(due(&[], waiting, now), Due::Nothing);
            assert_eq!(due_after(&[], waiting, now, EVERY), Due::Nothing);
        }
        // A provider's server failed for a while only: looked at again
        // after half an hour, not a week.
        let failed = format!("none {}", now - EVERY - 1);
        assert_eq!(due_after(&[], &failed, now, EVERY), Due::Look);
        assert_eq!(due(&[], &failed, now), Due::Nothing);
    }

    #[test]
    fn a_google_account_without_the_contacts_scope_asks_for_it_and_sends_nothing() {
        open();
        let a = google_account("no.scope@example.com");
        let id = a.id.0;
        // Kept by a version without Google contacts: looked at again.
        store()
            .unwrap()
            .set_setting(&choice_key(id), "oauth")
            .unwrap();
        assert_eq!(contacts_status(id).unwrap().state, ContactsState::Unknown);
        block_on(look(a.clone(), google_login(false)));
        assert_eq!(choice_of(&a), "consent");
        let s = contacts_status(id).unwrap();
        assert_eq!(s.state, ContactsState::NeedsConsent);
        assert_eq!(s.provider, "Google");
        // Looked for on Google's server (here the test server standing
        // for it), not the email's domain.
        let (_, origin) = piuma_core::carddav::provider_carddav("google").unwrap();
        assert_eq!(s.server, host_of(origin));
        assert_ne!(s.server, "example.com");
        assert!(books_of(&a).is_empty());
        // Left unticked on Google's page: said so, and a look keeps it.
        after_consent(id, "google", Some(false), true);
        assert_eq!(
            contacts_status(id).unwrap().state,
            ContactsState::ConsentDeclined
        );
        block_on(look(a.clone(), google_login(false)));
        assert_eq!(choice_of(&a), "declined");
        // Granted: looked for again. A look or sync on its way with the
        // old sign-in stops counting, and the account is free at once.
        let busy = start(id, Activity::Looking).unwrap();
        after_consent(id, "google", Some(true), true);
        assert_eq!(choice_of(&a), "");
        assert!(!busy.ticket.current());
        assert!(busy.ticket.store().is_none());
        assert_eq!(activity(id), None);
        drop(busy);
        // Turned off stays off, whatever the person grants.
        store()
            .unwrap()
            .set_setting(&choice_key(id), "off")
            .unwrap();
        after_consent(id, "google", Some(true), true);
        assert_eq!(choice_of(&a), "off");
        // A provider without contacts changes nothing.
        store().unwrap().set_setting(&choice_key(id), "").unwrap();
        after_consent(id, "nobody", Some(false), true);
        assert_eq!(choice_of(&a), "");
        // An account removed meanwhile gets no choice back.
        let gone = google_account("gone@example.com");
        store().unwrap().remove_account(gone.id).unwrap();
        after_consent(gone.id.0, "google", Some(false), true);
        assert_eq!(choice_of(&gone), "");
    }

    #[test]
    fn a_google_token_never_goes_to_an_address_typed_by_hand() {
        open();
        let a = google_account("typed@example.com");
        let err = typed_sign_in(&a, &google_login(true), None).unwrap_err();
        assert_eq!(err.kind, ErrorKind::WrongPassword);
        // Another sign-in of the person's own is theirs to send.
        let other = ContactsSignIn {
            username: "alex".into(),
            password: "p".into(),
        };
        assert!(matches!(
            typed_sign_in(&a, &google_login(true), Some(&other)),
            Ok(Auth::Basic { .. })
        ));
    }

    #[test]
    fn a_book_kept_on_another_server_is_never_read_with_google_s_token() {
        open();
        let a = google_account("google.mixed@example.com");
        // Google's server, as the tests have it ([GoogleServer]).
        let origin = google_server().base.as_str();
        let google = &format!("{origin}{DEFAULT_BOOK}");
        let evil = "https://evil.example/carddav/lists/default/";
        let home = &format!("{origin}{LISTS}");
        let db = store().unwrap();
        let mut first = found(&[google, evil], origin);
        first.home = home.into();
        keep_found(&db, a.id, &first, "", "carddav").unwrap();
        // A later listing names the other one on a server not trusted:
        // its row is kept (its cards stay), as `sync_account` does...
        let remote = [RemoteBook {
            url: google.into(),
            name: "Contacts".into(),
        }];
        let trust = db.address_books(Some(a.id)).unwrap()[0].trust.clone();
        keep_books(
            &db,
            a.id,
            BooksFound {
                kind: "carddav",
                home,
                books: &remote,
                untrusted: &[evil.into()],
                trust: &trust,
                username: "",
                replace_all: false,
            },
        )
        .unwrap();
        let reloaded = db.address_books(Some(a.id)).unwrap();
        drop(db);
        assert_eq!(reloaded.len(), 2);
        // ...but only Google's is read with the token, and the other is
        // said.
        let dav = CardDav::new(&Auth::Bearer("ya29.test".into()), &[]).unwrap();
        dav.trust_provider("google");
        let (read, left_out) = readable(&Reader::Dav(dav), reloaded);
        assert_eq!(
            left_out.iter().map(|b| b.url.as_str()).collect::<Vec<_>>(),
            [evil]
        );
        assert_eq!(
            read.iter().map(|b| b.url.as_str()).collect::<Vec<_>>(),
            [google]
        );
        // Kept with the password's own trust, the same holds: a book is
        // read only on a server trusted with the sign-in.
        let dav = CardDav::new(
            &Auth::Basic {
                username: "alex".into(),
                password: "p".into(),
            },
            &[],
        )
        .unwrap();
        dav.trust_saved(home, origin, None, None);
        dav.trust_home(home);
        let (read, left_out) = readable(&Reader::Dav(dav), books_of(&a));
        assert_eq!(left_out.len(), 1);
        assert_eq!(read.len(), 1);
    }

    #[test]
    fn a_google_sync_reads_only_google_s_server_and_stops_without_the_scope() {
        open();
        let a = google_account("google.sync@example.com");
        let id = a.id.0;
        // A book kept on another server (a copy changed by hand, say):
        // never read with the token, and no request is made at all.
        let elsewhere = found(&["https://dav.example.com/alex/contacts/"], "");
        keep_found(&store().unwrap(), a.id, &elsewhere, "", "carddav").unwrap();
        let busy = start(id, Activity::Syncing { done: 0, total: 0 }).unwrap();
        block_on(sync_account(&a, &google_login(true), &busy));
        drop(busy);
        let books = books_of(&a);
        assert_eq!(books[0].error.as_deref(), Some("untrusted"));
        assert_eq!(books[0].synced, None);
        // The scope taken back: the book says so, and keeps its cards.
        let busy = start(id, Activity::Syncing { done: 0, total: 0 }).unwrap();
        block_on(sync_account(&a, &google_login(false), &busy));
        drop(busy);
        assert_eq!(books_of(&a)[0].error.as_deref(), Some("consent"));
        assert_eq!(
            contacts_status(id).unwrap().state,
            ContactsState::NeedsConsent
        );
    }
    #[test]
    fn left_unticked_wins_over_a_consent_a_sync_kept() {
        let a = account();
        let kept = status_with(
            &a,
            &[book(286, Some(40), Some("consent"), "")],
            "declined",
            None,
            Some("Google"),
        );
        assert_eq!(kept.state, ContactsState::ConsentDeclined);
        assert_eq!((kept.count, kept.problem), (286, None));
        // As it happens: unticked on Google's page, then a sync with the
        // sign-in that has no contacts scope keeps "consent".
        open();
        let a = google_account("declined.after@example.com");
        keep_google_book(&a, &[]);
        after_consent(a.id.0, "google", Some(false), true);
        sync_now(&a, &google_login(false));
        assert_eq!(books_of(&a)[0].error.as_deref(), Some("consent"));
        assert_eq!(
            contacts_status(a.id.0).unwrap().state,
            ContactsState::ConsentDeclined
        );
    }

    #[test]
    fn a_refused_google_token_is_renewed_once_when_looking() {
        open();
        // Renewed: the address book is found with the new token.
        let a = google_account("look.renew@example.com");
        block_on(look(
            a.clone(),
            google_login_with("rt-renew", "tok-stale-look", true),
        ));
        let base = &google_server().base;
        assert_eq!(books_of(&a)[0].url, format!("{base}{DEFAULT_BOOK}"));
        let seen = google_server().seen.lock().unwrap().clone();
        // The stale token was tried once, never again after the renewal.
        assert_eq!(
            seen.iter()
                .filter(|r| r.ends_with("Bearer tok-stale-look"))
                .count(),
            1
        );
        // The scope taken back meanwhile: the card asks for it.
        let a = google_account("look.revoked@example.com");
        block_on(look(
            a.clone(),
            google_login_with("rt-revoked", "tok-stale", true),
        ));
        assert_eq!(choice_of(&a), "consent");
        assert!(books_of(&a).is_empty());
        // The refresh token refused: nothing found, looked for again later.
        let a = google_account("look.rejected@example.com");
        block_on(look(
            a.clone(),
            google_login_with("rt-rejected", "tok-stale", true),
        ));
        assert!(choice_of(&a).starts_with("none "));
        assert!(books_of(&a).is_empty());
    }

    #[test]
    fn a_refused_google_token_is_renewed_once_when_syncing() {
        open();
        let case = |email: &str, refresh: &str, token: &str| {
            let a = google_account(email);
            keep_google_book(&a, &[]);
            sync_now(&a, &google_login_with(refresh, token, true));
            books_of(&a).remove(0)
        };
        // Renewed: read with the new token.
        let b = case("sync.renew@example.com", "rt-renew", "tok-stale-sync");
        assert_eq!((b.error, b.cards), (None, 1));
        assert!(b.synced.is_some());
        let seen = google_server().seen.lock().unwrap().clone();
        assert_eq!(
            seen.iter()
                .filter(|r| r.ends_with("Bearer tok-stale-sync"))
                .count(),
            1
        );
        // The scope taken back: the card asks for it again.
        let b = case("sync.revoked@example.com", "rt-revoked", "tok-stale");
        assert_eq!(b.error.as_deref(), Some("consent"));
        // The refresh token refused: sign in again.
        let b = case("sync.rejected@example.com", "rt-rejected", "tok-stale");
        assert_eq!(b.error.as_deref(), Some("sign-in"));
        // Google's token endpoint not answering: tried again later.
        let b = case("sync.offline@example.com", "rt-offline", "tok-stale");
        assert_eq!(b.error.as_deref(), Some("unreachable"));
        assert!(b.error_at.is_some());
        assert_eq!(b.synced, None);
    }

    #[test]
    fn a_google_sync_reads_its_book_and_never_asks_the_one_kept_elsewhere() {
        open();
        let (_, evil_seen) = untrusted_server();
        let elsewhere = ELSEWHERE.get().unwrap().clone();
        let a = google_account("mixed.sync@example.com");
        keep_google_book(&a, &[&elsewhere]);
        assert_eq!(books_of(&a).len(), 2);
        let login = google_login_with("never-used", "tok-mixed", true);
        sync_now(&a, &login);
        let books = books_of(&a);
        // Google's listing still names it: its row (and cards) stay.
        assert_eq!(books.len(), 2);
        let google = books.iter().find(|b| b.url != elsewhere).unwrap();
        let other = books.iter().find(|b| b.url == elsewhere).unwrap();
        assert_eq!((google.cards, google.error.as_deref()), (1, None));
        assert_eq!(other.error.as_deref(), Some("untrusted"));
        assert!(other.error_at.is_some());
        assert_eq!(other.synced, None);
        // Never sent a request, the token least of all.
        assert!(evil_seen.lock().unwrap().is_empty());
        // Said, and not tried again on every mail check: after EVERY.
        let now = now_secs();
        assert_eq!(due_after(&books, "", now, EVERY), Due::Nothing);
        assert_eq!(due_after(&books, "", now + EVERY, EVERY), Due::Sync);
        // A sync again still sends it nothing.
        sync_now(&a, &login);
        assert!(evil_seen.lock().unwrap().is_empty());
    }

    /// Stands for Microsoft in these tests, for the whole run: Graph (no
    /// folders, one contact in the default one, for "gtok-good" only; any
    /// other token is refused) and the token endpoint. Mail's token is
    /// asked for with Outlook's scopes; the contacts token with Graph's, by
    /// refresh token: "ms-ok" a good one, "ms-stale-…" a stale one the
    /// first time, "ms-noconsent" a refusal for want of consent,
    /// "ms-rejected" a refusal, "ms-offline" a server error.
    struct MicrosoftServer {
        base: String,
        seen: Seen,
    }

    fn microsoft_server() -> &'static MicrosoftServer {
        static SERVER: std::sync::OnceLock<MicrosoftServer> = std::sync::OnceLock::new();
        SERVER.get_or_init(|| {
            piuma_core::jmap::allow_loopback_http_for_tests();
            let asked: Mutex<std::collections::HashSet<String>> = Default::default();
            let base_at: std::sync::Arc<std::sync::OnceLock<String>> = Default::default();
            let base_of = base_at.clone();
            let (base, seen) = serve(move |method, path, auth, body| {
                let base = base_of.get().cloned().unwrap_or_default();
                if method == "POST" && path == "/token" {
                    let refresh = url::form_urlencoded::parse(body.as_bytes())
                        .find(|(k, _)| k == "refresh_token")
                        .map(|(_, v)| v.into_owned())
                        .unwrap_or_default();
                    if !body.contains("graph.microsoft.com") {
                        // Mail's own token: never good on Graph.
                        return (200, r#"{"access_token":"mail-token","expires_in":3600}"#.into());
                    }
                    let token = match refresh.as_str() {
                        "ms-ok" => "gtok-good".to_owned(),
                        r if r.starts_with("ms-stale") => {
                            if asked.lock().unwrap().insert(r.to_owned()) {
                                format!("gtok-stale-{r}")
                            } else {
                                "gtok-good".to_owned()
                            }
                        }
                        "ms-noconsent" => {
                            return (
                                400,
                                r#"{"error":"invalid_grant","suberror":"consent_required","error_description":"AADSTS65001: not consented"}"#.into(),
                            )
                        }
                        "ms-offline" => return (503, "{}".into()),
                        _ => return (400, r#"{"error":"invalid_grant"}"#.into()),
                    };
                    return (
                        200,
                        format!(r#"{{"access_token":"{token}","expires_in":3600}}"#),
                    );
                }
                if auth != "Bearer gtok-good" {
                    return (401, String::new());
                }
                let (route, query) = path.split_once('?').unwrap_or((path, ""));
                match (method, route) {
                    ("GET", "/v1.0/me/contactFolders") => (200, r#"{"value":[]}"#.into()),
                    // The default folder's id, from one of its contacts.
                    ("GET", "/v1.0/me/contacts") => {
                        (200, r#"{"value":[{"id":"m1","parentFolderId":"DEF"}]}"#.into())
                    }
                    ("GET", "/v1.0/me/contactFolders/DEF/contacts/delta") => {
                        let value = if query.contains("deltatoken") {
                            String::new()
                        } else {
                            r#"{"id":"m1","changeKey":"k1","displayName":"Ada Lovelace","emailAddresses":[{"address":"ada@example.org"}]}"#.into()
                        };
                        (
                            200,
                            format!(
                                r#"{{"value":[{value}],"@odata.deltaLink":"{base}/v1.0/me/contactFolders/DEF/contacts/delta?$deltatoken=d1"}}"#
                            ),
                        )
                    }
                    _ => (404, String::new()),
                }
            });
            let _ = base_at.set(base.clone());
            piuma_core::graph::serve_graph_for_tests(&base);
            MicrosoftServer { base, seen }
        })
    }

    /// A Microsoft sign-in whose token endpoint is [microsoft_server]'s,
    /// with mail's token in hand.
    fn microsoft_login(refresh: &str) -> Login {
        use piuma_core::oauth::{Client, Grant, Session, Stored, Zeroizing};
        let base = &microsoft_server().base;
        let mut provider = piuma_core::oauth::provider("microsoft").unwrap().clone();
        provider.token_url = format!("{base}/token");
        let stored = Stored {
            provider: "microsoft".into(),
            client: Client {
                client_id: "test".into(),
                client_secret: None,
                tenant: None,
            },
            refresh_token: refresh.into(),
        };
        let session = Session::with_provider(provider, stored, |_| Ok(()));
        block_on(session.seed_grant(&Grant {
            access_token: Zeroizing::new("mail-token".into()),
            refresh_token: None,
            expires_in: 3600,
            scopes: Some(vec![
                "https://outlook.office.com/IMAP.AccessAsUser.All".into(),
                "https://outlook.office.com/SMTP.Send".into(),
            ]),
        }));
        Login::oauth(std::sync::Arc::new(session))
    }

    fn microsoft_account(email: &str) -> Account {
        let a = added(email);
        store()
            .unwrap()
            .set_setting(&crate::login::oauth_key(a.id.0), "microsoft")
            .unwrap();
        a
    }

    /// Keeps Graph's default folder for `a`, as a look finds it.
    fn keep_graph_book(a: &Account) {
        let found = Found {
            home: piuma_core::graph::home(),
            books: vec![RemoteBook {
                url: piuma_core::graph::default_book(),
                name: "Contacts".into(),
            }],
            untrusted: Vec::new(),
            trust: String::new(),
        };
        keep_found(&store().unwrap(), a.id, &found, "", "graph").unwrap();
    }

    #[test]
    fn microsoft_reads_its_contacts_from_graph_alone() {
        open();
        let server = microsoft_server();
        let a = microsoft_account("graph.look@example.com");
        let id = a.id.0;
        // Kept by a version without Microsoft contacts: looked at again.
        store()
            .unwrap()
            .set_setting(&choice_key(id), "oauth")
            .unwrap();
        assert_eq!(contacts_status(id).unwrap().state, ContactsState::Unknown);
        // Looked for on Graph, not the email's domain.
        assert_eq!(contacts_status(id).unwrap().server, host_of(&server.base));
        block_on(look(a.clone(), microsoft_login("ms-ok")));
        let books = books_of(&a);
        assert_eq!(books.len(), 1);
        assert_eq!(books[0].kind, "graph");
        assert_eq!(books[0].url, format!("{}/v1.0/me/contacts", server.base));
        let s = contacts_status(id).unwrap();
        assert_eq!(
            (s.via, s.provider.as_str()),
            (ContactsVia::Provider, "Microsoft")
        );
        // Read with the mail check's sync: Graph's token, never mail's.
        let b = microsoft_account("graph.sync@example.com");
        keep_graph_book(&b);
        sync_now(&b, &microsoft_login("ms-ok"));
        let book = books_of(&b).remove(0);
        assert_eq!((book.cards, book.error.as_deref()), (1, None));
        assert!(book.synced.is_some());
        assert!(book.state.sync_token.unwrap().ends_with("deltatoken=d1"));
        // Again: the delta link kept, nothing more to read.
        sync_now(&b, &microsoft_login("ms-ok"));
        assert_eq!(books_of(&b)[0].cards, 1);
        let seen = server.seen.lock().unwrap().clone();
        for request in &seen {
            assert!(
                request.starts_with("POST /token") || request.contains("/v1.0/me/"),
                "{request}"
            );
            assert!(!request.ends_with("Bearer mail-token"), "{request}");
        }
        assert!(seen.iter().any(|r| r.contains("deltatoken=d1")));
    }

    #[test]
    fn microsoft_without_consent_asks_for_it_and_never_on_a_mail_check() {
        open();
        let a = microsoft_account("graph.consent@example.com");
        let id = a.id.0;
        // A new Microsoft sign-in asks for mail alone: the card is left
        // to ask for the OK.
        after_consent(id, "microsoft", None, false);
        assert_eq!(choice_of(&a), "");
        block_on(look(a.clone(), microsoft_login("ms-noconsent")));
        assert_eq!(choice_of(&a), "consent");
        // Signing in again (mail alone) keeps it so.
        after_consent(id, "microsoft", Some(false), false);
        assert_eq!(choice_of(&a), "consent");
        assert!(books_of(&a).is_empty());
        let s = contacts_status(id).unwrap();
        assert_eq!(s.state, ContactsState::NeedsConsent);
        assert_eq!(s.provider, "Microsoft");
        assert_eq!(due_after(&[], "consent", now_secs(), EVERY), Due::Nothing);
        // Not granted on the page "Allow in the browser" opened: said so.
        after_consent(id, "microsoft", Some(false), true);
        assert_eq!(
            contacts_status(id).unwrap().state,
            ContactsState::ConsentDeclined
        );
        // A sign-in for mail alone leaves that as it is too.
        after_consent(id, "microsoft", Some(false), false);
        after_consent(id, "microsoft", None, false);
        assert_eq!(choice_of(&a), "declined");
        // Granted before, then a sign-in for mail alone: the Graph token
        // still comes, so contacts are looked for again.
        after_consent(id, "microsoft", Some(true), false);
        assert_eq!(choice_of(&a), "");
        store()
            .unwrap()
            .set_setting(&choice_key(id), "declined")
            .unwrap();
        // Granted on the card's page: looked for again, and found.
        after_consent(id, "microsoft", Some(true), true);
        assert_eq!(choice_of(&a), "");
        block_on(look(a.clone(), microsoft_login("ms-ok")));
        assert_eq!(books_of(&a).len(), 1);
    }

    #[test]
    fn a_refused_graph_token_is_renewed_once() {
        open();
        let server = microsoft_server();
        // Looking: renewed, then found.
        let a = microsoft_account("graph.renew.look@example.com");
        block_on(look(a.clone(), microsoft_login("ms-stale-look")));
        assert_eq!(books_of(&a).len(), 1);
        let case = |email: &str, refresh: &str| {
            let a = microsoft_account(email);
            keep_graph_book(&a);
            sync_now(&a, &microsoft_login(refresh));
            books_of(&a).remove(0)
        };
        // Syncing: renewed, then read.
        let b = case("graph.renew.sync@example.com", "ms-stale-sync");
        assert_eq!((b.error, b.cards), (None, 1));
        let seen = server.seen.lock().unwrap().clone();
        assert_eq!(
            seen.iter()
                .filter(|r| r.ends_with("Bearer gtok-stale-ms-stale-sync"))
                .count(),
            1
        );
        // Consent taken back, the sign-in refused, Microsoft unreachable.
        let b = case("graph.revoked@example.com", "ms-noconsent");
        assert_eq!(b.error.as_deref(), Some("consent"));
        let b = case("graph.rejected@example.com", "ms-rejected");
        assert_eq!(b.error.as_deref(), Some("sign-in"));
        let b = case("graph.offline@example.com", "ms-offline");
        assert_eq!(b.error.as_deref(), Some("unreachable"));
        assert_eq!(b.synced, None);
    }

    #[test]
    fn an_address_typed_replaces_graph_s_folders_too() {
        open();
        let a = microsoft_account("graph.typed@example.com");
        keep_graph_book(&a);
        let typed = found(&["https://dav.example.com/alex/a/"], "");
        let db = store().unwrap();
        keep_found(&db, a.id, &typed, "", "carddav").unwrap();
        drop(db);
        // Only what was typed: the next sync reads it, not Graph.
        let books = books_of(&a);
        assert_eq!(
            books
                .iter()
                .map(|b| (b.kind.as_str(), b.url.as_str()))
                .collect::<Vec<_>>(),
            [("carddav", "https://dav.example.com/alex/a/")]
        );
    }

    #[test]
    fn sync_now_reads_nothing_while_left_unticked() {
        open();
        let server = microsoft_server();
        let a = microsoft_account("graph.declined.sync@example.com");
        keep_graph_book(&a);
        store()
            .unwrap()
            .set_setting(&choice_key(a.id.0), "declined")
            .unwrap();
        block_on(sync_or_look(
            a.clone(),
            microsoft_login("ms-stale-declined"),
        ))
        .unwrap();
        // No token asked for Graph, nothing read, the book as it was.
        let seen = server.seen.lock().unwrap().clone();
        assert!(!seen.iter().any(|r| r.contains("ms-stale-declined")));
        let b = books_of(&a).remove(0);
        assert_eq!((b.synced, b.error), (None, None));
        assert!(activity(a.id.0).is_none());
        assert_eq!(choice_of(&a), "declined");
    }

    #[test]
    fn left_unticked_stays_said_so_whatever_a_look_meets() {
        open();
        let a = microsoft_account("graph.declined@example.com");
        let id = a.id.0;
        // A new sign-in that didn't grant contacts: the card asks for the
        // OK at once.
        after_consent(id, "microsoft", Some(false), false);
        assert_eq!(choice_of(&a), "consent");
        after_consent(id, "microsoft", Some(false), true);
        assert_eq!(choice_of(&a), "declined");
        // The card reads again after the page, and Microsoft can't be
        // reached: still said so.
        block_on(look(a.clone(), microsoft_login("ms-offline")));
        assert_eq!(choice_of(&a), "declined");
        // A look already on its way that fails says nothing over it.
        let busy = start(id, Activity::Looking).unwrap();
        found_or_not(
            a.clone(),
            microsoft_login("ms-offline"),
            busy,
            Err(CardDavError::WrongPassword),
            "graph",
        );
        assert_eq!(choice_of(&a), "declined");
        assert_eq!(
            contacts_status(id).unwrap().state,
            ContactsState::ConsentDeclined
        );
    }

    #[test]
    fn a_carddav_book_is_never_read_with_graph_s_token() {
        open();
        let (_, evil_seen) = untrusted_server();
        let elsewhere = ELSEWHERE.get().unwrap().clone();
        let a = microsoft_account("graph.mixed@example.com");
        keep_graph_book(&a);
        let found = Found {
            home: elsewhere.clone(),
            books: vec![RemoteBook {
                url: elsewhere.clone(),
                name: "Other".into(),
            }],
            untrusted: Vec::new(),
            trust: String::new(),
        };
        // Kept beside it (never in the app: a book of another kind).
        let db = store().unwrap();
        let id = db
            .add_address_book(Some(a.id), "carddav", &found.home, &elsewhere, "Other", "")
            .unwrap();
        drop(db);
        sync_now(&a, &microsoft_login("ms-ok"));
        let books = books_of(&a);
        // Graph's listing leaves the other kind's row alone...
        assert_eq!(books.len(), 2);
        let other = books.iter().find(|b| b.id == id).unwrap();
        let graph = books.iter().find(|b| b.id != id).unwrap();
        assert_eq!((graph.cards, graph.error.as_deref()), (1, None));
        // ...but never reads it: said, no request at all.
        assert_eq!(other.error.as_deref(), Some("untrusted"));
        assert!(evil_seen.lock().unwrap().is_empty());
    }
}
