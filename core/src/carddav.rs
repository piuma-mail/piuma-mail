//! Address books on the person's own CardDAV server (RFC 6352), read to
//! suggest recipients. Read only: Piuma never writes a card.
//!
//! Discovery (RFC 6764): an address as typed; else the servers big
//! providers use (for the email's domain and the mail server's), the mail
//! server, `https://<domain>/.well-known/carddav`, then DNS SRV
//! `_carddavs._tcp` with its TXT `path=`, kept only when it points to a
//! server already trusted (see `dav::plan`). Then `current-user-principal` →
//! `addressbook-home-set` → the address books in it.
//!
//! Sync, per address book: WebDAV sync (`sync-collection`, RFC 6578)
//! with the token kept from last time, starting again from nothing when
//! the server no longer knows it; on servers without it, the collection's
//! ctag and every card's etag. Changed cards come with
//! `addressbook-multiget`, a hundred at a time, or one `GET` each where
//! the server has no multiget.
//!
//! The sign-in is a password ([`Auth::Basic`]) or, for Google, an OAuth
//! access token ([`Auth::Bearer`]); credentials go only over https, and
//! only to the servers trusted for them (see `dav.rs`): the address typed
//! by the person and its subdomains, a known provider's, the email's
//! domain and the mail server, with their subdomains. DNS answers,
//! redirects and hrefs that point elsewhere are not followed with them,
//! and a card is read only from its address book's own server. What
//! discovery trusted is kept ([`Found::trust`]), so later syncs trust the
//! same servers.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use reqwest::StatusCode;
use url::Url;

use crate::contacts::{self, BookState, Card, ContactWrite, RemoteCard, MAX_CARD};
pub use crate::dav::Auth;
#[cfg(test)]
use crate::dav::Plan;
use crate::dav::{
    child, children, ensure_slash, escape, href_in, join, last_segment, ok_prop, parse, text_of,
    Answer, Dav, DavError, Service, Start, Trusted, DAV,
};

const CARDDAV: &str = "urn:ietf:params:xml:ns:carddav";
const CALENDARSERVER: &str = "http://calendarserver.org/ns/";
/// Cards fetched in one multiget, and written in one transaction.
const BATCH: usize = 100;
/// How many pages a truncated WebDAV sync may take.
const PAGES: usize = 200;
/// The most cards one listing (every page of a WebDAV sync, or every
/// etag) may name: a server that names more is refused rather than read
/// into memory.
const MAX_ENTRIES: usize = if cfg!(test) { 1_000 } else { 200_000 };

#[derive(Debug, thiserror::Error)]
pub enum CardDavError {
    #[error("wrong user name or password")]
    WrongPassword,
    #[error("no address book found for {0}")]
    NotFound(String),
    #[error("can't reach {url}: {detail}")]
    Connect { url: String, detail: String },
    /// The server's certificate was refused. For a mail account's
    /// address book, the certificates trusted for the account count.
    #[error("{0}")]
    Certificate(Box<crate::tls::Refused>),
    #[error("the server answered {status} for {url}")]
    Status { url: String, status: u16 },
    /// Not https: the sign-in would travel in the clear.
    #[error("{0} is not a secure (https) address")]
    Insecure(String),
    /// An address outside the servers trusted with the sign-in, or one a
    /// redirect took the sign-in away from.
    #[error("{0} is not on a server trusted with the sign-in")]
    Untrusted(String),
    #[error("unexpected answer: {0}")]
    Protocol(String),
    /// Writing what was read failed on this device.
    #[error("can't keep the contacts: {0}")]
    Store(String),
    /// The provider's CardDAV server only accepts OAuth, not an app password.
    #[error("Google Contacts requires signing in with Google, not an app password")]
    OAuthRequired,
}

pub type Result<T> = std::result::Result<T, CardDavError>;

impl From<DavError> for CardDavError {
    fn from(e: DavError) -> Self {
        match e {
            DavError::WrongPassword => Self::WrongPassword,
            DavError::Connect { url, detail } => Self::Connect { url, detail },
            DavError::Certificate(r) => Self::Certificate(r),
            DavError::Protocol(m) => Self::Protocol(m),
            DavError::Untrusted(url) => Self::Untrusted(url),
        }
    }
}

/// An address book the server offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBook {
    pub url: String,
    pub name: String,
}

/// What signing in to a CardDAV server found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Where the address books live, to look again for new ones later.
    pub home: String,
    pub books: Vec<RemoteBook>,
    /// Address books on servers not trusted with the sign-in: left out,
    /// to say so.
    pub untrusted: Vec<String>,
    /// The servers discovery trusted, to keep with the books and give
    /// back to [`CardDav::trust_saved`] (`dav::Trusted::to_text`).
    pub trust: String,
}

/// The address books in a home.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Books {
    pub books: Vec<RemoteBook>,
    /// Address books on servers not trusted with the sign-in: left out,
    /// never a reason to forget the copy of one.
    pub untrusted: Vec<String>,
}

/// What one sync of an address book did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Synced {
    /// Cards read anew (added or changed).
    pub fetched: usize,
    pub removed: usize,
}

/// A known provider's CardDAV server for an email domain, and the
/// domain its servers live on (iCloud answers from
/// `pNN-contacts.icloud.com`).
fn provider(domain: &str) -> Option<(&'static str, &'static str)> {
    Some(match domain {
        "icloud.com" | "me.com" | "mac.com" => ("https://contacts.icloud.com/", "icloud.com"),
        "fastmail.com" | "fastmail.fm" | "messagingengine.com" => {
            ("https://carddav.fastmail.com/", "fastmail.com")
        }
        "mailbox.org" => ("https://dav.mailbox.org/", "mailbox.org"),
        "gmx.net" | "gmx.de" | "gmx.at" | "gmx.ch" | "gmx.com" => {
            ("https://carddav.gmx.net/", "gmx.net")
        }
        "web.de" => ("https://carddav.web.de/", "web.de"),
        // Google takes only OAuth (Auth::Bearer with the CardDAV scope).
        "gmail.com" | "googlemail.com" => (
            "https://www.googleapis.com/.well-known/carddav",
            "www.googleapis.com",
        ),
        _ => return None,
    })
}

/// True when the email address or mail server belongs to Google, whose
/// CardDAV server requires OAuth and always rejects Basic auth / app passwords.
pub fn requires_oauth(email: &str, mail_host: Option<&str>) -> bool {
    let domain = email
        .rsplit_once('@')
        .map_or("", |(_, d)| d)
        .trim()
        .to_ascii_lowercase();
    if matches!(domain.as_str(), "gmail.com" | "googlemail.com") {
        return true;
    }
    mail_host.is_some_and(|h| {
        let h = h.trim().trim_end_matches('.').to_ascii_lowercase();
        h == "gmail.com"
            || h == "googlemail.com"
            || h.ends_with(".gmail.com")
            || h.ends_with(".googlemail.com")
    })
}

/// The CardDAV server of a provider whose accounts sign in with its own
/// page (`oauth::Provider::id`): where discovery starts, and the one
/// origin its token may go to. Google documents its well-known address
/// (`https://developers.google.com/people/carddav`), which redirects to
/// the principal on the same host.
pub fn provider_carddav(provider: &str) -> Option<(&'static str, &'static str)> {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(server) = provider_for_tests(provider) {
        return Some(server);
    }
    match provider {
        "google" => Some((
            "https://www.googleapis.com/.well-known/carddav",
            "https://www.googleapis.com",
        )),
        _ => None,
    }
}

#[cfg(any(test, feature = "test-support"))]
type TestProviders = std::sync::Mutex<HashMap<String, (&'static str, &'static str)>>;

#[cfg(any(test, feature = "test-support"))]
fn test_providers() -> &'static TestProviders {
    static PROVIDERS: std::sync::OnceLock<TestProviders> = std::sync::OnceLock::new();
    PROVIDERS.get_or_init(Default::default)
}

#[cfg(any(test, feature = "test-support"))]
fn provider_for_tests(provider: &str) -> Option<(&'static str, &'static str)> {
    test_providers()
        .lock()
        .expect("not poisoned")
        .get(provider)
        .copied()
}

/// Tests only: [`provider_carddav`] gives `origin` (a test server on this
/// computer, with `jmap::allow_loopback_http_for_tests`) for `provider`,
/// its well-known address under it, for the rest of the run.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn serve_provider_for_tests(provider: &str, origin: &str) {
    let origin: &'static str = Box::leak(origin.trim_end_matches('/').to_owned().into_boxed_str());
    let start: &'static str = Box::leak(format!("{origin}/.well-known/carddav").into_boxed_str());
    test_providers()
        .lock()
        .expect("not poisoned")
        .insert(provider.to_owned(), (start, origin));
}

const SERVICE: Service = Service {
    well_known: "carddav",
    provider,
    subdomain: None,
};

/// Where to start looking for an address, before DNS and without a mail
/// server: a URL as it is (and nothing else), the server of a known
/// provider, then the domain's well-known address.
pub fn starts(address: &str) -> Vec<String> {
    crate::dav::plan(&SERVICE, address, None, &HashMap::new())
        .starts
        .into_iter()
        .map(|s| s.url)
        .collect()
}

#[cfg(test)]
fn plan(address: &str, mail_host: Option<&str>, srv: &HashMap<String, Vec<String>>) -> Plan {
    crate::dav::plan(&SERVICE, address, mail_host, srv)
}

/// Where DNS says a domain's CardDAV server is (RFC 6764): SRV
/// `_carddavs._tcp`, with the path from its TXT record or the well-known
/// one. Empty when DNS can't say.
pub async fn dns_starts(domain: &str) -> Vec<String> {
    let name = format!("_carddavs._tcp.{domain}.");
    let Ok(builder) = hickory_resolver::Resolver::builder_tokio() else {
        return Vec::new();
    };
    let Ok(resolver) = builder.build() else {
        return Vec::new();
    };
    let wait = Duration::from_secs(4);
    let Ok(Ok(found)) = tokio::time::timeout(wait, resolver.srv_lookup(name.clone())).await else {
        return Vec::new();
    };
    let mut targets: Vec<(u16, u16, String, u16)> = found
        .answers()
        .iter()
        .filter_map(|r| match &r.data {
            hickory_resolver::proto::rr::RData::SRV(srv) => {
                let host = srv.target.to_ascii();
                let host = host.trim_end_matches('.');
                // "." says there is no such service.
                (!host.is_empty()).then(|| {
                    (
                        srv.priority,
                        u16::MAX - srv.weight,
                        host.to_ascii_lowercase(),
                        srv.port,
                    )
                })
            }
            _ => None,
        })
        .collect();
    if targets.is_empty() {
        return Vec::new();
    }
    targets.sort();
    let path = match tokio::time::timeout(wait, resolver.txt_lookup(name)).await {
        Ok(Ok(txt)) => txt.answers().iter().find_map(|r| match &r.data {
            hickory_resolver::proto::rr::RData::TXT(txt) => txt.txt_data.iter().find_map(|d| {
                String::from_utf8_lossy(d)
                    .trim()
                    .strip_prefix("path=")
                    .map(str::to_owned)
            }),
            _ => None,
        }),
        _ => None,
    };
    let path = path
        .filter(|p| p.starts_with('/'))
        .unwrap_or_else(|| "/.well-known/carddav".into());
    targets
        .into_iter()
        .map(|(_, _, host, port)| srv_url(&host, port, &path))
        .collect()
}

fn srv_url(host: &str, port: u16, path: &str) -> String {
    if port == 443 {
        format!("https://{host}{path}")
    } else {
        format!("https://{host}:{port}{path}")
    }
}

