//! Microsoft (Outlook.com, Microsoft 365) contacts, read from Microsoft
//! Graph with the account's OAuth token for `Contacts.Read`, to suggest
//! recipients. Read only: Piuma never writes a contact. Microsoft has no
//! CardDAV server.
//!
//! The address books are the default contacts folder (`/me/contacts`)
//! and the folders in it (`/me/contactFolders`). Each is read with a
//! delta query (`/me/contactFolders/{id}/contacts/delta`, the default
//! folder under the id its contacts give): the first time every contact, then
//! what changed since, from the `@odata.deltaLink` kept as the book's
//! sync token. Pages follow `@odata.nextLink`. A delta link Graph no
//! longer knows (410) starts again from nothing. A contact's photo, when
//! it has one and an email address, is read with it and kept as a
//! thumbnail.
//!
//! The token goes to `https://graph.microsoft.com` alone, under
//! `/v1.0/me/`: a next or delta link anywhere else is refused before any
//! request, and a redirect is never followed. Answers are capped
//! ([`MAX_PAGE`], `contacts::MAX_PHOTO`), and a busy Graph (429, 503) is
//! waited for as its `Retry-After` says, a few times at most.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use reqwest::StatusCode;
use serde::Deserialize;
use url::Url;
use zeroize::Zeroizing;

use crate::carddav::{Books, CardDavError, RemoteBook, Result, Synced};
use crate::contacts::{self, BookState, Card, CardEmail, ContactWrite, RemoteCard, MAX_PHOTO};

/// Microsoft Graph, where the token may go.
const GRAPH: &str = "https://graph.microsoft.com";
/// Every request is under this path: the signed-in person's own data.
const ME: &str = "/v1.0/me/";
/// The fields read of a contact.
const SELECT: &str = "displayName,givenName,surname,nickName,companyName,emailAddresses,changeKey";
/// The most one answer (a page of contacts, of folders) may weigh.
pub const MAX_PAGE: usize = 4 * 1024 * 1024;
/// How many pages one sync (or one listing of folders) may take.
const PAGES: usize = 5_000;
/// The most contacts one sync may name: more is refused rather than read
/// into memory.
#[doc(hidden)]
pub const MAX_ENTRIES: usize = if cfg!(any(test, feature = "test-support")) {
    1_000
} else {
    200_000
};
/// The most folders kept.
const MAX_FOLDERS: usize = 500;
/// The longest a text field is kept, in bytes.
const MAX_TEXT: usize = 1024;
/// The most email addresses kept of one contact.
const MAX_EMAILS: usize = 50;
/// How often a busy Graph (429, 503) is waited for before giving up.
const RETRIES: usize = 3;
/// The longest one wait for a busy Graph, whatever it asks.
const LONGEST_WAIT: Duration = Duration::from_secs(60);

/// Whether a provider's contacts are read from Graph
/// (`oauth::Provider::id`).
pub fn serves(provider: &str) -> bool {
    provider == "microsoft"
}

/// Graph's origin: `https://graph.microsoft.com`, or a test server.
pub fn origin() -> &'static str {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(origin) = *test_origin().lock().expect("not poisoned") {
        return origin;
    }
    GRAPH
}

#[cfg(any(test, feature = "test-support"))]
fn test_origin() -> &'static std::sync::Mutex<Option<&'static str>> {
    static ORIGIN: std::sync::Mutex<Option<&'static str>> = std::sync::Mutex::new(None);
    &ORIGIN
}

/// Tests only: Graph is `origin` (a test server on this computer, with
/// `jmap::allow_loopback_http_for_tests`) for the rest of the run.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn serve_graph_for_tests(origin: &str) {
    let origin: &'static str = Box::leak(origin.trim_end_matches('/').to_owned().into_boxed_str());
    *test_origin().lock().expect("not poisoned") = Some(origin);
}

/// The default contacts folder.
pub fn default_book() -> String {
    format!("{}{ME}contacts", origin())
}

/// Where the folders are listed: the address books' home.
pub fn home() -> String {
    format!("{}{ME}contactFolders", origin())
}

/// Reads contacts from Graph with an access token.
pub struct Graph {
    http: reqwest::Client,
    authorization: Zeroizing<String>,
    refused: crate::tls::Refusals,
}

