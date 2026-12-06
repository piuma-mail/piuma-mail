//! Address books on the person's own CardDAV server (RFC 6352), read to
//! suggest recipients. Read only: Piuma never writes a card.
//!
//! Discovery (RFC 6764): an address as typed, the servers big providers
//! use, `https://<domain>/.well-known/carddav`, DNS SRV
//! `_carddavs._tcp.<domain>` with its TXT `path=`, then the same for the
//! mail server's domain. Then `current-user-principal` →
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
//! access token ([`Auth::Bearer`]); credentials go only over https.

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

/// Where to start looking for an address, before DNS: a URL as it is
/// (and nothing else), the server of a known provider, then the domain's
/// well-known address.
pub fn starts(address: &str) -> Vec<String> {
    let address = address.trim();
    if address.starts_with("https://") || address.starts_with("http://") {
        return vec![address.to_owned()];
    }
    let domain = domain_of(address);
    let known = match domain.as_str() {
        "" => return vec![],
        "icloud.com" | "me.com" | "mac.com" => Some("https://contacts.icloud.com/"),
        "fastmail.com" | "fastmail.fm" | "messagingengine.com" => {
            Some("https://carddav.fastmail.com/")
        }
        "mailbox.org" => Some("https://dav.mailbox.org/"),
        "gmx.net" | "gmx.de" | "gmx.at" | "gmx.ch" | "gmx.com" => Some("https://carddav.gmx.net/"),
        "web.de" => Some("https://carddav.web.de/"),
        // Google takes only OAuth (Auth::Bearer with the CardDAV scope).
        "gmail.com" | "googlemail.com" => Some("https://www.googleapis.com/.well-known/carddav"),
        _ => None,
    };
    match known {
        Some(url) => vec![url.to_owned()],
        None => vec![format!("https://{domain}/.well-known/carddav")],
    }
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

/// What a WebDAV sync reported.
struct Delta {
    /// Cards there now (all of them on a full listing), with their etags;
    /// an empty etag when the server gave none.
    present: Vec<(String, String)>,
    removed: Vec<String>,
    token: Option<String>,
    /// Lists every card: those not in it are gone.
    full: bool,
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
    /// the person. `mail_host` is the account's IMAP (or JMAP) server,
    /// whose domain is tried last.
    pub async fn discover(&self, address: &str, mail_host: Option<&str>) -> Result<Found> {
        let address = address.trim();
        let mut tried: HashSet<String> = HashSet::new();
        let mut last = CardDavError::NotFound(address.to_owned());
        let manual = address.contains("://");
        let domain = domain_of(address);
        let mut rounds: Vec<Vec<String>> = vec![starts(address)];
        if !manual && !domain.is_empty() {
            rounds.push(dns_starts(&domain).await);
            if let Some(host) = mail_host {
                let other = crate::pictures::organizational(&host.to_ascii_lowercase());
                if !other.is_empty() && other != domain {
                    rounds.push(starts(&other));
                    rounds.push(dns_starts(&other).await);
                }
            }
        }
        for start in rounds.into_iter().flatten() {
            if !tried.insert(start.clone()) {
                continue;
            }
            match self.discover_from(&start).await {
                Ok(found) => return Ok(found),
                Err(e @ (CardDavError::WrongPassword | CardDavError::Insecure(_))) => {
                    return Err(e)
                }
                Err(e) => last = e,
            }
        }
        Err(last)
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

    /// The address books in an address book home.
    pub async fn address_books(&self, home: &str) -> Result<Vec<RemoteBook>> {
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
    /// across one, so it may take the store's lock each time.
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
                    removed: Vec::new(),
                    token: None,
                    full: true,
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
            let present: HashSet<&str> = delta.present.iter().map(|(h, _)| h.as_str()).collect();
            removed.extend(
                known
                    .keys()
                    .filter(|h| !present.contains(h.as_str()))
                    .cloned(),
            );
        }
        removed.retain(|h| known.contains_key(h));
        removed.sort();
        removed.dedup();
        let mut fetch: Vec<(String, String)> = delta
            .present
            .into_iter()
            .filter(|(h, etag)| etag.is_empty() || known.get(h) != Some(etag))
            .collect();
        fetch.sort();
        fetch.dedup_by(|a, b| a.0 == b.0);
        let mut synced = Synced::default();
        for chunk in fetch.chunks(BATCH) {
            let cards = self.fetch(&book, chunk).await?;
            synced.fetched += cards.len();
            if !cards.is_empty() {
                write(ContactWrite::Cards(&cards)).map_err(CardDavError::Store)?;
            }
        }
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
    /// the server can't sync this way. A token the server no longer
    /// knows starts again from nothing.
    async fn sync_collection(&self, book: &str, token: Option<&str>) -> Result<Option<Delta>> {
        let mut token = token.map(str::to_owned);
        let mut full = token.is_none();
        let mut delta = Delta {
            present: Vec::new(),
            removed: Vec::new(),
            token: None,
            full,
        };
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
                    delta = Delta {
                        present: Vec::new(),
                        removed: Vec::new(),
                        token: None,
                        full,
                    };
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
                    if delta.present.is_empty() && delta.removed.is_empty() =>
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
                let status = child(response, DAV, "status")
                    .and_then(|s| s.text())
                    .unwrap_or("");
                if ensure_slash(&url) == ensure_slash(book) || url.ends_with('/') {
                    truncated |= status.contains(" 507");
                    continue;
                }
                if status.contains(" 404") {
                    delta.removed.push(url);
                    continue;
                }
                let etag = ok_prop(response)
                    .and_then(|p| text_of(p, DAV, "getetag"))
                    .unwrap_or_default();
                delta.present.push((url, etag));
            }
            let next = child(doc.root_element(), DAV, "sync-token")
                .and_then(|t| t.text())
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_owned);
            delta.token = next.clone();
            delta.full = full;
            if !truncated || next.is_none() || next == token {
                return Ok(Some(delta));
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
            if collection || url.ends_with('/') || ensure_slash(&url) == ensure_slash(book) {
                continue;
            }
            out.push((url, text_of(prop, DAV, "getetag").unwrap_or_default()));
        }
        Ok(out)
    }

    /// The cards at these addresses: one multiget, or one GET each when
    /// the server has no multiget. A card the server no longer has is
    /// left out.
    async fn fetch(&self, book: &str, wanted: &[(String, String)]) -> Result<Vec<RemoteCard>> {
        let hrefs: String = wanted
            .iter()
            .map(|(url, _)| {
                let path = Url::parse(url).map_or_else(|_| url.clone(), |u| u.path().to_owned());
                format!("<d:href>{}</d:href>", escape(&path))
            })
            .collect();
        let body = format!(
            r#"<c:addressbook-multiget xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav"><d:prop><d:getetag/><c:address-data/></d:prop>{hrefs}</c:addressbook-multiget>"#
        );
        let answer = self.dav.send("REPORT", book, Some("1"), &body).await?;
        if answer.status != StatusCode::MULTI_STATUS {
            return self.fetch_each(wanted).await;
        }
        let listed: HashMap<&str, &str> = wanted
            .iter()
            .map(|(h, e)| (h.as_str(), e.as_str()))
            .collect();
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
            let Some(data) = child(prop, CARDDAV, "address-data") else {
                continue;
            };
            let text = data.text().unwrap_or_default();
            let etag = text_of(prop, DAV, "getetag")
                .or_else(|| listed.get(url.as_str()).map(|e| e.to_string()))
                .unwrap_or_default();
            out.push(remote_card(url, etag, text));
        }
        Ok(out)
    }

    async fn fetch_each(&self, wanted: &[(String, String)]) -> Result<Vec<RemoteCard>> {
        let mut out = Vec::new();
        for (url, listed) in wanted {
            let Answer {
                status, etag, body, ..
            } = self.dav.send("GET", url, None, "").await?;
            match status {
                StatusCode::OK => {
                    let etag = etag.unwrap_or_else(|| listed.clone());
                    out.push(remote_card(url.clone(), etag, &body));
                }
                StatusCode::NOT_FOUND | StatusCode::GONE => {}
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
                    ContactWrite::Removed(_) => Ok(()),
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
}