/// Signs in to a CardDAV server.
pub struct CardDav {
    dav: Dav,
    /// Set for a provider's token ([`Auth::Bearer`]) from the start, and by
    /// [`CardDav::trust_provider`] and [`CardDav::discover_provider`]: the
    /// token goes to the servers trusted already and nowhere else, so an
    /// address book or home on another server is refused, never trusted
    /// as the caller's.
    strict: std::sync::atomic::AtomicBool,
}

/// What a WebDAV sync reported. An href is in one list at most: the last
/// page that named it wins.
#[derive(Debug, Default)]
struct Delta {
    /// Cards there now (all of them on a full listing), with their etags;
    /// an empty etag when the server gave none.
    present: Vec<(String, String)>,
    removed: Vec<String>,
    /// Cards the server answered for with an error: left as they are,
    /// neither read again nor removed.
    keep: Vec<String>,
    token: Option<String>,
    /// Lists every card: those not in it are gone.
    full: bool,
}

/// What a WebDAV sync said of one card.
enum Listed {
    Present(String),
    Removed,
    Kept,
}

impl Delta {
    fn from_listed(listed: HashMap<String, Listed>, token: Option<String>, full: bool) -> Self {
        let mut delta = Delta {
            token,
            full,
            ..Delta::default()
        };
        for (href, s) in listed {
            match s {
                Listed::Present(etag) => delta.present.push((href, etag)),
                Listed::Removed => delta.removed.push(href),
                Listed::Kept => delta.keep.push(href),
            }
        }
        delta
    }
}

/// What fetching a batch of cards gave.
#[derive(Debug, Default)]
struct Fetched {
    cards: Vec<RemoteCard>,
    /// Cards the server says are gone (404 or 410).
    gone: Vec<String>,
}

/// The status code of a `<d:status>` line ("HTTP/1.1 404 Not Found").
fn status_code(node: roxmltree::Node) -> Option<u16> {
    child(node, DAV, "status")
        .and_then(|s| s.text())?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

/// Whether two addresses name the same collection, with or without the
/// final slash.
fn same_collection(a: &str, b: &str) -> bool {
    ensure_slash(a) == ensure_slash(b)
}

/// Whether a card's address is on its address book's server (scheme,
/// host and port): the only place its sign-in may go.
fn on_server(book: &url::Origin, url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| u.origin() == *book)
}

impl CardDav {
    /// Signs in with `auth`, trusting the certificates in `pins` too:
    /// those of the mail account whose address book this is.
    pub fn new(auth: &Auth, pins: &[crate::tls::Pin]) -> Result<Self> {
        Ok(Self {
            dav: Dav::new(auth, pins)?,
            // A token is never trusted further than its provider's server.
            strict: std::sync::atomic::AtomicBool::new(matches!(auth, Auth::Bearer(_))),
        })
    }

    /// Finds the address books of an email address, or at a URL typed by
    /// the person. `mail_host` is the account's IMAP (or JMAP) server:
    /// its provider, or the server itself, is tried before the email
    /// domain's own servers. The sign-in only goes to the servers of
    /// `dav::plan`: an answer pointing elsewhere is not followed with it.
    /// [`Found::trust`] says which, to keep with the books.
    pub async fn discover(&self, address: &str, mail_host: Option<&str>) -> Result<Found> {
        let address = address.trim();
        // Never probe Google CardDAV with Basic auth / app passwords: Google
        // requires OAuth and always rejects Basic auth.
        if !self.strict() && !address.contains("://") && requires_oauth(address, mail_host) {
            return Err(CardDavError::OAuthRequired);
        }
        let mut srv = HashMap::new();
        for d in crate::dav::dns_domains(address, mail_host) {
            let found = dns_starts(&d).await;
            srv.insert(d, found);
        }
        let plan = crate::dav::plan(&SERVICE, address, mail_host, &srv);
        self.dav.trust(&plan.trusted);
        let mut found = self.discover_among(address, &plan.starts).await?;
        // The plan's rules, not whatever else this client was told.
        found.trust = plan.trusted.to_text();
        Ok(found)
    }

    /// Trusts again what discovery trusted for an address book kept on
    /// this device: `trust` as [`Found::trust`] gave it; for one kept
    /// without it, what discovery trusts for its `home` typed as an
    /// address, and for the account's `email` and `mail_host`. Never an
    /// origin that isn't https (`dav::saved_trust`). Its
    /// address books' own addresses are trusted by
    /// [`Self::address_books`] and [`Self::sync`].
    pub fn trust_saved(
        &self,
        home: &str,
        trust: &str,
        email: Option<&str>,
        mail_host: Option<&str>,
    ) {
        self.dav.trust(&crate::dav::saved_trust(
            &SERVICE, home, trust, email, mail_host,
        ));
    }

    /// Finds the address books of an account that signs in with a
    /// provider's page (Google), with its OAuth token. The token goes to
    /// the provider's CardDAV server alone ([`provider_carddav`]): not
    /// the email's domain (a Google Workspace domain is the person's own
    /// web server), not the mail server, not what DNS says. A redirect or
    /// an href elsewhere is untrusted. None for a provider without one.
    pub async fn discover_provider(&self, provider: &str) -> Option<Result<Found>> {
        let (start, origin) = provider_carddav(provider)?;
        Some(self.discover_only(start, origin).await)
    }

    /// Trusts again, for an address book [`Self::discover_provider`]
    /// found, the provider's CardDAV server and nothing else, whatever
    /// was kept with it. False for a provider without one: then nothing
    /// is trusted, and no request is made.
    pub fn trust_provider(&self, provider: &str) -> bool {
        self.strict
            .store(true, std::sync::atomic::Ordering::Relaxed);
        match provider_carddav(provider) {
            Some((_, origin)) => {
                self.dav.trust_origin(origin);
                true
            }
            None => false,
        }
    }