/// One contact in a delta page.
#[derive(Deserialize)]
struct Contact {
    id: String,
    #[serde(rename = "@removed")]
    removed: Option<serde_json::Value>,
    #[serde(rename = "changeKey")]
    change_key: Option<String>,
    #[serde(rename = "displayName")]
    display_name: Option<String>,
    #[serde(rename = "givenName")]
    given_name: Option<String>,
    surname: Option<String>,
    #[serde(rename = "nickName")]
    nick_name: Option<String>,
    #[serde(rename = "companyName")]
    company_name: Option<String>,
    #[serde(rename = "emailAddresses")]
    email_addresses: Option<Vec<Email>>,
}

#[derive(Deserialize)]
struct Email {
    address: Option<String>,
}

/// A page of a collection.
#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    value: Vec<serde_json::Value>,
    #[serde(rename = "@odata.nextLink")]
    next: Option<String>,
    #[serde(rename = "@odata.deltaLink")]
    delta: Option<String>,
}

#[derive(Deserialize)]
struct Folder {
    id: String,
    #[serde(rename = "displayName")]
    display_name: Option<String>,
}

/// A text field as kept: trimmed, at most [`MAX_TEXT`] bytes.
fn text(s: Option<&str>) -> String {
    let s = s.unwrap_or("").trim();
    let mut end = s.len().min(MAX_TEXT);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

/// A contact as a card. Graph's first address is the one it shows first:
/// the card's preferred one.
fn card_of(c: &Contact) -> Card {
    let mut seen = HashSet::new();
    let emails: Vec<CardEmail> = c
        .email_addresses
        .iter()
        .flatten()
        .filter_map(|e| crate::vcard::address(e.address.as_deref()?))
        .filter(|e| seen.insert(e.clone()))
        .take(MAX_EMAILS)
        .enumerate()
        .map(|(i, email)| CardEmail {
            email,
            label: String::new(),
            pref: i == 0,
        })
        .collect();
    let org = text(c.company_name.as_deref());
    let parts = [text(c.given_name.as_deref()), text(c.surname.as_deref())]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let name = [
        text(c.display_name.as_deref()),
        parts,
        text(c.nick_name.as_deref()),
        org.clone(),
        emails.first().map(|e| e.email.clone()).unwrap_or_default(),
    ]
    .into_iter()
    .find(|n| !n.is_empty())
    .unwrap_or_default();
    Card {
        uid: Some(c.id.clone()),
        name,
        org,
        emails,
        photo: None,
        group: false,
    }
}

/// What a delta said of a contact: the last page that names it wins.
enum Listed {
    Present,
    Removed,
}

impl Graph {
    /// Signs in with an access token for `Contacts.Read`.
    pub fn new(token: &str) -> Result<Self> {
        let (http, refused) = crate::tls::http_client_pinned(&[]);
        let http = http
            .timeout(Duration::from_secs(30))
            // Never followed: the token stays on Graph.
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("PiumaMail/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| CardDavError::Protocol(e.to_string()))?;
        Ok(Self {
            http,
            authorization: Zeroizing::new(format!("Bearer {token}")),
            refused,
        })
    }

    /// Whether a request to `url` may carry the token: https on Graph's
    /// own origin, under `/v1.0/me/`.
    pub fn trusts(&self, url: &str) -> bool {
        trusted(url)
    }

    /// The address books: the default contacts folder and the folders in
    /// it (their own folders inside are not read).
    pub async fn books(&self) -> Result<Books> {
        let mut books = vec![RemoteBook {
            url: default_book(),
            name: "Contacts".into(),
        }];
        // Read as `/me/contacts`: never twice, should the listing name it.
        let default = self.default_folder().await?;
        let mut next = Some(format!("{}?$select=id,displayName&$top=100", home()));
        let mut pages = 0;
        'pages: while let Some(url) = next.take() {
            pages += 1;
            if pages > PAGES {
                return Err(CardDavError::Protocol(format!(
                    "{} kept asking for more than {PAGES} pages",
                    home()
                )));
            }
            let page: Page = self.page(&url).await?;
            for value in page.value {
                let Ok(folder) = serde_json::from_value::<Folder>(value) else {
                    continue;
                };
                if folder.id.is_empty()
                    || folder.id.len() > MAX_TEXT
                    || default.as_deref() == Some(folder.id.as_str())
                {
                    continue;
                }
                let Some(url) = folder_book(&folder.id) else {
                    continue;
                };
                // Enough: no page more is asked for.
                if books.len() > MAX_FOLDERS {
                    break 'pages;
                }
                if !books.iter().any(|b| b.url == url) {
                    let name = text(folder.display_name.as_deref());
                    books.push(RemoteBook {
                        url,
                        name: if name.is_empty() {
                            "Contacts".into()
                        } else {
                            name
                        },
                    });
                }
            }
            next = page.next;
        }
        Ok(Books {
            books,
            untrusted: Vec::new(),
        })
    }

    /// Brings the copy of an address book (a contacts folder) up to date.
    /// `known` is what the device holds (contact id → change key);
    /// `write` keeps what changed, in the order of [`ContactWrite`], and
    /// is called between requests, never across one. A book that isn't
    /// Graph's is refused (Untrusted) before any request.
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
        if !trusted(book) {
            return Err(CardDavError::Untrusted(book.to_owned()));
        }
        // A delta link kept is followed only on Graph, as any other.
        let kept = state.sync_token.clone().filter(|t| trusted(t));
        let mut full = kept.is_none();
        // None: the default folder is empty, nothing to read.
        let mut next = match kept {
            Some(link) => Some(link),
            None => self.delta_start(book).await?,
        };
        let mut listed: HashMap<String, Listed> = HashMap::new();
        // Contacts this sync wrote: they are on the device too, so a
        // removal or a full listing that leaves them out takes them away.
        let mut written: HashSet<String> = HashSet::new();
        let mut synced = Synced::default();
        let mut pages = 0;
        let delta = loop {
            let Some(url) = next.take() else {
                break None;
            };
            pages += 1;
            if pages > PAGES {
                return Err(CardDavError::Protocol(format!(
                    "{book} kept asking for more than {PAGES} pages"
                )));
            }
            let page: Page = match self.page(&url).await {
                Ok(page) => page,
                // Graph no longer knows the delta link: everything again.
                Err(CardDavError::Status { status: 410, .. }) if !full => {
                    full = true;
                    next = self.delta_start(book).await?;
                    listed.clear();
                    pages = 0;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let mut cards = Vec::new();
            for value in page.value {
                let Ok(contact) = serde_json::from_value::<Contact>(value) else {
                    continue;
                };
                if contact.id.is_empty() || contact.id.len() > MAX_TEXT {
                    continue;
                }
                let removed = contact.removed.is_some();
                let id = contact.id.clone();
                listed.insert(
                    id.clone(),
                    if removed {
                        Listed::Removed
                    } else {
                        Listed::Present
                    },
                );
                if listed.len() > MAX_ENTRIES {
                    return Err(CardDavError::Protocol(format!(
                        "{book} lists more than {MAX_ENTRIES} contacts"
                    )));
                }
                if removed {
                    continue;
                }
                let etag = text(contact.change_key.as_deref());
                let changed = etag.is_empty() || known.get(&id) != Some(&etag);
                if changed {
                    cards.push((contact, etag));
                }
            }
            if !cards.is_empty() {
                write(ContactWrite::Planned(cards.len())).map_err(CardDavError::Store)?;
                let mut out = Vec::with_capacity(cards.len());
                for (contact, etag) in cards {
                    let mut card = card_of(&contact);
                    if !card.emails.is_empty() {
                        card.photo = self
                            .photo(book, &contact.id)
                            .await?
                            .and_then(|p| contacts::thumbnail(&p));
                    }
                    out.push(RemoteCard {
                        href: contact.id,
                        etag,
                        card,
                    });
                }
                synced.fetched += out.len();
                write(ContactWrite::Cards(&out)).map_err(CardDavError::Store)?;
                written.extend(out.into_iter().map(|c| c.href));
            }
            match (page.next, page.delta) {
                (Some(link), _) => {
                    if !trusted(&link) {
                        return Err(CardDavError::Untrusted(shown(&link)));
                    }
                    next = Some(link);
                }
                (None, Some(link)) => {
                    if !trusted(&link) {
                        return Err(CardDavError::Untrusted(shown(&link)));
                    }
                    break Some(link);
                }
                (None, None) => {
                    return Err(CardDavError::Protocol(format!(
                        "{book} gave neither a next nor a delta link"
                    )))
                }
            }
        };
        let mut removed: Vec<String> = listed
            .iter()
            .filter(|(_, s)| matches!(s, Listed::Removed))
            .map(|(id, _)| id.clone())
            .collect();
        // What the device holds: what it had, and what this sync wrote.
        let held = |id: &String| known.contains_key(id) || written.contains(id);
        if full {
            // Everything was listed: what isn't is gone, also a contact
            // written before Graph forgot the delta link and started over.
            removed.extend(
                known
                    .keys()
                    .chain(written.iter())
                    .filter(|id| !listed.contains_key(*id))
                    .cloned(),
            );
        }
        removed.retain(|id| held(id));
        removed.sort();
        removed.dedup();
        if !removed.is_empty() {
            synced.removed = removed.len();
            write(ContactWrite::Removed(&removed)).map_err(CardDavError::Store)?;
        }
        let next = BookState {
            sync_token: delta,
            ctag: None,
        };
        write(ContactWrite::Done(&next)).map_err(CardDavError::Store)?;
        Ok(synced)
    }

    /// Where a delta of `book` starts from nothing: its folder's
    /// `…/contacts/delta`. Graph tracks changes of a folder by its id
    /// alone, so the default folder is read under its own id (None when
    /// it holds no contact, so nothing to read).
    async fn delta_start(&self, book: &str) -> Result<Option<String>> {
        let folder = if same_book(book, &default_book()) {
            let Some(id) = self.default_folder().await? else {
                return Ok(None);
            };
            // An id that can't name a folder is not an empty folder:
            // what the device holds stays.
            folder_book(&id).ok_or_else(|| {
                CardDavError::Protocol("the default contacts folder has an odd id".into())
            })?
        } else {
            book.trim_end_matches('/').to_owned()
        };
        Ok(Some(format!("{folder}/delta?$select={SELECT}")))
    }

    /// The default contacts folder's id, as its contacts name it
    /// (`parentFolderId`): Graph has no other way to it. None only when
    /// it holds no contact (an empty page with no next one); a contact that doesn't name a usable folder
    /// is an error, never an empty folder (that would remove everything).
    async fn default_folder(&self) -> Result<Option<String>> {
        let url = format!("{}?$top=1&$select=parentFolderId", default_book());
        let page: Page = self.page(&url).await?;
        // An empty page that points at another isn't an empty folder.
        if page.value.is_empty() && page.next.is_none() {
            return Ok(None);
        }
        page.value
            .iter()
            .find_map(|c| c.get("parentFolderId")?.as_str())
            .filter(|id| segment(id))
            .map(|id| Some(id.to_owned()))
            .ok_or_else(|| {
                CardDavError::Protocol(
                    "the default contacts folder's contacts don't name it".into(),
                )
            })
    }

    /// A page of JSON from Graph.
    async fn page<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T> {
        let (status, body) = self.get(url, MAX_PAGE, Answer::Json).await?;
        match status {
            s if s.is_success() => serde_json::from_slice(&body)
                .map_err(|e| CardDavError::Protocol(format!("{}: {e}", shown(url)))),
            // The token refused, or not good for this: renewed once by
            // the caller.
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(CardDavError::WrongPassword),
            StatusCode::NOT_FOUND => Err(CardDavError::NotFound(shown(url))),
            s => Err(CardDavError::Status {
                url: shown(url),
                status: s.as_u16(),
            }),
        }
    }

    /// A contact's photo, as it came; None when it has none, or one too
    /// large or that can't be read (a contact is kept without it).
    async fn photo(&self, book: &str, id: &str) -> Result<Option<Vec<u8>>> {
        let Some(url) = photo_url(book, id) else {
            return Ok(None);
        };
        match self.get(&url, MAX_PHOTO, Answer::Photo).await {
            Ok((StatusCode::OK, bytes)) if !bytes.is_empty() => Ok(Some(bytes)),
            Ok((StatusCode::UNAUTHORIZED, _)) => Err(CardDavError::WrongPassword),
            Ok(_) => Ok(None),
            // Too large: kept without it.
            Err(CardDavError::Protocol(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// A GET signed with the token, on Graph only, waiting for a busy
    /// Graph as it asks. The answer's body is at most `cap` bytes.
    async fn get(&self, url: &str, cap: usize, answer: Answer) -> Result<(StatusCode, Vec<u8>)> {
        if !trusted(url) {
            return Err(CardDavError::Untrusted(shown(url)));
        }
        let mut tries = 0;
        loop {
            let request = self
                .http
                .get(url)
                .header(reqwest::header::AUTHORIZATION, self.authorization.as_str());
            let request = match answer {
                Answer::Json => request
                    .header(reqwest::header::ACCEPT, "application/json")
                    .header("Prefer", "odata.maxpagesize=100"),
                // The photo's own bytes, whatever their type: asking for
                // JSON there is refused (406).
                Answer::Photo => request.header(reqwest::header::ACCEPT, "image/*"),
            };
            let mut response = request.send().await.map_err(|e| self.failed(url, e))?;
            let status = response.status();
            if status.is_redirection() {
                // Not followed: wherever it points, the token stays.
                let to = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|l| l.to_str().ok())
                    .unwrap_or(url);
                return Err(CardDavError::Untrusted(shown(to)));
            }
            if matches!(
                status,
                StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
            ) && tries < RETRIES
            {
                tries += 1;
                tokio::time::sleep(retry_after(response.headers())).await;
                continue;
            }
            if response.content_length().is_some_and(|n| n > cap as u64) {
                return Err(CardDavError::Protocol(format!(
                    "the answer from {} is larger than {cap} bytes",
                    shown(url)
                )));
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|e| self.failed(url, e))? {
                if bytes.len() + chunk.len() > cap {
                    return Err(CardDavError::Protocol(format!(
                        "the answer from {} is larger than {cap} bytes",
                        shown(url)
                    )));
                }
                bytes.extend_from_slice(&chunk);
            }
            return Ok((status, bytes));
        }
    }

    fn failed(&self, url: &str, e: reqwest::Error) -> CardDavError {
        match self.refused.take() {
            Some(r) => CardDavError::Certificate(Box::new(r)),
            None => CardDavError::Connect {
                url: shown(url),
                detail: e.without_url().to_string(),
            },
        }
    }
}

/// What a GET asks Graph for.
#[derive(Clone, Copy)]
enum Answer {
    /// A page of JSON.
    Json,
    /// A photo's bytes.
    Photo,
}

/// A URL as errors (and so the log) say it: without its query, where
/// Graph keeps its skip and delta tokens.
fn shown(url: &str) -> String {
    match Url::parse(url) {
        Ok(mut u) => {
            u.set_query(None);
            u.set_fragment(None);
            u.into()
        }
        Err(_) => url.split(['?', '#']).next().unwrap_or("").to_owned(),
    }
}

/// How long a busy Graph asks to wait: its `Retry-After` in seconds, at
/// most [`LONGEST_WAIT`]; a few seconds when it doesn't say.
fn retry_after(headers: &reqwest::header::HeaderMap) -> Duration {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map_or(Duration::from_secs(5), Duration::from_secs)
        .min(LONGEST_WAIT)
}

/// Whether `url` is on Graph, under the signed-in person's own path.
fn trusted(url: &str) -> bool {
    let (Ok(u), Ok(graph)) = (Url::parse(url), Url::parse(origin())) else {
        return false;
    };
    u.origin() == graph.origin()
        && crate::jmap::credentials_may_go_to(url)
        && u.username().is_empty()
        && u.password().is_none()
        && u.path().starts_with(ME)
        && !u.path().split('/').any(|s| s == ".." || s == ".")
}

/// Whether two addresses name the same address book.
fn same_book(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

/// Whether an id may stand as one path segment.
fn segment(id: &str) -> bool {
    !id.is_empty() && id != "." && id != ".." && id.len() <= MAX_TEXT
}

/// The address book of a folder, its id in one path segment.
fn folder_book(id: &str) -> Option<String> {
    if !segment(id) {
        return None;
    }
    let mut url = Url::parse(&home()).ok()?;
    url.path_segments_mut().ok()?.push(id).push("contacts");
    Some(url.into())
}

/// A contact's photo, under its address book.
fn photo_url(book: &str, id: &str) -> Option<String> {
    if !segment(id) {
        return None;
    }
    let mut url = Url::parse(book.trim_end_matches('/')).ok()?;
    url.set_query(None);
    url.path_segments_mut()
        .ok()?
        .push(id)
        .push("photo")
        .push("$value");
    let url: String = url.into();
    trusted(&url).then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_graph_under_me_is_trusted() {
        assert!(trusted("https://graph.microsoft.com/v1.0/me/contacts"));
        assert!(trusted(
            "https://graph.microsoft.com/v1.0/me/contactFolders/AAA%2F=/contacts/delta?$deltatoken=x"
        ));
        for no in [
            "http://graph.microsoft.com/v1.0/me/contacts",
            "https://graph.microsoft.com.example.org/v1.0/me/contacts",
            "https://evil.example/v1.0/me/contacts",
            "https://graph.microsoft.com:8443/v1.0/me/contacts",
            "https://graph.microsoft.com/v1.0/users/x/contacts",
            "https://graph.microsoft.com/beta/me/contacts",
            "https://graph.microsoft.com/v1.0/me/../users/contacts",
            "https://graph.microsoft.com/v1.0/me/%2e%2e/users/x/contacts",
            "https://graph.microsoft.com/v1.0/me/%2E./users/x/contacts",
            "https://a:b@graph.microsoft.com/v1.0/me/contacts",
            "not a url",
        ] {
            assert!(!trusted(no), "{no}");
        }
        // "%2e" is a dot to the URL parser too: resolved before the path
        // is looked at.
        assert!(trusted(
            "https://graph.microsoft.com/v1.0/me/contacts/%2e/x"
        ));
        assert_eq!(
            Url::parse("https://graph.microsoft.com/v1.0/me/%2E%2e/users")
                .unwrap()
                .path(),
            "/v1.0/users"
        );
        assert!(serves("microsoft") && !serves("google"));
    }

    #[test]
    fn a_folder_id_stays_in_its_segment() {
        let url = folder_book("AQMk/../x?y#z").unwrap();
        assert!(url.starts_with("https://graph.microsoft.com/v1.0/me/contactFolders/"));
        assert!(url.ends_with("/contacts"));
        assert!(trusted(&url));
        assert!(!url.contains("/../"));
        let photo = photo_url(&url, "id/..").unwrap();
        assert!(photo.ends_with("/photo/$value"));
        assert!(trusted(&photo));
        assert_eq!(folder_book(".."), None);
        assert_eq!(photo_url(&url, "."), None);
    }

    #[test]
    fn a_contact_becomes_a_card() {
        let c: Contact = serde_json::from_value(serde_json::json!({
            "id": "c1",
            "changeKey": "k1",
            "displayName": "",
            "givenName": "Ada",
            "surname": "Lovelace",
            "companyName": "Analytical Engines",
            "emailAddresses": [
                {"name": "Ada", "address": "Ada@Example.org"},
                {"address": "ada@example.org"},
                {"address": "not an address"},
                {"address": "ada@work.example"}
            ]
        }))
        .unwrap();
        let card = card_of(&c);
        assert_eq!(card.name, "Ada Lovelace");
        assert_eq!(card.org, "Analytical Engines");
        assert_eq!(card.uid.as_deref(), Some("c1"));
        let emails: Vec<_> = card
            .emails
            .iter()
            .map(|e| (e.email.as_str(), e.pref))
            .collect();
        assert_eq!(
            emails,
            [("ada@example.org", true), ("ada@work.example", false)]
        );
        // No name at all: the first address.
        let c: Contact = serde_json::from_value(serde_json::json!({
            "id": "c2",
            "emailAddresses": [{"address": "who@example.org"}]
        }))
        .unwrap();
        assert_eq!(card_of(&c).name, "who@example.org");
        // A huge field is cut, on a character boundary.
        let c: Contact = serde_json::from_value(serde_json::json!({
            "id": "c3",
            "displayName": "é".repeat(MAX_TEXT)
        }))
        .unwrap();
        let name = card_of(&c).name;
        assert!(name.len() <= MAX_TEXT && !name.is_empty());
    }

    #[test]
    fn errors_never_say_a_delta_or_skip_token() {
        assert_eq!(
            shown("https://graph.microsoft.com/v1.0/me/contacts/delta?$deltatoken=secret#x"),
            "https://graph.microsoft.com/v1.0/me/contacts/delta"
        );
        assert_eq!(shown("not a url?$skiptoken=secret"), "not a url");
    }

    #[test]
    fn a_busy_graph_is_waited_for_as_it_asks_within_reason() {
        let mut h = reqwest::header::HeaderMap::new();
        assert_eq!(retry_after(&h), Duration::from_secs(5));
        h.insert(reqwest::header::RETRY_AFTER, "2".parse().unwrap());
        assert_eq!(retry_after(&h), Duration::from_secs(2));
        h.insert(reqwest::header::RETRY_AFTER, "86400".parse().unwrap());
        assert_eq!(retry_after(&h), LONGEST_WAIT);
    }
}
