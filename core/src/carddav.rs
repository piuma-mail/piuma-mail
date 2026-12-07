//! Address books on the person's own CardDAV server (RFC 6352), read to
//! suggest recipients. Read only: Piuma never writes a card.
//!
//! Discovery (RFC 6764): an address as typed; else the servers big
//! providers use (for the email's domain and the mail server's), the mail
//! server and its domain, `https://<domain>/.well-known/carddav`, then DNS
//! SRV `_carddavs._tcp` with its TXT `path=`, kept only when it points
//! into one of those domains. Then `current-user-principal` →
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
//! by the person, a known provider's, those on the email's or the mail
//! server's domain. DNS answers, redirects and hrefs that point elsewhere
//! are not followed with them, and a card is read only from its address
//! book's own server.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use reqwest::StatusCode;
use url::Url;

use crate::contacts::{self, BookState, Card, ContactWrite, RemoteCard, MAX_CARD};
pub use crate::dav::Auth;
use crate::dav::{
    child, children, ensure_slash, escape, href_in, join, last_segment, ok_prop, parse, text_of,
    Answer, Dav, DavError, DAV,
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
    #[error("unexpected answer: {0}")]
    Protocol(String),
    /// Writing what was read failed on this device.
    #[error("can't keep the contacts: {0}")]
    Store(String),
}

pub type Result<T> = std::result::Result<T, CardDavError>;