    /// Whether only what is trusted already may be asked
    /// ([`Self::trust_provider`]).
    fn strict(&self) -> bool {
        self.strict.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Trusts the origin of `url`, an address book or home kept with the
    /// account's own sign-in ("the caller's"), unless this client sends a
    /// provider's token: then it must be trusted already.
    fn trust_callers(&self, url: &str) -> Result<()> {
        if self.strict() {
            if self.dav.allows(url) {
                return Ok(());
            }
            return Err(CardDavError::Untrusted(url.to_owned()));
        }
        self.dav.trust_origin(url);
        Ok(())
    }

    /// Trusts an address book home kept with the account's own sign-in
    /// as [`Self::address_books`] does, also when it isn't listed (it is
    /// an address book itself). Nothing for a provider's token.
    pub fn trust_home(&self, home: &str) {
        if !self.strict() && self.secure(home) {
            self.dav.trust_origin(home);
        }
    }

    /// Whether a request to `url` may carry the sign-in now: https, on a
    /// server trusted with it.
    pub fn trusts(&self, url: &str) -> bool {
        self.secure(url) && self.dav.allows(url)
    }

    /// Discovery from one start, trusting one origin only.
    async fn discover_only(&self, start: &str, origin: &str) -> Result<Found> {
        self.strict
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let mut trusted = Trusted::default();
        trusted.add_origin(origin);
        self.dav.trust(&trusted);
        let starts = [Start {
            url: start.to_owned(),
            sure: true,
        }];
        let mut found = self.discover_among(start, &starts).await?;
        found.trust = trusted.to_text();
        Ok(found)
    }

    async fn discover_among(&self, address: &str, starts: &[Start]) -> Result<Found> {
        // A redirect away from the trusted servers (Untrusted) is only
        // a start that led nowhere: the search goes on.
        let mut last = CardDavError::NotFound(address.to_owned());
        let mut refused = false;
        for start in starts {
            match self.discover_from(&start.url).await {
                Ok(found) => return Ok(found),
                Err(e @ (CardDavError::WrongPassword | CardDavError::Insecure(_)))
                    if start.sure =>
                {
                    return Err(e)
                }
                Err(CardDavError::WrongPassword) => refused = true,
                Err(e) => last = e,
            }
        }
        Err(if refused {
            CardDavError::WrongPassword
        } else {
            last
        })
    }

    async fn discover_from(&self, start: &str) -> Result<Found> {
        let answer = self
            .propfind(
                start,
                "0",
                r#"<d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav"><d:prop><d:resourcetype/><d:current-user-principal/><c:addressbook-home-set/></d:prop></d:propfind>"#,
            )
            .await?;
        let at = answer.url.clone();
        let doc = parse(&answer.body)?;
        // An address book's own address, as a person may paste it.
        let is_book = doc.descendants().any(|n| {
            n.tag_name().namespace() == Some(CARDDAV) && n.tag_name().name() == "addressbook"
        });
        if is_book {
            let listed = self.books_at(&at, "0").await?;
            if !listed.books.is_empty() {
                return Ok(Found {
                    home: at,
                    books: listed.books,
                    untrusted: listed.untrusted,
                    trust: String::new(),
                });
            }
        }
        let mut home = href_in(&doc, CARDDAV, "addressbook-home-set").map(|h| join(&at, &h));
        if home.is_none() {
            let principal = href_in(&doc, DAV, "current-user-principal")
                .map(|h| join(&at, &h))
                .unwrap_or_else(|| at.clone());
            let answer = self
                .propfind(
                    &principal,
                    "0",
                    r#"<d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav"><d:prop><c:addressbook-home-set/></d:prop></d:propfind>"#,
                )
                .await?;
            home = href_in(&parse(&answer.body)?, CARDDAV, "addressbook-home-set")
                .map(|h| join(&answer.url, &h));
        }
        let home = home.ok_or_else(|| CardDavError::NotFound(start.to_owned()))?;
        let listed = self.books_at(&home, "1").await?;
        if listed.books.is_empty() {
            return Err(match listed.untrusted.into_iter().next() {
                Some(url) => CardDavError::Untrusted(url),
                None => CardDavError::NotFound(start.to_owned()),
            });
        }
        Ok(Found {
            home,
            books: listed.books,
            untrusted: listed.untrusted,
            trust: String::new(),
        })
    }

    /// The address books in an address book home. `home` is trusted as
    /// the caller's: one [`Self::discover`] found; call
    /// [`Self::trust_saved`] first, so the books on the servers discovery
    /// trusted (another shard of the same provider) are listed too. A
    /// book on a server not trusted is in [`Books::untrusted`]: the
    /// caller keeps its copy. With a provider's token, a home not trusted
    /// already is refused (Untrusted) before any request.
    pub async fn address_books(&self, home: &str) -> Result<Books> {
        if self.secure(home) {
            self.trust_callers(home)?;
        }
        self.books_at(home, "1").await
    }

    async fn books_at(&self, url: &str, depth: &str) -> Result<Books> {
        let answer = self
            .propfind(
                url,
                depth,
                r#"<d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:displayname/></d:prop></d:propfind>"#,
            )
            .await?;
        let doc = parse(&answer.body)?;
        let mut out = Books::default();
        for response in children(doc.root_element(), DAV, "response") {
            let Some(href) = child(response, DAV, "href").and_then(|h| h.text()) else {
                continue;
            };
            let Some(prop) = ok_prop(response) else {
                continue;
            };
            let is_book = child(prop, DAV, "resourcetype")
                .is_some_and(|t| child(t, CARDDAV, "addressbook").is_some());
            if !is_book {
                continue;
            }
            let url = ensure_slash(&join(&answer.url, href.trim()));
            // A book on a server not trusted with the sign-in could
            // never be read: said, not listed.
            if !self.secure(&url) || !self.dav.allows(&url) {
                if !out.untrusted.contains(&url) {
                    out.untrusted.push(url);
                }
                continue;
            }
            let name = text_of(prop, DAV, "displayname").unwrap_or_else(|| last_segment(&url));
            if !out.books.iter().any(|b| b.url == url) {
                out.books.push(RemoteBook { url, name });
            }
        }
        Ok(out)
    }

    /// Brings the copy of an address book up to date. `known` is what the
    /// device holds (href → etag); `write` keeps what changed, in the
    /// order of [`ContactWrite`], and is called between requests, never
    /// across one, so it may take the store's lock each time. `book` is
    /// trusted as the caller's (one [`Self::discover`] found), except with
    /// a provider's token ([`Self::trust_provider`]): then a book on a
    /// server not trusted already is refused (Untrusted) before any
    /// request. The cards read are only those on its server.
    pub async fn sync<F>(
        &self,
        book: &str,
        state: &BookState,
        known: &HashMap<String, String>,
        mut write: F,
    ) -> Result<Synced>
    where
        F: FnMut(ContactWrite<'_>) -> std::result::Result<(), String>,
    {
        let book = ensure_slash(book);
        if !self.secure(&book) {
            return Err(CardDavError::Insecure(book));
        }
        self.trust_callers(&book)?;
        let (delta, mut next) = match self
            .sync_collection(&book, state.sync_token.as_deref())
            .await?
        {
            Some(delta) => {
                let next = BookState {
                    sync_token: delta.token.clone(),
                    ctag: None,
                };
                (delta, next)
            }
            None => {
                let ctag = self.ctag(&book).await?;
                if ctag.is_some() && ctag == state.ctag && !known.is_empty() {
                    let next = BookState {
                        sync_token: None,
                        ctag,
                    };
                    write(ContactWrite::Done(&next)).map_err(CardDavError::Store)?;
                    return Ok(Synced::default());
                }
                let delta = Delta {
                    present: self.etags(&book).await?,
                    full: true,
                    ..Delta::default()
                };
                (
                    delta,
                    BookState {
                        sync_token: None,
                        ctag,
                    },
                )
            }
        };
        let mut removed = delta.removed;
        if delta.full {
            let listed: HashSet<&str> = delta
                .present
                .iter()
                .map(|(h, _)| h.as_str())
                .chain(delta.keep.iter().map(String::as_str))
                .collect();
            removed.extend(
                known
                    .keys()
                    .filter(|h| !listed.contains(h.as_str()))
                    .cloned(),
            );
        }
        let mut fetch: Vec<(String, String)> = delta
            .present
            .into_iter()
            .filter(|(h, etag)| etag.is_empty() || known.get(h) != Some(etag))
            .collect();
        fetch.sort();
        fetch.dedup_by(|a, b| a.0 == b.0);
        let mut synced = Synced::default();
        if !fetch.is_empty() {
            write(ContactWrite::Planned(fetch.len())).map_err(CardDavError::Store)?;
        }
        for chunk in fetch.chunks(BATCH) {
            let fetched = self.fetch(&book, chunk).await?;
            synced.fetched += fetched.cards.len();
            removed.extend(fetched.gone);
            if !fetched.cards.is_empty() {
                write(ContactWrite::Cards(&fetched.cards)).map_err(CardDavError::Store)?;
            }
        }
        removed.retain(|h| known.contains_key(h));
        removed.sort();
        removed.dedup();
        if !removed.is_empty() {
            synced.removed = removed.len();
            write(ContactWrite::Removed(&removed)).map_err(CardDavError::Store)?;
        }
        if next.sync_token.is_none() && next.ctag.is_none() {
            // Neither: the next sync lists every etag again.
            next = BookState::default();
        }
        write(ContactWrite::Done(&next)).map_err(CardDavError::Store)?;
        Ok(synced)
    }

    /// A WebDAV sync from `token` (from nothing without one); None when
    /// the server can't sync this way, or cuts its answer short without
    /// a new token to go on from (the caller then lists every etag). A
    /// token the server no longer knows starts again from nothing.
    async fn sync_collection(&self, book: &str, token: Option<&str>) -> Result<Option<Delta>> {
        let origin = Url::parse(book)
            .map_err(|e| CardDavError::Protocol(e.to_string()))?
            .origin();
        let mut token = token.map(str::to_owned);
        let mut full = token.is_none();
        let mut listed: HashMap<String, Listed> = HashMap::new();
        for _ in 0..PAGES {
            let body = format!(
                r#"<d:sync-collection xmlns:d="DAV:"><d:sync-token>{}</d:sync-token><d:sync-level>1</d:sync-level><d:prop><d:getetag/></d:prop></d:sync-collection>"#,
                escape(token.as_deref().unwrap_or(""))
            );
            let answer =
                self.trusted_answer(self.dav.send("REPORT", book, Some("0"), &body).await?)?;
            match answer.status {
                StatusCode::MULTI_STATUS => {}
                StatusCode::FORBIDDEN | StatusCode::CONFLICT | StatusCode::BAD_REQUEST
                    if token.is_some() && answer.body.contains("valid-sync-token") =>
                {
                    // Forgotten or expired: everything again.
                    token = None;
                    full = true;
                    listed.clear();
                    continue;
                }
                // No WebDAV sync here: the caller uses the ctag.
                StatusCode::BAD_REQUEST
                | StatusCode::FORBIDDEN
                | StatusCode::NOT_FOUND
                | StatusCode::METHOD_NOT_ALLOWED
                | StatusCode::CONFLICT
                | StatusCode::UNSUPPORTED_MEDIA_TYPE
                | StatusCode::UNPROCESSABLE_ENTITY
                | StatusCode::NOT_IMPLEMENTED
                    if listed.is_empty() =>
                {
                    return Ok(None)
                }
                // Refused on a later page: the sign-in, as for every
                // other request (a provider's token renewed once).
                StatusCode::FORBIDDEN => return Err(CardDavError::WrongPassword),
                s => {
                    return Err(CardDavError::Status {
                        url: answer.url,
                        status: s.as_u16(),
                    })
                }
            }
            let doc = parse(&answer.body)?;
            let mut truncated = false;
            for response in children(doc.root_element(), DAV, "response") {
                let Some(href) = child(response, DAV, "href").and_then(|h| h.text()) else {
                    continue;
                };
                let url = join(&answer.url, href.trim());
                let status = status_code(response);
                // The collection itself (where it was asked, or where a
                // redirect took the request), or one inside it.
                if same_collection(&url, book)
                    || same_collection(&url, &answer.url)
                    || url.ends_with('/')
                {
                    truncated |= status == Some(507);
                    continue;
                }
                // A card elsewhere is never read with this sign-in.
                if !self.readable(&origin, &answer.url, &url) {
                    continue;
                }
                let now = match status {
                    Some(404 | 410) => Listed::Removed,
                    Some(s) if !(200..300).contains(&s) => Listed::Kept,
                    _ => Listed::Present(
                        ok_prop(response)
                            .and_then(|p| text_of(p, DAV, "getetag"))
                            .unwrap_or_default(),
                    ),
                };
                // The last page that names a card says what it is now.
                listed.insert(url, now);
                if listed.len() > MAX_ENTRIES {
                    return Err(CardDavError::Protocol(format!(
                        "{book} lists more than {MAX_ENTRIES} cards"
                    )));
                }
            }
            let next = child(doc.root_element(), DAV, "sync-token")
                .and_then(|t| t.text())
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_owned);
            if !truncated {
                return Ok(Some(Delta::from_listed(listed, next, full)));
            }
            if next.is_none() || next == token {
                // Cut short with no way on: what was listed is not all
                // there is, so nothing can be taken as removed from it.
                return Ok(None);
            }
            token = next;
        }
        Err(CardDavError::Protocol(format!(
            "{book} kept asking for more than {PAGES} pages"
        )))
    }

    /// The collection's tag, if the server keeps one.
    async fn ctag(&self, book: &str) -> Result<Option<String>> {
        let answer = self
            .propfind(
                book,
                "0",
                r#"<d:propfind xmlns:d="DAV:" xmlns:cs="http://calendarserver.org/ns/"><d:prop><cs:getctag/></d:prop></d:propfind>"#,
            )
            .await?;
        let doc = parse(&answer.body)?;
        let ctag = children(doc.root_element(), DAV, "response")
            .filter_map(ok_prop)
            .find_map(|p| text_of(p, CALENDARSERVER, "getctag"));
        Ok(ctag)
    }

    /// Every card in the collection with its etag.
    async fn etags(&self, book: &str) -> Result<Vec<(String, String)>> {
        let origin = Url::parse(book)
            .map_err(|e| CardDavError::Protocol(e.to_string()))?
            .origin();
        let answer = self
            .propfind(
                book,
                "1",
                r#"<d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:getetag/></d:prop></d:propfind>"#,
            )
            .await?;
        let answer = self.trusted_answer(answer)?;
        let doc = parse(&answer.body)?;
        let mut out = Vec::new();
        for response in children(doc.root_element(), DAV, "response") {
            let Some(href) = child(response, DAV, "href").and_then(|h| h.text()) else {
                continue;
            };
            let url = join(&answer.url, href.trim());
            let Some(prop) = ok_prop(response) else {
                continue;
            };
            let collection = child(prop, DAV, "resourcetype")
                .is_some_and(|t| child(t, DAV, "collection").is_some());
            if collection
                || url.ends_with('/')
                || same_collection(&url, book)
                || same_collection(&url, &answer.url)
                || !self.readable(&origin, &answer.url, &url)
            {
                continue;
            }
            out.push((url, text_of(prop, DAV, "getetag").unwrap_or_default()));
            if out.len() > MAX_ENTRIES {
                return Err(CardDavError::Protocol(format!(
                    "{book} lists more than {MAX_ENTRIES} cards"
                )));
            }
        }
        Ok(out)
    }

    /// The cards at these addresses: one multiget, or one GET each when
    /// the server has no multiget. Every card asked for comes back or is
    /// said to be gone; otherwise this fails, and the sync with it, so
    /// its state is not kept and the next sync asks again.
    async fn fetch(&self, book: &str, wanted: &[(String, String)]) -> Result<Fetched> {
        let path =
            |url: &str| Url::parse(url).map_or_else(|_| url.to_owned(), |u| u.path().to_owned());
        let hrefs: String = wanted
            .iter()
            .map(|(url, _)| format!("<d:href>{}</d:href>", escape(&path(url))))
            .collect();
        let body = format!(
            r#"<c:addressbook-multiget xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav"><d:prop><d:getetag/><c:address-data/></d:prop>{hrefs}</c:addressbook-multiget>"#
        );
        let answer = self.trusted_answer(self.dav.send("REPORT", book, Some("1"), &body).await?)?;
        match answer.status {
            StatusCode::MULTI_STATUS => {}
            // No multiget here.
            StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED => {
                return self.fetch_each(wanted).await
            }
            StatusCode::FORBIDDEN => return Err(CardDavError::WrongPassword),
            s => {
                return Err(CardDavError::Status {
                    url: answer.url,
                    status: s.as_u16(),
                })
            }
        }
        // By path: the server may answer with paths or full addresses.
        let by_path: HashMap<String, &(String, String)> =
            wanted.iter().map(|w| (path(&w.0), w)).collect();
        let doc = parse(&answer.body)?;
        let mut out = Fetched::default();
        let mut answered: HashSet<&str> = HashSet::new();
        for response in children(doc.root_element(), DAV, "response") {
            let Some(href) = child(response, DAV, "href").and_then(|h| h.text()) else {
                continue;
            };
            // Only what was asked for, under the address it was asked as.
            let Some((url, listed)) = by_path.get(&path(&join(&answer.url, href.trim()))) else {
                continue;
            };
            if answered.contains(url.as_str()) {
                continue;
            }
            match status_code(response) {
                Some(404 | 410) => {
                    answered.insert(url.as_str());
                    out.gone.push(url.clone());
                    continue;
                }
                Some(s) if !(200..300).contains(&s) => continue,
                _ => {}
            }
            let Some(prop) = ok_prop(response) else {
                continue;
            };
            let Some(data) = child(prop, CARDDAV, "address-data") else {
                continue;
            };
            let text = data.text().unwrap_or_default();
            let etag = text_of(prop, DAV, "getetag").unwrap_or_else(|| listed.clone());
            answered.insert(url.as_str());
            out.cards.push(remote_card(url.clone(), etag, text));
        }
        let missing = wanted.len() - answered.len();
        if missing > 0 {
            return Err(CardDavError::Protocol(format!(
                "{book} did not give {missing} of the {} cards asked for",
                wanted.len()
            )));
        }
        Ok(out)
    }

    async fn fetch_each(&self, wanted: &[(String, String)]) -> Result<Fetched> {
        let mut out = Fetched::default();
        for (url, listed) in wanted {
            let Answer {
                status, etag, body, ..
            } = self.dav.send("GET", url, None, "").await?;
            match status {
                StatusCode::OK => {
                    let etag = etag.unwrap_or_else(|| listed.clone());
                    out.cards.push(remote_card(url.clone(), etag, &body));
                }
                StatusCode::NOT_FOUND | StatusCode::GONE => out.gone.push(url.clone()),
                StatusCode::FORBIDDEN => return Err(CardDavError::WrongPassword),
                s => {
                    return Err(CardDavError::Status {
                        url: url.clone(),
                        status: s.as_u16(),
                    })
                }
            }
        }
        Ok(out)
    }

    /// An answer to a sync, refused when it is not on a server trusted:
    /// what such a server lists must never remove a card. (`Dav::send`
    /// already refuses an answer a redirect took out of the trusted
    /// servers; this also holds should the trust change between.)
    fn trusted_answer(&self, answer: Answer) -> Result<Answer> {
        if self.dav.allows(&answer.url) {
            Ok(answer)
        } else {
            Err(CardDavError::Untrusted(answer.url))
        }
    }

    /// Whether a card listed by an address book may be read: on the
    /// book's own server, or on the trusted one a redirect took the
    /// listing to (an account moved to another shard), never elsewhere.
    fn readable(&self, book: &url::Origin, answered: &str, card: &str) -> bool {
        on_server(book, card)
            || (Url::parse(answered).is_ok_and(|a| on_server(&a.origin(), card))
                && self.dav.allows(card))
    }

    /// A PROPFIND that must succeed.
    async fn propfind(&self, url: &str, depth: &str, body: &str) -> Result<Answer> {
        if !self.secure(url) {
            return Err(CardDavError::Insecure(url.to_owned()));
        }
        let answer = self.dav.send("PROPFIND", url, Some(depth), body).await?;
        match answer.status {
            StatusCode::MULTI_STATUS | StatusCode::OK => Ok(answer),
            StatusCode::FORBIDDEN => Err(CardDavError::WrongPassword),
            s => Err(CardDavError::Status {
                url: answer.url,
                status: s.as_u16(),
            }),
        }
    }

    /// Whether an address may carry the sign-in: https only (plain http
    /// to this computer when a test build asks, see
    /// `jmap::allow_loopback_http_for_tests`). This module's own unit
    /// tests talk to their scripted server on 127.0.0.1 (or on names
    /// `Dav::for_tests` sends there) without touching the switch other
    /// tests rely on.
    fn secure(&self, url: &str) -> bool {
        #[cfg(test)]
        if url::Url::parse(url).is_ok_and(|u| {
            u.scheme() == "http"
                && (crate::jmap::is_loopback(&u) || self.dav.plain_http_for_tests())
        }) {
            return true;
        }
        crate::jmap::credentials_may_go_to(url)
    }
}

/// A card read from the server, its photo made a thumbnail. A card that
/// can't be read (too large, not a vCard) is kept empty, so it is not
/// fetched again until it changes.
fn remote_card(href: String, etag: String, text: &str) -> RemoteCard {
    let mut card = if text.len() > MAX_CARD {
        Card::default()
    } else {
        crate::vcard::parse(text).unwrap_or_default()
    };
    card.photo = card.photo.take().and_then(|p| contacts::thumbnail(&p));
    RemoteCard { href, etag, card }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dav::test_server::{server, Seen};

    fn basic() -> Auth {
        Auth::Basic {
            username: "alex".into(),
            password: "secret".into(),
        }
    }

    fn card(uid: &str, name: &str, email: &str) -> String {
        format!("BEGIN:VCARD\r\nVERSION:3.0\r\nUID:{uid}\r\nFN:{name}\r\nEMAIL;TYPE=work:{email}\r\nEND:VCARD\r\n")
    }

    fn multistatus(inner: &str) -> String {
        format!(
            r#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav" xmlns:cs="http://calendarserver.org/ns/">{inner}</d:multistatus>"#
        )
    }

    fn ok(href: &str, prop: &str) -> String {
        format!("<d:response><d:href>{href}</d:href><d:propstat><d:prop>{prop}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>")
    }

    fn gone(href: &str) -> String {
        format!("<d:response><d:href>{href}</d:href><d:status>HTTP/1.1 404 Not Found</d:status></d:response>")
    }

    fn data(href: &str, etag: &str, vcard: &str) -> String {
        ok(
            href,
            &format!(
                "<d:getetag>{etag}</d:getetag><c:address-data>{}</c:address-data>",
                escape(vcard)
            ),
        )
    }

    /// Runs a sync and gives what it asked the store to write.
    async fn run(
        dav: &CardDav,
        book: &str,
        state: &BookState,
        known: &HashMap<String, String>,
    ) -> Result<(Vec<RemoteCard>, Vec<String>, BookState)> {
        let mut cards = Vec::new();
        let mut removed = Vec::new();
        let mut done = None;
        dav.sync(book, state, known, |w| {
            match w {
                ContactWrite::Cards(c) => cards.extend_from_slice(c),
                ContactWrite::Removed(r) => removed.extend_from_slice(r),
                ContactWrite::Done(s) => done = Some(s.clone()),
                ContactWrite::Planned(_) => {}
            }
            Ok(())
        })
        .await?;
        Ok((cards, removed, done.expect("a sync always ends with Done")))
    }

    fn bodies(seen: &Seen) -> Vec<String> {
        seen.lock().unwrap().clone()
    }

    #[test]
    fn where_to_look() {
        assert_eq!(starts("alex@iCloud.com"), ["https://contacts.icloud.com/"]);
        assert_eq!(
            starts("alex@fastmail.com"),
            ["https://carddav.fastmail.com/"]
        );
        assert_eq!(
            starts("alex@example.com"),
            ["https://example.com/.well-known/carddav"]
        );
        assert_eq!(
            starts(" https://dav.example.org/books/ "),
            ["https://dav.example.org/books/"]
        );
        assert!(starts("").is_empty());
        assert_eq!(
            srv_url("dav.example.com", 443, "/card/"),
            "https://dav.example.com/card/"
        );
        assert_eq!(
            srv_url("dav.example.com", 8443, "/"),
            "https://dav.example.com:8443/"
        );
    }

    #[test]
    fn a_plain_http_origin_kept_is_never_trusted_again() {
        let new = || CardDav::new(&basic(), &[]).unwrap();
        let home = "https://dav.example.com/alex/";
        let plain = "http://dav.example.com/alex/";
        // A corrupted row: its http origin is left out, the rest counts.
        let dav = new();
        dav.trust_saved(
            home,
            "http://dav.example.com\nhttps://dav.example.com\nexample.org",
            None,
            None,
        );
        assert!(dav.dav.allows(home));
        assert!(dav.dav.allows("https://p1.example.org/"));
        assert!(!dav.dav.allows(plain));
        // Nothing but http kept: nothing trusted, and never wider.
        let dav = new();
        dav.trust_saved(
            home,
            "http://dav.example.com",
            Some("alex@example.com"),
            None,
        );
        assert!(dav.dav.trusted().is_empty());
        // Kept without its trust, an http home is not trusted either.
        let dav = new();
        dav.trust_saved(plain, "", None, None);
        assert!(!dav.dav.allows(plain));
        assert!(dav.dav.allows(home));
    }

    #[tokio::test]
    async fn credentials_never_go_over_plain_http() {
        let dav = CardDav::new(&basic(), &[]).unwrap();
        let err = dav
            .discover("http://dav.example.com/", None)
            .await
            .unwrap_err();
        assert!(matches!(err, CardDavError::Insecure(_)), "{err:?}");
        let err = run(
            &dav,
            "http://dav.example.com/book/",
            &BookState::default(),
            &HashMap::new(),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, CardDavError::Insecure(_)), "{err:?}");
    }

    #[tokio::test]
    async fn finds_the_address_books_through_the_principal() {
        let start = multistatus(&ok(
            "/dav/",
            "<d:resourcetype><d:collection/></d:resourcetype><d:current-user-principal><d:href>/principals/alex/</d:href></d:current-user-principal>",
        ));
        let principal = multistatus(&ok(
            "/principals/alex/",
            "<c:addressbook-home-set><d:href>/books/alex/</d:href></c:addressbook-home-set>",
        ));
        let home = multistatus(&[
            ok("/books/alex/", "<d:resourcetype><d:collection/></d:resourcetype>"),
            ok("/books/alex/contacts/", "<d:resourcetype><d:collection/><c:addressbook/></d:resourcetype><d:displayname>Contacts</d:displayname>"),
            ok("/books/alex/work", "<d:resourcetype><d:collection/><c:addressbook/></d:resourcetype>"),
            ok("/books/alex/cal/", "<d:resourcetype><d:collection/></d:resourcetype><d:displayname>Calendar</d:displayname>"),
        ].concat());
        let (base, seen) = server(vec![
            (
                "PROPFIND",
                "/.well-known/carddav".into(),
                301,
                "/dav/".into(),
            ),
            ("PROPFIND", "/dav/".into(), 207, start),
            ("PROPFIND", "/principals/alex/".into(), 207, principal),
            ("PROPFIND", "/books/alex/".into(), 207, home),
        ])
        .await;
        let dav = CardDav::new(&basic(), &[]).unwrap();
        let found = dav
            .discover(&format!("{base}/.well-known/carddav"), None)
            .await
            .unwrap();
        assert_eq!(found.home, format!("{base}/books/alex/"));
        assert_eq!(
            found.books,
            [
                RemoteBook {
                    url: format!("{base}/books/alex/contacts/"),
                    name: "Contacts".into()
                },
                RemoteBook {
                    url: format!("{base}/books/alex/work/"),
                    name: "work".into()
                },
            ]
        );
        assert!(bodies(&seen)
            .iter()
            .all(|r| r.contains("authorization: Basic YWxleDpzZWNyZXQ=")));
    }

    #[tokio::test]
    async fn an_address_book_pasted_as_is_is_taken() {
        let book = multistatus(&ok(
            "/books/alex/contacts/",
            "<d:resourcetype><d:collection/><c:addressbook/></d:resourcetype><d:displayname>Friends</d:displayname>",
        ));
        let (base, _) = server(vec![(
            "PROPFIND",
            "/books/alex/contacts/".into(),
            207,
            book,
        )])
        .await;
        let dav = CardDav::new(&basic(), &[]).unwrap();
        let found = dav
            .discover(&format!("{base}/books/alex/contacts/"), None)
            .await
            .unwrap();
        assert_eq!(found.books.len(), 1);
        assert_eq!(found.books[0].name, "Friends");
    }