impl From<DavError> for CardDavError {
    fn from(e: DavError) -> Self {
        match e {
            DavError::WrongPassword => Self::WrongPassword,
            DavError::Connect { url, detail } => Self::Connect { url, detail },
            DavError::Certificate(r) => Self::Certificate(r),
            DavError::Protocol(m) => Self::Protocol(m),
            DavError::Untrusted(url) => {
                Self::Protocol(format!("{url} is not on a server trusted with the sign-in"))
            }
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
}

/// What one sync of an address book did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Synced {
    /// Cards read anew (added or changed).
    pub fetched: usize,
    pub removed: usize,
}

/// The domain of an email address (or the address itself, lowercase).
fn domain_of(address: &str) -> String {
    address
        .trim()
        .rsplit_once('@')
        .map_or(address.trim(), |(_, d)| d)
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

/// A known provider's CardDAV server for a domain, and the domain its
/// servers live on (iCloud answers from `pNN-contacts.icloud.com`).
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

/// Where to start looking for an address, before DNS: a URL as it is
/// (and nothing else), the server of a known provider, then the domain's
/// well-known address.
pub fn starts(address: &str) -> Vec<String> {
    let address = address.trim();
    if address.starts_with("https://") || address.starts_with("http://") {
        return vec![address.to_owned()];
    }
    let domain = domain_of(address);
    if domain.is_empty() {
        return vec![];
    }
    match provider(&domain) {
        Some((url, _)) => vec![url.to_owned()],
        None => vec![format!("https://{domain}/.well-known/carddav")],
    }
}

/// A place to look for address books.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Start {
    url: String,
    /// A known provider's server or the address typed by the person: a
    /// refused sign-in there means the password is wrong. Elsewhere it
    /// may only be a server that is not this account's, and the search
    /// goes on.
    sure: bool,
}

/// Where discovery looks, in order, and the domains whose https servers
/// may get the sign-in on the way.
#[derive(Debug, Default, PartialEq, Eq)]
struct Plan {
    starts: Vec<Start>,
    domains: Vec<String>,
}

/// The plan for an address: a URL typed by the person alone (trusted by
/// its origin); else the known providers of the email's domain and of the
/// mail server's, the mail server and its domain, then the email domain's
/// well-known address, then what DNS says (`srv`, by domain), kept only
/// when it points into the email's or the mail server's domain.
fn plan(address: &str, mail_host: Option<&str>, srv: &HashMap<String, Vec<String>>) -> Plan {
    let address = address.trim();
    let mut plan = Plan::default();
    let add = |plan: &mut Plan, url: String, sure: bool| {
        if !plan.starts.iter().any(|s| s.url == url) {
            plan.starts.push(Start { url, sure });
        }
    };
    if address.contains("://") {
        add(&mut plan, address.to_owned(), true);
        return plan;
    }
    let domain = domain_of(address);
    if domain.is_empty() {
        return plan;
    }
    let host = mail_host
        .map(|h| h.trim().trim_end_matches('.').to_ascii_lowercase())
        .filter(|h| !h.is_empty());
    let other = host
        .as_deref()
        .map(crate::pictures::organizational)
        .filter(|o| !o.is_empty() && *o != domain);
    plan.domains.push(domain.clone());
    plan.domains.extend(other.clone());
    for d in [Some(&domain), other.as_ref()].into_iter().flatten() {
        if let Some((url, home)) = provider(d) {
            add(&mut plan, url.to_owned(), true);
            if !plan.domains.iter().any(|d| d == home) {
                plan.domains.push(home.to_owned());
            }
        }
    }
    if let Some(other) = &other {
        if provider(other).is_none() {
            if let Some(host) = host.as_deref().filter(|h| h != other) {
                add(
                    &mut plan,
                    format!("https://{host}/.well-known/carddav"),
                    false,
                );
            }
            add(
                &mut plan,
                format!("https://{other}/.well-known/carddav"),
                false,
            );
        }
    }
    if provider(&domain).is_none() {
        add(
            &mut plan,
            format!("https://{domain}/.well-known/carddav"),
            false,
        );
    }
    // DNS without DNSSEC can be forged: its answer counts only inside the
    // domains already trusted.
    let inside = [Some(&domain), other.as_ref()];
    for d in inside.into_iter().flatten() {
        for url in srv.get(d).into_iter().flatten() {
            let host = Url::parse(url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned));
            let trusted =
                host.is_some_and(|h| inside.iter().flatten().any(|d| crate::dav::within(&h, d)));
            if trusted {
                add(&mut plan, url.clone(), false);
            }
        }
    }
    plan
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
        })
    }

    /// Finds the address books of an email address, or at a URL typed by
    /// the person. `mail_host` is the account's IMAP (or JMAP) server:
    /// its provider and domain are tried before the email domain's own
    /// servers. The sign-in only goes to the servers of [`plan`]: an
    /// answer pointing elsewhere is not followed with it.
    pub async fn discover(&self, address: &str, mail_host: Option<&str>) -> Result<Found> {
        let address = address.trim();
        let mut srv = HashMap::new();
        if !address.contains("://") {
            let domain = domain_of(address);
            let other = mail_host
                .map(|h| crate::pictures::organizational(&h.trim().to_ascii_lowercase()))
                .filter(|o| !o.is_empty() && *o != domain);
            for d in [Some(domain), other].into_iter().flatten() {
                if !d.is_empty() {
                    let found = dns_starts(&d).await;
                    srv.insert(d, found);
                }
            }
        }
        let plan = plan(address, mail_host, &srv);
        for domain in &plan.domains {
            self.dav.trust_domain(domain);
        }
        for start in &plan.starts {
            if secure(&start.url) {
                self.dav.trust_origin(&start.url);
            }
        }
        self.discover_among(address, &plan.starts).await
    }

    async fn discover_among(&self, address: &str, starts: &[Start]) -> Result<Found> {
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
            let books = self.books_at(&at, "0").await?;
            if !books.is_empty() {
                return Ok(Found { home: at, books });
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
        let books = self.books_at(&home, "1").await?;
        if books.is_empty() {
            return Err(CardDavError::NotFound(start.to_owned()));
        }
        Ok(Found { home, books })
    }

    /// The address books in an address book home. `home` is trusted as
    /// the caller's: one [`Self::discover`] found.
    pub async fn address_books(&self, home: &str) -> Result<Vec<RemoteBook>> {
        if secure(home) {
            self.dav.trust_origin(home);
        }
        self.books_at(home, "1").await
    }

    async fn books_at(&self, url: &str, depth: &str) -> Result<Vec<RemoteBook>> {
        let answer = self
            .propfind(
                url,
                depth,
                r#"<d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:displayname/></d:prop></d:propfind>"#,
            )
            .await?;
        let doc = parse(&answer.body)?;
        let mut out = Vec::new();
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
            // never be read.
            if !secure(&url) || !self.dav.allows(&url) {
                continue;
            }
            let name = text_of(prop, DAV, "displayname").unwrap_or_else(|| last_segment(&url));
            if !out.iter().any(|b: &RemoteBook| b.url == url) {
                out.push(RemoteBook { url, name });
            }
        }
        Ok(out)
    }

    /// Brings the copy of an address book up to date. `known` is what the
    /// device holds (href → etag); `write` keeps what changed, in the
    /// order of [`ContactWrite`], and is called between requests, never
    /// across one, so it may take the store's lock each time. `book` is
    /// trusted as the caller's (one [`Self::discover`] found); the cards
    /// read are only those on its server.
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
        if !secure(&book) {
            return Err(CardDavError::Insecure(book));
        }
        self.dav.trust_origin(&book);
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
            let answer = self.dav.send("REPORT", book, Some("0"), &body).await?;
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
                if !on_server(&origin, &url) {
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
                || !on_server(&origin, &url)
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
        let answer = self.dav.send("REPORT", book, Some("1"), &body).await?;
        match answer.status {
            StatusCode::MULTI_STATUS => {}
            // No multiget here.
            StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED => {
                return self.fetch_each(wanted).await
            }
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

    /// A PROPFIND that must succeed.
    async fn propfind(&self, url: &str, depth: &str, body: &str) -> Result<Answer> {
        if !secure(url) {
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
}

/// Whether an address may carry the sign-in: https only (plain http to
/// this computer when a test build asks, see
/// `jmap::allow_loopback_http_for_tests`). This module's own unit tests
/// talk to their scripted server on 127.0.0.1 without touching the switch
/// other tests rely on.
fn secure(url: &str) -> bool {
    #[cfg(test)]
    if url::Url::parse(url).is_ok_and(|u| u.scheme() == "http" && crate::jmap::is_loopback(&u)) {
        return true;
    }
    crate::jmap::credentials_may_go_to(url)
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
        assert_eq!(p.domains, ["example.com", "fastmail.com"]);
        // A mail server of its own: it and its domain before the email's.
        let p = plan(
            "alex@example.com",
            Some("mail.example.net"),
            &HashMap::new(),
        );
        assert_eq!(
            p.starts,
            [
                start("https://mail.example.net/.well-known/carddav", false),
                start("https://example.net/.well-known/carddav", false),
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
        assert_eq!(p.domains, ["gmail.com", "www.googleapis.com"]);
        // A typed address alone, trusted by its origin only.
        let p = plan(
            " https://dav.example.org/b/ ",
            Some("imap.example.com"),
            &srv,
        );
        assert_eq!(p.starts, [start("https://dav.example.org/b/", true)]);
        assert!(p.domains.is_empty());
        assert_eq!(plan("", None, &srv), Plan::default());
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
        assert!(
            matches!(&err, CardDavError::Protocol(m) if m.contains("not on a server trusted")),
            "{err:?}"
        );
        assert!(other_seen.lock().unwrap().is_empty());
        // A redirect there: followed without the sign-in, and the
        // principal it names there is not asked for at all.
        let err = dav
            .discover(&format!("{base}/.well-known/carddav"), None)
            .await
            .unwrap_err();
        assert!(matches!(err, CardDavError::Protocol(_)), "{err:?}");
        let asked = other_seen.lock().unwrap().clone();
        assert_eq!(asked.len(), 1);
        assert!(asked[0].starts_with("PROPFIND /dav/"));
        assert!(!asked[0].to_ascii_lowercase().contains("authorization:"));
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
}