    #[tokio::test]
    async fn a_wrong_password_is_said_so_and_nothing_found_too() {
        let (base, _) = server(vec![
            ("PROPFIND", "/dav/".into(), 401, String::new()),
            (
                "PROPFIND",
                "/empty/".into(),
                207,
                multistatus(&ok(
                    "/empty/",
                    "<d:resourcetype><d:collection/></d:resourcetype>",
                )),
            ),
        ])
        .await;
        let dav = CardDav::new(&basic(), &[]).unwrap();
        assert!(matches!(
            dav.discover(&format!("{base}/dav/"), None).await,
            Err(CardDavError::WrongPassword)
        ));
        assert!(matches!(
            dav.discover(&format!("{base}/empty/"), None).await,
            Err(CardDavError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn syncs_with_webdav_sync_then_follows_the_changes() {
        let all = multistatus(&format!(
            "{}{}<d:sync-token>http://example.com/sync/1</d:sync-token>",
            ok("/b/1.vcf", "<d:getetag>\"a1\"</d:getetag>"),
            ok("/b/2.vcf", "<d:getetag>\"b1\"</d:getetag>"),
        ));
        let first = multistatus(
            &[
                data(
                    "/b/1.vcf",
                    "\"a1\"",
                    &card("1", "Giulia Romano", "giulia@example.org"),
                ),
                data(
                    "/b/2.vcf",
                    "\"b1\"",
                    &card("2", "Gianni Ferraro", "gianni@example.net"),
                ),
            ]
            .concat(),
        );
        let changes = multistatus(&format!(
            "{}{}<d:sync-token>http://example.com/sync/2</d:sync-token>",
            ok("/b/2.vcf", "<d:getetag>\"b2\"</d:getetag>"),
            gone("/b/1.vcf"),
        ));
        let changed = multistatus(&data(
            "/b/2.vcf",
            "\"b2\"",
            &card("2", "Gianni F.", "gianni@example.net"),
        ));
        let (base, seen) = server(vec![
            (
                "REPORT",
                "/b/|<d:sync-token></d:sync-token>".into(),
                207,
                all,
            ),
            ("REPORT", "/b/|sync/1<".into(), 207, changes),
            (
                "REPORT",
                "/b/|<d:href>/b/1.vcf</d:href><d:href>/b/2.vcf</d:href>".into(),
                207,
                first,
            ),
            ("REPORT", "/b/|addressbook-multiget".into(), 207, changed),
        ])
        .await;
        let dav = CardDav::new(&basic(), &[]).unwrap();
        let book = format!("{base}/b/");
        let (cards, removed, state) = run(&dav, &book, &BookState::default(), &HashMap::new())
            .await
            .unwrap();
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].href, format!("{base}/b/1.vcf"));
        assert_eq!(cards[0].etag, "\"a1\"");
        assert_eq!(cards[0].card.name, "Giulia Romano");
        assert_eq!(cards[1].card.emails[0].email, "gianni@example.net");
        assert!(removed.is_empty());
        assert_eq!(
            state.sync_token.as_deref(),
            Some("http://example.com/sync/1")
        );
        let known: HashMap<String, String> = cards
            .iter()
            .map(|c| (c.href.clone(), c.etag.clone()))
            .collect();
        let (cards, removed, state) = run(&dav, &book, &state, &known).await.unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].card.name, "Gianni F.");
        assert_eq!(removed, [format!("{base}/b/1.vcf")]);
        assert_eq!(
            state.sync_token.as_deref(),
            Some("http://example.com/sync/2")
        );
        let requests = bodies(&seen);
        assert!(requests
            .iter()
            .filter(|r| r.contains("sync-collection"))
            .all(|r| r.contains("depth: 0")));
    }

    #[tokio::test]
    async fn a_forgotten_token_starts_again_from_nothing() {
        let refused = r#"<d:error xmlns:d="DAV:"><d:valid-sync-token/></d:error>"#.to_owned();
        let all = multistatus(&format!(
            "{}<d:sync-token>t9</d:sync-token>",
            ok("/b/2.vcf", "<d:getetag>\"b1\"</d:getetag>"),
        ));
        let (base, _) = server(vec![
            ("REPORT", "/b/|>old<".into(), 403, refused),
            (
                "REPORT",
                "/b/|<d:sync-token></d:sync-token>".into(),
                207,
                all,
            ),
        ])
        .await;
        let dav = CardDav::new(&basic(), &[]).unwrap();
        let known = HashMap::from([
            (format!("{base}/b/1.vcf"), "\"a1\"".to_owned()),
            (format!("{base}/b/2.vcf"), "\"b1\"".to_owned()),
        ]);
        let state = BookState {
            sync_token: Some("old".into()),
            ctag: None,
        };
        let (cards, removed, state) = run(&dav, &format!("{base}/b/"), &state, &known)
            .await
            .unwrap();
        // 2 is unchanged; 1 is no longer listed.
        assert!(cards.is_empty());
        assert_eq!(removed, [format!("{base}/b/1.vcf")]);
        assert_eq!(state.sync_token.as_deref(), Some("t9"));
    }

    #[tokio::test]
    async fn a_truncated_sync_asks_for_the_rest() {
        let page1 = multistatus(&format!(
            "{}<d:response><d:href>/b/</d:href><d:status>HTTP/1.1 507 Insufficient Storage</d:status></d:response><d:sync-token>p1</d:sync-token>",
            ok("/b/1.vcf", "<d:getetag>\"a1\"</d:getetag>"),
        ));
        let page2 = multistatus(&format!(
            "{}<d:sync-token>p2</d:sync-token>",
            ok("/b/2.vcf", "<d:getetag>\"b1\"</d:getetag>"),
        ));
        let cards = multistatus(
            &[
                data("/b/1.vcf", "\"a1\"", &card("1", "One", "one@example.com")),
                data("/b/2.vcf", "\"b1\"", &card("2", "Two", "two@example.com")),
            ]
            .concat(),
        );
        let (base, _) = server(vec![
            (
                "REPORT",
                "/b/|<d:sync-token></d:sync-token>".into(),
                207,
                page1,
            ),
            ("REPORT", "/b/|>p1<".into(), 207, page2),
            ("REPORT", "/b/|addressbook-multiget".into(), 207, cards),
        ])
        .await;
        let dav = CardDav::new(&basic(), &[]).unwrap();
        let known = HashMap::from([(format!("{base}/b/gone.vcf"), "\"x\"".to_owned())]);
        let (cards, removed, state) =
            run(&dav, &format!("{base}/b/"), &BookState::default(), &known)
                .await
                .unwrap();
        assert_eq!(cards.len(), 2);
        // The listing spanned both pages: only what is on neither is gone.
        assert_eq!(removed, [format!("{base}/b/gone.vcf")]);
        assert_eq!(state.sync_token.as_deref(), Some("p2"));
    }

    #[tokio::test]
    async fn a_403_on_a_later_page_or_on_the_multiget_is_the_sign_in() {
        let page1 = multistatus(&format!(
            "{}<d:response><d:href>/b/</d:href><d:status>HTTP/1.1 507 Insufficient Storage</d:status></d:response><d:sync-token>p1</d:sync-token>",
            ok("/b/1.vcf", "<d:getetag>\"a1\"</d:getetag>"),
        ));
        let whole = multistatus(&format!(
            "{}<d:sync-token>t1</d:sync-token>",
            ok("/c/1.vcf", "<d:getetag>\"a1\"</d:getetag>"),
        ));
        let (base, seen) = server(vec![
            (
                "REPORT",
                "/b/|<d:sync-token></d:sync-token>".into(),
                207,
                page1,
            ),
            // The token refused halfway through the listing.
            ("REPORT", "/b/|>p1<".into(), 403, String::new()),
            (
                "REPORT",
                "/c/|addressbook-multiget".into(),
                403,
                String::new(),
            ),
            ("REPORT", "/c/|sync-collection".into(), 207, whole),
        ])
        .await;
        let dav = CardDav::new(&basic(), &[]).unwrap();
        let known = HashMap::new();
        let err = run(&dav, &format!("{base}/b/"), &BookState::default(), &known)
            .await
            .unwrap_err();
        assert!(matches!(err, CardDavError::WrongPassword), "{err:?}");
        // Never taken for a server without WebDAV sync: no ctag asked.
        assert!(!bodies(&seen).iter().any(|r| r.contains("getctag")));
        // Refused when the cards are fetched: the sign-in too, so a
        // provider's token is renewed once.
        let err = run(&dav, &format!("{base}/c/"), &BookState::default(), &known)
            .await
            .unwrap_err();
        assert!(matches!(err, CardDavError::WrongPassword), "{err:?}");
    }

    #[tokio::test]
    async fn a_bearer_token_is_strict_from_the_start() {
        let (evil, seen) = server(vec![("PROPFIND", "/b/".into(), 207, multistatus(""))]).await;
        let book = format!("{evil}/b/");
        // Never told which provider: still never trusts a book as the
        // caller's.
        let dav = CardDav::new(&bearer(), &[]).unwrap();
        let err = run(&dav, &book, &BookState::default(), &HashMap::new())
            .await
            .unwrap_err();
        assert!(matches!(err, CardDavError::Untrusted(_)), "{err:?}");
        let err = dav.address_books(&book).await.unwrap_err();
        assert!(matches!(err, CardDavError::Untrusted(_)), "{err:?}");
        dav.trust_home(&book);
        assert!(!dav.trusts(&book));
        assert!(bodies(&seen).is_empty());
        // A password trusts the book it kept, as before.
        let dav = CardDav::new(&basic(), &[]).unwrap();
        dav.trust_home(&book);
        assert!(dav.trusts(&book));
    }

    #[tokio::test]
    async fn without_webdav_sync_the_ctag_and_etags_are_used_and_get_replaces_multiget() {
        let ctag = |tag: &str| multistatus(&ok("/b/", &format!("<cs:getctag>{tag}</cs:getctag>")));
        let etags = multistatus(
            &[
                ok("/b/", "<d:resourcetype><d:collection/></d:resourcetype><d:getetag>\"col\"</d:getetag>"),
                ok("/b/1.vcf", "<d:resourcetype/><d:getetag>\"a1\"</d:getetag>"),
                ok("/b/2.vcf", "<d:resourcetype/><d:getetag>\"b2\"</d:getetag>"),
            ]
            .concat(),
        );
        let (base, seen) = server(vec![
            ("REPORT", "/b/|sync-collection".into(), 501, String::new()),
            (
                "REPORT",
                "/b/|addressbook-multiget".into(),
                405,
                String::new(),
            ),
            ("PROPFIND", "/b/|getctag".into(), 207, ctag("c2")),
            ("PROPFIND", "/b/|getetag".into(), 207, etags),
            (
                "GET",
                "/b/2.vcf".into(),
                200,
                format!("ETAG:\"b2\"\n{}", card("2", "Two", "two@example.com")),
            ),
        ])
        .await;
        let dav = CardDav::new(&basic(), &[]).unwrap();
        let book = format!("{base}/b/");
        let known = HashMap::from([
            (format!("{base}/b/1.vcf"), "\"a1\"".to_owned()),
            (format!("{base}/b/2.vcf"), "\"b1\"".to_owned()),
            (format!("{base}/b/3.vcf"), "\"c1\"".to_owned()),
        ]);
        let old = BookState {
            sync_token: None,
            ctag: Some("c1".into()),
        };
        let (cards, removed, state) = run(&dav, &book, &old, &known).await.unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].etag, "\"b2\"");
        assert_eq!(cards[0].card.name, "Two");
        assert_eq!(removed, [format!("{base}/b/3.vcf")]);
        assert_eq!(state.ctag.as_deref(), Some("c2"));
        // Unchanged ctag: nothing more is asked.
        let before = bodies(&seen).len();
        let (cards, removed, again) = run(&dav, &book, &state, &known).await.unwrap();
        assert!(cards.is_empty() && removed.is_empty());
        assert_eq!(again, state);
        assert_eq!(bodies(&seen).len(), before + 2);
    }

    #[tokio::test]
    async fn the_store_failing_stops_the_sync_before_its_state_is_kept() {
        let all = multistatus(&format!(
            "{}<d:sync-token>t1</d:sync-token>",
            ok("/b/1.vcf", "<d:getetag>\"a1\"</d:getetag>"),
        ));
        let cards = multistatus(&data(
            "/b/1.vcf",
            "\"a1\"",
            &card("1", "One", "one@example.com"),
        ));
        let (base, _) = server(vec![
            ("REPORT", "/b/|sync-collection".into(), 207, all),
            ("REPORT", "/b/|addressbook-multiget".into(), 207, cards),
        ])
        .await;
        let dav = CardDav::new(&basic(), &[]).unwrap();
        let mut done = false;
        let err = dav
            .sync(
                &format!("{base}/b/"),
                &BookState::default(),
                &HashMap::new(),
                |w| match w {
                    ContactWrite::Cards(_) => Err("disk full".into()),
                    ContactWrite::Done(_) => {
                        done = true;
                        Ok(())
                    }
                    ContactWrite::Removed(_) | ContactWrite::Planned(_) => Ok(()),
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(err, CardDavError::Store(m) if m == "disk full"));
        assert!(!done);
    }

    #[test]
    fn unreadable_cards_are_kept_empty() {
        let c = remote_card("h".into(), "e".into(), "not a vcard");
        assert_eq!(c.card, Card::default());
        let big = format!(
            "BEGIN:VCARD\nFN:x\nNOTE:{}\nEND:VCARD",
            "y".repeat(MAX_CARD)
        );
        assert_eq!(
            remote_card("h".into(), "e".into(), &big).card,
            Card::default()
        );
    }

    /// A second server on another origin (localhost, not 127.0.0.1).
    async fn elsewhere(routes: Vec<(&'static str, String, u16, String)>) -> (String, Seen) {
        let (base, seen) = server(routes).await;
        (base.replace("127.0.0.1", "localhost"), seen)
    }

    fn allows(plan: &Plan, url: &str) -> bool {
        plan.trusted.allows(&Url::parse(url).unwrap())
    }

    #[test]
    fn discovery_tries_the_providers_and_the_mail_server_first_and_keeps_dns_inside() {
        let srv = HashMap::from([(
            "example.com".to_owned(),
            vec![
                "https://carddav.fastmail.com/".to_owned(),
                "https://dav.example.com:8443/card/".to_owned(),
                "https://evil.example.net/".to_owned(),
                "https://example.com.evil.example/".to_owned(),
            ],
        )]);
        let start = |url: &str, sure| Start {
            url: url.into(),
            sure,
        };
        // A custom domain at Fastmail: Fastmail first, with its password;
        // the domain's own web server after; DNS only inside the domains.
        let p = plan("alex@example.com", Some("imap.fastmail.com"), &srv);
        assert_eq!(
            p.starts,
            [
                start("https://carddav.fastmail.com/", true),
                start("https://example.com/.well-known/carddav", false),
                start("https://dav.example.com:8443/card/", false),
            ]
        );
        assert!(allows(&p, "https://p01-carddav.fastmail.com/"));
        assert!(allows(&p, "https://contacts.example.com/"));
        // A mail server of its own: it first, then the email's domain;
        // never the mail server's parent.
        let p = plan(
            "alex@example.com",
            Some("mail.example.net"),
            &HashMap::new(),
        );
        assert_eq!(
            p.starts,
            [
                start("https://mail.example.net/.well-known/carddav", false),
                start("https://example.com/.well-known/carddav", false),
            ]
        );
        assert!(allows(&p, "https://dav.mail.example.net/"));
        assert!(!allows(&p, "https://example.net/.well-known/carddav"));
        // The mail server on the email's own domain is tried too, first.
        let p = plan(
            "alex@example.com",
            Some("Mail.Example.com."),
            &HashMap::new(),
        );
        assert_eq!(
            p.starts,
            [
                start("https://mail.example.com/.well-known/carddav", false),
                start("https://example.com/.well-known/carddav", false),
            ]
        );
        let p = plan("alex@gmail.com", Some("imap.gmail.com"), &HashMap::new());
        assert_eq!(
            p.starts,
            [start(
                "https://www.googleapis.com/.well-known/carddav",
                true
            )]
        );
        assert!(!allows(&p, "https://evil.googleapis.com/"));
        // A typed address alone, trusted with its subdomains, never its
        // parent nor the mail server.
        let p = plan(
            " https://dav.example.org/b/ ",
            Some("imap.example.com"),
            &srv,
        );
        assert_eq!(p.starts, [start("https://dav.example.org/b/", true)]);
        assert!(allows(&p, "https://dav.example.org:8443/c/"));
        assert!(allows(&p, "https://p2.dav.example.org/c/"));
        assert!(!allows(&p, "https://example.org/"));
        assert!(!allows(&p, "https://imap.example.com/"));
        assert_eq!(plan("", None, &srv), Plan::default());
    }

    #[test]
    fn a_mail_server_never_makes_a_public_suffix_trusted() {
        let none = HashMap::new();
        for (host, parent) in [
            ("mail.alice.duckdns.org", "duckdns.org"),
            ("mail.smith.me.uk", "me.uk"),
            ("mail.ocn.ne.jp", "ne.jp"),
            ("nas.synology.me", "synology.me"),
        ] {
            let p = plan("alex@example.com", Some(host), &none);
            assert_eq!(
                p.starts[0].url,
                format!("https://{host}/.well-known/carddav")
            );
            assert!(allows(&p, &format!("https://{host}/dav/")));
            assert!(!allows(
                &p,
                &format!("https://{parent}/.well-known/carddav")
            ));
            assert!(!allows(&p, &format!("https://bob.{parent}/")));
            assert!(p
                .starts
                .iter()
                .all(|s| !s.url.contains(&format!("//{parent}/"))));
            // Nor through DNS: an answer pointing to the parent is dropped.
            let srv = HashMap::from([(host.to_owned(), vec![format!("https://bob.{parent}/")])]);
            assert_eq!(plan("alex@example.com", Some(host), &srv).starts, p.starts);
        }
        // An IP address: its https origin alone.
        let p = plan("alex@example.com", Some("192.168.1.5"), &none);
        assert_eq!(p.starts[0].url, "https://192.168.1.5/.well-known/carddav");
        assert!(allows(&p, "https://192.168.1.5/dav/"));
        assert!(!allows(&p, "https://192.168.1.5:8443/"));
        assert!(!allows(&p, "http://192.168.1.5/"));
        assert!(!allows(&p, "https://1.5/"));
        let p = plan("alex@example.com", Some("::1"), &none);
        assert_eq!(p.starts[0].url, "https://[::1]/.well-known/carddav");
        // A known provider's server typed by the person: the provider is
        // trusted, as it is from the email.
        for typed in ["https://contacts.icloud.com/", "contacts.icloud.com"] {
            let p = plan(typed, None, &none);
            assert_eq!(
                p.starts[0],
                Start {
                    url: "https://contacts.icloud.com/".into(),
                    sure: true
                }
            );
            assert!(allows(
                &p,
                "https://p42-contacts.icloud.com/123/carddavhome/"
            ));
        }
        // A name in the IDN form or the ASCII one is the same.
        let p = plan("alex@münchen.example", None, &none);
        assert_eq!(
            p.starts,
            [Start {
                url: "https://xn--mnchen-3ya.example/.well-known/carddav".into(),
                sure: false
            }]
        );
        assert!(allows(&p, "https://dav.münchen.example/"));
        assert!(allows(&p, "https://dav.xn--mnchen-3ya.example/"));
    }

    /// A CardDAV client whose requests to an iCloud-like provider's
    /// hosts reach the test servers on this computer.
    fn on_shards() -> CardDav {
        CardDav {
            dav: Dav::for_tests(
                &basic(),
                &[
                    "contacts.icloud.com",
                    "p42-contacts.icloud.com",
                    "p43-contacts.icloud.com",
                ],
            ),
            strict: Default::default(),
        }
    }

    fn book_at(href: &str, name: &str) -> String {
        ok(
            href,
            &format!("<d:resourcetype><d:collection/><c:addressbook/></d:resourcetype><d:displayname>{name}</d:displayname>"),
        )
    }

    #[tokio::test]
    async fn books_on_another_shard_are_found_listed_and_synced_with_the_trust_kept() {
        let card_a = card("a", "Ada", "ada@example.com");
        let (p43, p43_seen) = server(vec![
            (
                "REPORT",
                "/123/books/work/|addressbook-multiget".into(),
                207,
                multistatus(&data("/123/books/work/a.vcf", "\"1\"", &card_a)),
            ),
            (
                "REPORT",
                "/123/books/work/".into(),
                207,
                multistatus(&format!(
                    "{}<d:sync-token>t1</d:sync-token>",
                    ok("/123/books/work/a.vcf", "<d:getetag>\"1\"</d:getetag>")
                )),
            ),
        ])
        .await;
        let p43 = p43.replace("127.0.0.1", "p43-contacts.icloud.com");
        let work = format!("{p43}/123/books/work/");
        let (p42, p42_seen) = server(vec![
            (
                "PROPFIND",
                "/123/principal/".into(),
                207,
                multistatus(&ok(
                    "/123/principal/",
                    "<c:addressbook-home-set><d:href>/123/books/</d:href></c:addressbook-home-set>",
                )),
            ),
            (
                "PROPFIND",
                "/123/books/".into(),
                207,
                multistatus(&(book_at("/123/books/card/", "Contacts") + &book_at(&work, "Work"))),
            ),
            // The account moved to the other shard.
            ("REPORT", "/123/books/old/".into(), 301, work.clone()),
        ])
        .await;
        let p42 = p42.replace("127.0.0.1", "p42-contacts.icloud.com");
        let home = format!("{p42}/123/books/");
        let (front, _) = server(vec![(
            "PROPFIND",
            "/".into(),
            207,
            multistatus(&ok(
                "/",
                &format!("<d:current-user-principal><d:href>{p42}/123/principal/</d:href></d:current-user-principal>"),
            )),
        )])
        .await;
        let front = format!("{}/", front.replace("127.0.0.1", "contacts.icloud.com"));
        // Typed by the person: the provider's other shards are trusted.
        let found = on_shards().discover(&front, None).await.unwrap();
        assert_eq!(found.home, home);
        let urls: Vec<&str> = found.books.iter().map(|b| b.url.as_str()).collect();
        assert_eq!(urls, [format!("{home}card/").as_str(), work.as_str()]);
        assert!(found.untrusted.is_empty());
        assert!(found.trust.lines().any(|l| l == "icloud.com"));
        // A later sync, with the trust kept or (kept before it was) from
        // the home alone: the same books, and the sign-in follows a
        // shard move.
        for trust in [found.trust.as_str(), ""] {
            let dav = on_shards();
            dav.trust_saved(&home, trust, None, None);
            assert_eq!(dav.address_books(&home).await.unwrap().books, found.books);
            let (cards, _, _) = run(
                &dav,
                &format!("{home}old/"),
                &BookState::default(),
                &HashMap::new(),
            )
            .await
            .unwrap();
            assert_eq!(cards.len(), 1);
        }
        assert!(bodies(&p43_seen)
            .iter()
            .all(|r| r.contains("authorization: Basic ")));
        assert!(bodies(&p42_seen)
            .iter()
            .all(|r| r.contains("authorization: Basic ")));
        // Without the trust, the book elsewhere is said, not dropped
        // silently, and a sync that a move takes there is refused as
        // untrusted, not as a wrong password.
        let dav = on_shards();
        let listed = dav.address_books(&home).await.unwrap();
        assert_eq!(listed.books.len(), 1);
        assert_eq!(listed.untrusted, std::slice::from_ref(&work));
        let err = run(
            &dav,
            &format!("{home}old/"),
            &BookState::default(),
            &HashMap::new(),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, CardDavError::Untrusted(_)), "{err:?}");
    }

    #[tokio::test]
    async fn a_refusal_after_a_redirect_without_the_sign_in_does_not_stop_discovery() {
        let (other, _) = elsewhere(vec![("PROPFIND", "/dav/".into(), 401, String::new())]).await;
        let book = multistatus(&book_at("/books/c/", "Contacts"));
        let (base, _) = server(vec![
            ("PROPFIND", "/moved/".into(), 301, format!("{other}/dav/")),
            ("PROPFIND", "/books/c/".into(), 207, book),
        ])
        .await;
        let dav = CardDav::new(&basic(), &[]).unwrap();
        dav.dav.trust_origin(&base);
        let start = |path: &str| Start {
            url: format!("{base}{path}"),
            sure: true,
        };
        let found = dav
            .discover_among("a", &[start("/moved/"), start("/books/c/")])
            .await
            .unwrap();
        assert_eq!(found.books.len(), 1);
        let err = dav
            .discover_among("a", &[start("/moved/")])
            .await
            .unwrap_err();
        assert!(matches!(err, CardDavError::Untrusted(_)), "{err:?}");
    }

    #[tokio::test]
    async fn a_refused_sign_in_where_discovery_only_guessed_does_not_stop_it() {
        let book = multistatus(&ok(
            "/books/c/",
            "<d:resourcetype><d:collection/><c:addressbook/></d:resourcetype>",
        ));
        let (base, seen) = server(vec![
            ("PROPFIND", "/guess/".into(), 401, String::new()),
            ("PROPFIND", "/books/c/".into(), 207, book),
        ])
        .await;
        let dav = CardDav::new(&basic(), &[]).unwrap();
        dav.dav.trust_origin(&base);
        let start = |path: &str, sure| Start {
            url: format!("{base}{path}"),
            sure,
        };
        let found = dav
            .discover_among("a", &[start("/guess/", false), start("/books/c/", false)])
            .await
            .unwrap();
        assert_eq!(found.books.len(), 1);
        // Refused everywhere it guessed: the password is what's wrong.
        assert!(matches!(
            dav.discover_among("a", &[start("/guess/", false), start("/none/", false)])
                .await,
            Err(CardDavError::WrongPassword)
        ));
        // Refused where it is sure: it stops there.
        let before = bodies(&seen).len();
        assert!(matches!(
            dav.discover_among("a", &[start("/guess/", true), start("/books/c/", false)])
                .await,
            Err(CardDavError::WrongPassword)
        ));
        assert_eq!(bodies(&seen).len(), before + 1);
    }

    #[tokio::test]
    async fn discovery_follows_neither_hrefs_nor_redirects_to_another_server_with_the_sign_in() {
        let (other, other_seen) = elsewhere(vec![
            (
                "PROPFIND",
                "/dav/".into(),
                207,
                multistatus(&ok(
                    "/dav/",
                    "<d:current-user-principal><d:href>/principals/alex/</d:href></d:current-user-principal>",
                )),
            ),
            ("PROPFIND", "/principals/alex/".into(), 207, String::new()),
        ])
        .await;
        let (base, _) = server(vec![
            (
                "PROPFIND",
                "/start/".into(),
                207,
                multistatus(&ok(
                    "/start/",
                    &format!("<d:current-user-principal><d:href>{other}/principals/alex/</d:href></d:current-user-principal>"),
                )),
            ),
            (
                "PROPFIND",
                "/.well-known/carddav".into(),
                301,
                format!("{other}/dav/"),
            ),
        ])
        .await;
        let dav = CardDav::new(&basic(), &[]).unwrap();
        // An href to another server: never asked.
        let err = dav
            .discover(&format!("{base}/start/"), None)
            .await
            .unwrap_err();
        assert!(matches!(&err, CardDavError::Untrusted(_)), "{err:?}");
        assert!(other_seen.lock().unwrap().is_empty());
        // A redirect there: not followed at all, nor the principal its
        // answer would name.
        let err = dav
            .discover(&format!("{base}/.well-known/carddav"), None)
            .await
            .unwrap_err();
        assert!(matches!(err, CardDavError::Untrusted(_)), "{err:?}");
        assert!(other_seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_card_a_redirect_takes_elsewhere_is_untrusted_not_read() {
        // One GET each (no multiget): a card that redirects to another
        // server is never read from there, whatever it answers.
        let (other, other_seen) = elsewhere(vec![(
            "GET",
            "/x.vcf".into(),
            200,
            card("x", "Forged", "x@example.com"),
        )])
        .await;
        let (base, _) = server(vec![
            ("GET", "/b/x.vcf".into(), 301, format!("{other}/x.vcf")),
            ("GET", "/b/y.vcf".into(), 301, format!("{other}/gone")),
        ])
        .await;
        let dav = CardDav::new(&basic(), &[]).unwrap();
        dav.dav.trust_origin(&base);
        for name in ["x", "y"] {
            let err = dav
                .fetch_each(&[(format!("{base}/b/{name}.vcf"), "e".into())])
                .await
                .unwrap_err();
            assert!(matches!(err, CardDavError::Untrusted(_)), "{err:?}");
        }
        assert!(other_seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn cards_on_another_server_are_never_fetched() {
        let (other, other_seen) = elsewhere(vec![(
            "GET",
            "/x.vcf".into(),
            200,
            card("x", "X", "x@example.com"),
        )])
        .await;
        let all = multistatus(&format!(
            "{}{}{}<d:sync-token>t1</d:sync-token>",
            ok("/b/1.vcf", "<d:getetag>\"a1\"</d:getetag>"),
            ok(&format!("{other}/x.vcf"), "<d:getetag>\"x\"</d:getetag>"),
            ok("http://example.com/y.vcf", "<d:getetag>\"y\"</d:getetag>"),
        ));
        let (base, seen) = server(vec![
            ("REPORT", "/b/|sync-collection".into(), 207, all),
            (
                "REPORT",
                "/b/|addressbook-multiget".into(),
                405,
                String::new(),
            ),
            (
                "GET",
                "/b/1.vcf".into(),
                200,
                card("1", "One", "one@example.com"),
            ),
        ])
        .await;
        let dav = CardDav::new(&basic(), &[]).unwrap();
        let (cards, _, _) = run(
            &dav,
            &format!("{base}/b/"),
            &BookState::default(),
            &HashMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].href, format!("{base}/b/1.vcf"));
        assert!(other_seen.lock().unwrap().is_empty());
        assert!(bodies(&seen).iter().all(|r| !r.contains("y.vcf")));
    }

    #[tokio::test]
    async fn a_sync_cut_short_without_a_new_token_lists_every_etag_instead() {
        // The second page says it is cut short again, with the same token.
        let page = multistatus(&format!(
            "{}<d:response><d:href>/b/</d:href><d:status>HTTP/1.1 507 Insufficient Storage</d:status></d:response><d:sync-token>p1</d:sync-token>",
            ok("/b/1.vcf", "<d:getetag>\"a1\"</d:getetag>"),
        ));
        let etags = multistatus(
            &[
                ok("/b/1.vcf", "<d:getetag>\"a1\"</d:getetag>"),
                ok("/b/2.vcf", "<d:getetag>\"b1\"</d:getetag>"),
            ]
            .concat(),
        );
        let (base, seen) = server(vec![
            ("REPORT", "/b/|sync-collection".into(), 207, page),
            ("PROPFIND", "/b/|getctag".into(), 207, multistatus("")),
            ("PROPFIND", "/b/|getetag".into(), 207, etags),
        ])
        .await;
        let dav = CardDav::new(&basic(), &[]).unwrap();
        let known = HashMap::from([
            (format!("{base}/b/1.vcf"), "\"a1\"".to_owned()),
            (format!("{base}/b/2.vcf"), "\"b1\"".to_owned()),
        ]);
        let (cards, removed, state) =
            run(&dav, &format!("{base}/b/"), &BookState::default(), &known)
                .await
                .unwrap();
        // 2 was on no page of the sync, yet it is still there.
        assert!(cards.is_empty() && removed.is_empty(), "{removed:?}");
        assert_eq!(state, BookState::default());
        assert_eq!(
            bodies(&seen)
                .iter()
                .filter(|r| r.contains("sync-collection"))
                .count(),
            2
        );
    }

    #[tokio::test]
    async fn a_cut_short_sync_is_seen_at_the_address_a_redirect_gave_and_errors_are_kept() {
        let page1 = multistatus(&format!(
            "{}<d:response><d:href>/b</d:href><d:status>HTTP/1.1 507 Insufficient Storage</d:status></d:response><d:sync-token>p1</d:sync-token>",
            ok("/b/1.vcf", "<d:getetag>\"a1\"</d:getetag>"),
        ));
        let page2 = multistatus(&format!(
            "{}<d:response><d:href>/b/3.vcf</d:href><d:status>HTTP/1.1 500 Internal Server Error</d:status></d:response><d:sync-token>p2</d:sync-token>",
            ok("/b/2.vcf", "<d:getetag>\"b1\"</d:getetag>"),
        ));
        let cards = multistatus(
            &[
                data("/b/1.vcf", "\"a1\"", &card("1", "One", "one@example.com")),
                data("/b/2.vcf", "\"b1\"", &card("2", "Two", "two@example.com")),
            ]
            .concat(),
        );
        let (base, _) = server(vec![
            ("REPORT", "/old/".into(), 301, "/b".into()),
            (
                "REPORT",
                "/b|<d:sync-token></d:sync-token>".into(),
                207,
                page1,
            ),
            ("REPORT", "/b|>p1<".into(), 207, page2),
            ("REPORT", "/b|addressbook-multiget".into(), 207, cards),
        ])
        .await;
        let dav = CardDav::new(&basic(), &[]).unwrap();
        let known = HashMap::from([
            (format!("{base}/b/3.vcf"), "\"c1\"".to_owned()),
            (format!("{base}/b/gone.vcf"), "\"x\"".to_owned()),
        ]);
        let (cards, removed, state) =
            run(&dav, &format!("{base}/old/"), &BookState::default(), &known)
                .await
                .unwrap();
        // "/b" is the collection, not a card; 3 errored, so it stays.
        assert_eq!(cards.len(), 2);
        assert_eq!(removed, [format!("{base}/b/gone.vcf")]);
        assert_eq!(state.sync_token.as_deref(), Some("p2"));
    }

    #[tokio::test]
    async fn a_card_removed_then_made_again_across_pages_is_kept_and_vice_versa() {
        let page1 = multistatus(&format!(
            "{}{}<d:response><d:href>/b/</d:href><d:status>HTTP/1.1 507 Insufficient Storage</d:status></d:response><d:sync-token>p1</d:sync-token>",
            gone("/b/1.vcf"),
            ok("/b/2.vcf", "<d:getetag>\"b2\"</d:getetag>"),
        ));
        let page2 = multistatus(&format!(
            "{}{}<d:sync-token>p2</d:sync-token>",
            ok("/b/1.vcf", "<d:getetag>\"a2\"</d:getetag>"),
            gone("/b/2.vcf"),
        ));
        let cards = multistatus(&data(
            "/b/1.vcf",
            "\"a2\"",
            &card("1", "One again", "one@example.com"),
        ));
        let (base, _) = server(vec![
            ("REPORT", "/b/|>t0<".into(), 207, page1),
            ("REPORT", "/b/|>p1<".into(), 207, page2),
            (
                "REPORT",
                "/b/|<d:href>/b/1.vcf</d:href></c:addressbook-multiget>".into(),
                207,
                cards,
            ),
        ])
        .await;
        let dav = CardDav::new(&basic(), &[]).unwrap();
        let known = HashMap::from([
            (format!("{base}/b/1.vcf"), "\"a1\"".to_owned()),
            (format!("{base}/b/2.vcf"), "\"b1\"".to_owned()),
        ]);
        let state = BookState {
            sync_token: Some("t0".into()),
            ctag: None,
        };
        let (cards, removed, _) = run(&dav, &format!("{base}/b/"), &state, &known)
            .await
            .unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].card.name, "One again");
        assert_eq!(removed, [format!("{base}/b/2.vcf")]);
    }

    #[tokio::test]
    async fn cards_a_multiget_leaves_out_fail_the_sync_and_gone_ones_are_removed() {
        let all = multistatus(&format!(
            "{}{}{}<d:sync-token>t1</d:sync-token>",
            ok("/b/1.vcf", "<d:getetag>\"a1\"</d:getetag>"),
            ok("/b/2.vcf", "<d:getetag>\"b1\"</d:getetag>"),
            ok("/b/3.vcf", "<d:getetag>\"c2\"</d:getetag>"),
        ));
        // 2 left out, 3 gone meanwhile.
        let partial = multistatus(&format!(
            "{}{}",
            data("/b/1.vcf", "\"a1\"", &card("1", "One", "one@example.com")),
            gone("/b/3.vcf"),
        ));
        let (base, _) = server(vec![
            ("REPORT", "/b/|sync-collection".into(), 207, all.clone()),
            ("REPORT", "/b/|addressbook-multiget".into(), 207, partial),
        ])
        .await;
        let dav = CardDav::new(&basic(), &[]).unwrap();
        let known = HashMap::from([(format!("{base}/b/3.vcf"), "\"c1\"".to_owned())]);
        let mut done = false;
        let err = dav
            .sync(&format!("{base}/b/"), &BookState::default(), &known, |w| {
                done |= matches!(w, ContactWrite::Done(_));
                Ok(())
            })
            .await
            .unwrap_err();
        assert!(
            matches!(&err, CardDavError::Protocol(m) if m.contains("did not give 1 of the 3")),
            "{err:?}"
        );
        assert!(!done, "the token must not move on");
        // All accounted for: 3 counts as removed.
        let whole = multistatus(&format!(
            "{}{}",
            data("/b/1.vcf", "\"a1\"", &card("1", "One", "one@example.com")),
            gone("/b/3.vcf"),
        ));
        let two = multistatus(&format!(
            "{}{}<d:sync-token>t1</d:sync-token>",
            ok("/b/1.vcf", "<d:getetag>\"a1\"</d:getetag>"),
            ok("/b/3.vcf", "<d:getetag>\"c2\"</d:getetag>"),
        ));
        let (base, _) = server(vec![
            ("REPORT", "/b/|sync-collection".into(), 207, two),
            ("REPORT", "/b/|addressbook-multiget".into(), 207, whole),
        ])
        .await;
        let known = HashMap::from([(format!("{base}/b/3.vcf"), "\"c1\"".to_owned())]);
        let (cards, removed, state) =
            run(&dav, &format!("{base}/b/"), &BookState::default(), &known)
                .await
                .unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(removed, [format!("{base}/b/3.vcf")]);
        assert_eq!(state.sync_token.as_deref(), Some("t1"));
        // A multiget refused for another reason is not replaced by GETs.
        let (base, seen) = server(vec![
            ("REPORT", "/b/|sync-collection".into(), 207, all),
            (
                "REPORT",
                "/b/|addressbook-multiget".into(),
                503,
                String::new(),
            ),
        ])
        .await;
        let err = run(
            &dav,
            &format!("{base}/b/"),
            &BookState::default(),
            &HashMap::new(),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, CardDavError::Status { status: 503, .. }),
            "{err:?}"
        );
        assert!(bodies(&seen).iter().all(|r| !r.starts_with("GET ")));
    }

    #[tokio::test]
    async fn a_listing_too_long_is_refused() {
        let many: String = (0..=MAX_ENTRIES)
            .map(|i| ok(&format!("/b/{i}.vcf"), "<d:getetag>\"e\"</d:getetag>"))
            .collect();
        let (base, _) = server(vec![(
            "REPORT",
            "/b/|sync-collection".into(),
            207,
            multistatus(&format!("{many}<d:sync-token>t</d:sync-token>")),
        )])
        .await;
        let dav = CardDav::new(&basic(), &[]).unwrap();
        let err = run(
            &dav,
            &format!("{base}/b/"),
            &BookState::default(),
            &HashMap::new(),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(&err, CardDavError::Protocol(m) if m.contains("more than")),
            "{err:?}"
        );
    }

    fn bearer() -> Auth {
        Auth::Bearer("ya29.test-token".into())
    }

    #[test]
    fn only_google_has_a_provider_server_and_it_is_one_https_origin() {
        assert_eq!(
            provider_carddav("google"),
            Some((
                "https://www.googleapis.com/.well-known/carddav",
                "https://www.googleapis.com"
            ))
        );
        assert_eq!(provider_carddav("microsoft"), None);
        assert_eq!(provider_carddav(""), None);
        // Trusting it trusts that origin alone: not its siblings, not
        // plain http, not the person's own domain.
        let dav = CardDav::new(&bearer(), &[]).unwrap();
        assert!(dav.trust_provider("google"));
        assert!(dav
            .dav
            .allows("https://www.googleapis.com/carddav/v1/principals/a/lists/default/"));
        for url in [
            "http://www.googleapis.com/carddav/",
            "https://evil.googleapis.com/",
            "https://googleapis.com/",
            "https://www.googleapis.com.example.net/",
            "https://example.com/.well-known/carddav",
            "https://imap.gmail.com/",
        ] {
            assert!(!dav.dav.allows(url), "{url}");
        }
        // A provider without one trusts nothing at all.
        let dav = CardDav::new(&bearer(), &[]).unwrap();
        assert!(!dav.trust_provider("microsoft"));
        assert!(!dav.dav.allows("https://www.googleapis.com/"));
    }

    #[tokio::test]
    async fn a_provider_token_is_never_sent_off_its_server() {
        let book = multistatus(&book_at(
            "/carddav/v1/principals/alex@example.com/lists/default/",
            "Contacts",
        ));
        let (other, other_seen) = elsewhere(vec![
            ("PROPFIND", "/dav/".into(), 207, book.clone()),
            ("PROPFIND", "/principals/alex/".into(), 207, String::new()),
        ])
        .await;
        // A well-known address that redirects to another server.
        let (base, seen) = server(vec![(
            "PROPFIND",
            "/.well-known/carddav".into(),
            301,
            format!("{other}/dav/"),
        )])
        .await;
        let dav = CardDav::new(&bearer(), &[]).unwrap();
        let err = dav
            .discover_only(&format!("{base}/.well-known/carddav"), &base)
            .await
            .unwrap_err();
        assert!(matches!(err, CardDavError::Untrusted(_)), "{err:?}");
        assert!(other_seen.lock().unwrap().is_empty());
        assert_eq!(bodies(&seen).len(), 1);
        // A principal named on another server: never asked either.
        let (base, _) = server(vec![(
            "PROPFIND",
            "/.well-known/carddav".into(),
            207,
            multistatus(&ok(
                "/.well-known/carddav",
                &format!("<d:current-user-principal><d:href>{other}/principals/alex/</d:href></d:current-user-principal>"),
            )),
        )])
        .await;
        let dav = CardDav::new(&bearer(), &[]).unwrap();
        let err = dav
            .discover_only(&format!("{base}/.well-known/carddav"), &base)
            .await
            .unwrap_err();
        assert!(matches!(err, CardDavError::Untrusted(_)), "{err:?}");
        assert!(other_seen.lock().unwrap().is_empty());
        // Nor is that server trusted after discovery.
        assert!(!dav.trusts(&format!("{other}/dav/")));
        assert!(dav.trusts(&format!("{base}/carddav/")));
    }

    #[tokio::test]
    async fn a_provider_token_never_goes_to_a_book_or_home_not_trusted_already() {
        let path = "/carddav/v1/principals/alex@example.com/lists/default/";
        let (evil, seen) = server(vec![
            (
                "PROPFIND",
                path.into(),
                207,
                multistatus(&book_at(path, "B")),
            ),
            ("REPORT", path.into(), 207, multistatus("")),
        ])
        .await;
        let dav = CardDav::new(&bearer(), &[]).unwrap();
        assert!(dav.trust_provider("google"));
        let book = format!("{evil}{path}");
        // Kept in the store, it is still not trusted as the caller's.
        let err = run(&dav, &book, &BookState::default(), &HashMap::new())
            .await
            .unwrap_err();
        assert!(matches!(err, CardDavError::Untrusted(_)), "{err:?}");
        let err = dav.address_books(&book).await.unwrap_err();
        assert!(matches!(err, CardDavError::Untrusted(_)), "{err:?}");
        dav.trust_home(&book);
        assert!(!dav.trusts(&book));
        assert!(bodies(&seen).is_empty());
        // The account's own sign-in still trusts the book it kept.
        let dav = CardDav::new(&basic(), &[]).unwrap();
        let _ = run(&dav, &book, &BookState::default(), &HashMap::new()).await;
        assert!(!bodies(&seen).is_empty());
    }

    #[tokio::test]
    async fn a_provider_s_book_is_found_and_synced_with_the_bearer_token() {
        let path = "/carddav/v1/principals/alex@example.com/lists/default/";
        let listing = multistatus(&format!(
            "{}<d:sync-token>t1</d:sync-token>",
            ok(&format!("{path}1.vcf"), "<d:getetag>\"e1\"</d:getetag>"),
        ));
        let fetched = multistatus(&data(
            &format!("{path}1.vcf"),
            "\"e1\"",
            &card("1", "Ada Lovelace", "ada@example.org"),
        ));
        let (base, seen) = server(vec![
            ("PROPFIND", "/.well-known/carddav".into(), 301, path.into()),
            (
                "PROPFIND",
                path.into(),
                207,
                multistatus(&book_at(path, "Address Book")),
            ),
            (
                "REPORT",
                format!("{path}|addressbook-multiget"),
                207,
                fetched,
            ),
            ("REPORT", path.into(), 207, listing),
        ])
        .await;
        let dav = CardDav::new(&bearer(), &[]).unwrap();
        let found = dav
            .discover_only(&format!("{base}/.well-known/carddav"), &base)
            .await
            .unwrap();
        assert_eq!(
            found.books,
            [RemoteBook {
                url: format!("{base}{path}"),
                name: "Address Book".into()
            }]
        );
        // What is kept trusts that origin alone.
        assert_eq!(found.trust, base);
        // A later sync, as the app makes it: a new client trusting the
        // provider's server only.
        let later = CardDav::new(&bearer(), &[]).unwrap();
        later.dav.trust(&Trusted::from_text(&found.trust));
        let (cards, _, state) = run(
            &later,
            &found.books[0].url,
            &BookState::default(),
            &HashMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].card.name, "Ada Lovelace");
        assert_eq!(state.sync_token.as_deref(), Some("t1"));
        let requests = bodies(&seen);
        assert_eq!(requests.len(), 5);
        assert!(requests
            .iter()
            .all(|r| r.contains("authorization: Bearer ya29.test-token")));
    }

    #[tokio::test]
    async fn gmail_with_app_password_skips_carddav_probe() {
        assert!(requires_oauth("alex@gmail.com", None));
        assert!(requires_oauth("alex@googlemail.com", None));
        assert!(requires_oauth(
            "alex@company.example",
            Some("imap.gmail.com")
        ));
        assert!(!requires_oauth(
            "alex@fastmail.com",
            Some("imap.fastmail.com")
        ));

        let basic = Auth::Basic {
            username: "alex@gmail.com".into(),
            password: "app-password-secret".into(),
        };
        let dav = CardDav::new(&basic, &[]).unwrap();
        let err = dav
            .discover("alex@gmail.com", Some("imap.gmail.com"))
            .await
            .unwrap_err();
        assert!(matches!(err, CardDavError::OAuthRequired), "{err:?}");
    }
}
