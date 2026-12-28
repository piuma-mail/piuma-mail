//! Calendars the person already uses, reached over CalDAV or as a
//! read-only .ics feed. Piuma has no calendar of its own: it reads when
//! you are busy, to show it on invites, and puts the invites you accept
//! in the calendar you chose. Events stay on their server.

use std::time::Duration;

use reqwest::StatusCode;
use url::Url;

use crate::dav::{
    child, children, ensure_slash, href_in, join, last_segment, ok_prop, parse, Auth, Dav,
    DavError, Service, Start, DAV,
};
use crate::invite::{self, Invite};

const CALDAV: &str = "urn:ietf:params:xml:ns:caldav";
const APPLE: &str = "http://apple.com/ns/ical/";

#[derive(Debug, thiserror::Error)]
pub enum CalendarError {
    #[error("wrong user name or password")]
    WrongPassword,
    #[error("no calendar server found for {0}")]
    NotFound(String),
    #[error("can't reach {url}: {detail}")]
    Connect { url: String, detail: String },
    /// The server's certificate was refused. For a mail account's
    /// calendar, the certificates trusted for the account count.
    #[error("{0}")]
    Certificate(Box<crate::tls::Refused>),
    #[error("the server answered {status} for {url}")]
    Status { url: String, status: u16 },
    #[error("unexpected answer: {0}")]
    Protocol(String),
    /// An address outside the servers trusted with the sign-in, or one a
    /// redirect took the sign-in away from.
    #[error("{0} is not on a server trusted with the sign-in")]
    Untrusted(String),
}

pub type Result<T> = std::result::Result<T, CalendarError>;

impl From<DavError> for CalendarError {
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

/// A calendar the server offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCalendar {
    /// Its address on the server.
    pub url: String,
    pub name: String,
    /// "#RRGGBB" when the server keeps one.
    pub color: Option<String>,
    /// You may read it but not add events to it.
    pub read_only: bool,
}

/// What signing in to a CalDAV server found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Where the calendars live, to look again later.
    pub home: String,
    pub calendars: Vec<RemoteCalendar>,
    /// Calendars on servers not trusted with the sign-in: left out, to
    /// say so.
    pub untrusted: Vec<String>,
    /// The servers discovery trusted, to keep with the source and give
    /// back to [`CalDav::trust_saved`] (`dav::Trusted::to_text`).
    pub trust: String,
}

/// The calendars in a home.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    pub calendars: Vec<RemoteCalendar>,
    /// Calendars on servers not trusted with the sign-in: left out,
    /// never a reason to forget a calendar kept here.
    pub untrusted: Vec<String>,
}

/// Signs in to a CalDAV account.
pub struct CalDav {
    dav: Dav,
}

/// A known provider's CalDAV server for an email domain, and the domain
/// its servers live on (iCloud keeps calendars on
/// `pNN-caldav.icloud.com`).
fn provider(domain: &str) -> Option<(&'static str, &'static str)> {
    Some(match domain {
        "icloud.com" | "me.com" | "mac.com" => ("https://caldav.icloud.com/", "icloud.com"),
        "fastmail.com" | "fastmail.fm" | "messagingengine.com" => {
            ("https://caldav.fastmail.com/", "fastmail.com")
        }
        _ => return None,
    })
}

const SERVICE: Service = Service {
    well_known: "caldav",
    provider,
    subdomain: Some("caldav"),
};

/// Where to start looking for an address without a mail server: a URL
/// as it is, the servers big providers use, then the domain's
/// well-known address and its `caldav.` server.
pub fn starts(address: &str) -> Vec<String> {
    crate::dav::plan(&SERVICE, address, None, &Default::default())
        .starts
        .into_iter()
        .map(|s| s.url)
        .collect()
}

/// True when an email address belongs to a provider known to give a
/// calendar with the same password.
pub fn offers_calendar(email: &str) -> bool {
    let domain = email
        .rsplit_once('@')
        .map_or("", |(_, d)| d)
        .to_ascii_lowercase();
    matches!(
        domain.as_str(),
        "icloud.com" | "me.com" | "mac.com" | "fastmail.com" | "fastmail.fm"
    )
}

impl CalDav {
    pub fn new(username: &str, password: &str) -> Result<Self> {
        Self::with_pins(username, password, &[])
    }

    /// As [`Self::new`], also trusting the certificates in `pins`: those
    /// of the mail account whose calendar this is.
    pub fn with_pins(username: &str, password: &str, pins: &[crate::tls::Pin]) -> Result<Self> {
        let auth = Auth::Basic {
            username: username.to_owned(),
            password: password.to_owned(),
        };
        Ok(Self {
            dav: Dav::new(&auth, pins)?,
        })
    }

    /// Finds the calendars of an address: an email address or a server.
    /// `mail_host` is the account's IMAP (or JMAP) server, tried after
    /// the known providers. The password only goes to the servers of
    /// `dav::plan`: hrefs and redirects elsewhere are not followed with it.
    pub async fn discover(&self, address: &str, mail_host: Option<&str>) -> Result<Found> {
        let address = address.trim();
        let plan = crate::dav::plan(&SERVICE, address, mail_host, &Default::default());
        self.dav.trust(&plan.trusted);
        let mut found = self.discover_among(address, &plan.starts).await?;
        // The plan's rules, not whatever else this client was told.
        found.trust = plan.trusted.to_text();
        Ok(found)
    }

    /// Trusts again what discovery trusted for a source kept on this
    /// device: `trust` as [`Found::trust`] gave it; for one kept without
    /// it (connected before it was kept, or on another device), what
    /// discovery trusts for its `home` typed as an address and for the
    /// account's `email` and `mail_host` (its IMAP or JMAP server, as
    /// [`Self::discover`] took it). Never an origin that isn't https
    /// (`dav::saved_trust`). Call [`Self::trust_kept`] for each
    /// calendar kept too, before [`Self::calendars`].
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

    /// Trusts the server of a calendar kept on this device: one listed
    /// by a discovery before, so it stays readable and listed.
    pub fn trust_kept(&self, calendar: &str) {
        self.dav.trust_origin(calendar);
    }

    /// Tries the starts in order. A refused sign-in where the plan is
    /// sure (a provider's server, the address typed) stops the search;
    /// elsewhere it may be a server that is not this account's, and the
    /// search goes on, ending on the refusal if nothing else was found.
    /// A redirect away from the trusted servers is a start that led
    /// nowhere.
    async fn discover_among(&self, address: &str, starts: &[Start]) -> Result<Found> {
        let mut last = CalendarError::NotFound(address.to_owned());
        let mut refused = false;
        for start in starts {
            match self.discover_from(&start.url).await {
                Ok(found) => return Ok(found),
                Err(CalendarError::WrongPassword) if start.sure => {
                    return Err(CalendarError::WrongPassword)
                }
                Err(CalendarError::WrongPassword) => refused = true,
                Err(e) => last = e,
            }
        }
        Err(if refused {
            CalendarError::WrongPassword
        } else {
            last
        })
    }

    async fn discover_from(&self, start: &str) -> Result<Found> {
        let (at, body) = self
            .dav(
                "PROPFIND",
                start,
                "0",
                r#"<d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:current-user-principal/><c:calendar-home-set/></d:prop></d:propfind>"#,
            )
            .await?;
        let doc = parse(&body)?;
        let mut home = href_in(&doc, CALDAV, "calendar-home-set").map(|h| join(&at, &h));
        if home.is_none() {
            let principal = href_in(&doc, DAV, "current-user-principal")
                .map(|h| join(&at, &h))
                .unwrap_or_else(|| at.clone());
            let (at, body) = self
                .dav(
                    "PROPFIND",
                    &principal,
                    "0",
                    r#"<d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><c:calendar-home-set/></d:prop></d:propfind>"#,
                )
                .await?;
            home = href_in(&parse(&body)?, CALDAV, "calendar-home-set").map(|h| join(&at, &h));
        }
        let home = home.ok_or_else(|| CalendarError::NotFound(start.to_owned()))?;
        let listing = self.calendars_at(&home).await?;
        if listing.calendars.is_empty() {
            if let Some(url) = listing.untrusted.first() {
                return Err(CalendarError::Untrusted(url.clone()));
            }
        }
        Ok(Found {
            home,
            calendars: listing.calendars,
            untrusted: listing.untrusted,
            trust: String::new(),
        })
    }

    /// The calendars in a calendar home, those that hold events. `home`
    /// is trusted as the caller's: one found by [`Self::discover`]; call
    /// [`Self::trust_saved`] and [`Self::trust_kept`] first, so calendars
    /// on the servers discovery trusted (another shard of the same
    /// provider) are listed too. A calendar on a server not trusted is in
    /// [`Listing::untrusted`]: the caller keeps it if it had it.
    pub async fn calendars(&self, home: &str) -> Result<Listing> {
        self.dav.trust_origin(home);
        self.calendars_at(home).await
    }

    async fn calendars_at(&self, home: &str) -> Result<Listing> {
        let (at, body) = self
            .dav(
                "PROPFIND",
                home,
                "1",
                r#"<d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:a="http://apple.com/ns/ical/"><d:prop><d:resourcetype/><d:displayname/><a:calendar-color/><d:current-user-privilege-set/><c:supported-calendar-component-set/></d:prop></d:propfind>"#,
            )
            .await?;
        let doc = parse(&body)?;
        let mut out = Listing::default();
        for response in children(doc.root_element(), DAV, "response") {
            let Some(href) = child(response, DAV, "href").and_then(|h| h.text()) else {
                continue;
            };
            let Some(prop) = ok_prop(response) else {
                continue;
            };
            let is_calendar = child(prop, DAV, "resourcetype")
                .is_some_and(|t| child(t, CALDAV, "calendar").is_some());
            if !is_calendar {
                continue;
            }
            let components: Vec<String> = child(prop, CALDAV, "supported-calendar-component-set")
                .map(|set| {
                    children(set, CALDAV, "comp")
                        .filter_map(|c| c.attribute("name"))
                        .map(str::to_ascii_uppercase)
                        .collect()
                })
                .unwrap_or_default();
            if !components.is_empty() && !components.iter().any(|c| c == "VEVENT") {
                continue;
            }
            let read_only = child(prop, DAV, "current-user-privilege-set").is_some_and(|set| {
                !set.descendants().any(|n| {
                    n.tag_name().namespace() == Some(DAV)
                        && matches!(n.tag_name().name(), "write" | "write-content" | "all")
                })
            });
            let color = child(prop, APPLE, "calendar-color")
                .and_then(|c| c.text())
                .and_then(colour);
            let url = join(&at, href.trim());
            // A calendar on a server not trusted could never be read:
            // said, not listed.
            if !self.dav.allows(&url) {
                if !out.untrusted.contains(&url) {
                    out.untrusted.push(url);
                }
                continue;
            }
            let name = child(prop, DAV, "displayname")
                .and_then(|n| n.text())
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| last_segment(&url));
            out.calendars.push(RemoteCalendar {
                url,
                name,
                color,
                read_only,
            });
        }
        Ok(out)
    }

    /// The events of a calendar between two times (Unix seconds), with
    /// repeating ones expanded by the server (and by us if the server
    /// returns an unexpanded RRULE).
    pub async fn events(&self, calendar: &str, from: i64, to: i64) -> Result<Vec<Invite>> {
        self.dav.trust_origin(calendar);
        let (from_s, to_s) = (utc(from), utc(to));
        let query = format!(
            r#"<c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><c:calendar-data><c:expand start="{from_s}" end="{to_s}"/></c:calendar-data></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"><c:time-range start="{from_s}" end="{to_s}"/></c:comp-filter></c:comp-filter></c:filter></c:calendar-query>"#
        );
        let (_, body) = self.dav("REPORT", calendar, "1", &query).await?;
        let doc = parse(&body)?;
        Ok(doc
            .descendants()
            .filter(|n| {
                n.tag_name().namespace() == Some(CALDAV) && n.tag_name().name() == "calendar-data"
            })
            .filter_map(|n| n.text())
            .flat_map(|ics| {
                let raw = invite::events(ics);
                if raw.iter().any(|e| e.repeats) {
                    invite::events_in(ics, from, to)
                } else {
                    raw
                }
            })
            .collect())
    }

    /// Like [`Self::events`], returning lightweight occurrences plus an
    /// uncertainty flag when any unexpanded recurrence rule was unsupported
    /// or hit expansion safety budgets.
    pub async fn events_expanded(
        &self,
        calendar: &str,
        from: i64,
        to: i64,
    ) -> Result<invite::ExpandedCalendar> {
        self.dav.trust_origin(calendar);
        let (from_s, to_s) = (utc(from), utc(to));
        let query = format!(
            r#"<c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><c:calendar-data><c:expand start="{from_s}" end="{to_s}"/></c:calendar-data></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"><c:time-range start="{from_s}" end="{to_s}"/></c:comp-filter></c:comp-filter></c:filter></c:calendar-query>"#
        );
        let (_, body) = self.dav("REPORT", calendar, "1", &query).await?;
        let doc = parse(&body)?;
        let mut occurrences = Vec::new();
        let mut uncertain = false;
        let mut budget = invite::ExpandBudget::default();
        for text in doc
            .descendants()
            .filter(|n| {
                n.tag_name().namespace() == Some(CALDAV) && n.tag_name().name() == "calendar-data"
            })
            .filter_map(|n| n.text())
        {
            if budget.remaining_occurrences == 0 || budget.remaining_steps == 0 {
                uncertain = true;
                break;
            }
            let (raw, raw_uncertain) = invite::events_with_uncertainty(text);
            if raw.iter().any(|e| e.repeats) {
                let expanded = invite::expand_in_with_budget(text, from, to, &mut budget);
                uncertain |= expanded.uncertain;
                occurrences.extend(expanded.occurrences);
            } else {
                uncertain |= raw_uncertain;
                for ev in &raw {
                    if budget.remaining_occurrences == 0 {
                        uncertain = true;
                        break;
                    }
                    budget.remaining_occurrences -= 1;
                    occurrences.push(invite::Occurrence::from(ev));
                }
            }
        }
        Ok(invite::ExpandedCalendar {
            occurrences,
            uncertain,
        })
    }

    /// Puts an event in a calendar, unless one with its UID is there.
    pub async fn add(&self, calendar: &str, uid: &str, ics: &str) -> Result<()> {
        self.dav.trust_origin(calendar);
        let name: String = uid
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || "-_.".contains(c) {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let url = join(&ensure_slash(calendar), &format!("{name}.ics"));
        let answer = self
            .dav
            .put_new(&url, "text/calendar; charset=utf-8", ics)
            .await?;
        match answer.status {
            s if s.is_success() => Ok(()),
            // Already there: the organizer's server may have put it.
            StatusCode::PRECONDITION_FAILED => Ok(()),
            s => Err(CalendarError::Status {
                url: answer.url,
                status: s.as_u16(),
            }),
        }
    }

    /// A WebDAV request, following redirects with the same method. Gives
    /// the address that answered and the body.
    async fn dav(
        &self,
        method: &str,
        url: &str,
        depth: &str,
        body: &str,
    ) -> Result<(String, String)> {
        let answer = self.dav.send(method, url, Some(depth), body).await?;
        match answer.status {
            StatusCode::MULTI_STATUS | StatusCode::OK => Ok((answer.url, answer.body)),
            StatusCode::FORBIDDEN => Err(CalendarError::WrongPassword),
            s => Err(CalendarError::Status {
                url: answer.url,
                status: s.as_u16(),
            }),
        }
    }
}

/// What an .ics feed holds.
#[derive(Debug, Clone)]
pub struct Feed {
    /// The name it gives itself, if any.
    pub name: Option<String>,
    pub events: Vec<Invite>,
    /// How often it asks to be read again, in seconds, if it says.
    pub refresh: Option<i64>,
}

/// What an .ics feed holds after lightweight recurrence expansion over a span.
#[derive(Debug, Clone)]
pub struct ExpandedFeed {
    pub name: Option<String>,
    pub occurrences: Vec<invite::Occurrence>,
    pub uncertain: bool,
    pub refresh: Option<i64>,
}

/// Redirects a calendar feed may follow.
const MAX_FEED_REDIRECTS: usize = 5;

/// Whole-fetch time limit for an .ics feed, redirects included.
const FEED_TIMEOUT: Duration = Duration::from_secs(30);

/// Biggest .ics feed we accept: many years of a busy calendar.
const MAX_FEED_BYTES: usize = 10 * 1024 * 1024;

/// Reads an .ics feed; one larger than [`MAX_FEED_BYTES`] is refused.
/// Expanding recurring events uses [`feed_in`] over a caller-chosen window.
///
/// The initial address is one the person entered themselves, so self-hosted
/// calendars on their own LAN stay reachable. Any login embedded in the URL
/// is stripped upfront and sent as `Authorization: Basic` only while the
/// origin is unchanged. Redirects are bounded (at most
/// [`MAX_FEED_REDIRECTS`] hops within [`FEED_TIMEOUT`]), never downgrade
/// `https` to `http`, refuse credentials supplied by a redirect target, and
/// hand off every further hop to [`crate::safe_http::SafeClient`] unless the
/// peer is known to be in a genuine local/private LAN range
/// ([`crate::safe_http::is_local_lan`]).
pub async fn feed(url: &str) -> Result<Feed> {
    let text = fetch_feed_text(url).await?;
    Ok(Feed {
        name: invite::calendar_name(&text),
        events: invite::events(&text),
        refresh: invite::refresh_interval(&text),
    })
}

/// Reads an .ics feed and expands recurring events (`RRULE`, `RDATE`, `EXDATE`,
/// `RECURRENCE-ID`) overlapping `[from, to)` (Unix seconds) into lightweight
/// occurrences with an uncertainty flag.
pub async fn feed_in(url: &str, from: i64, to: i64) -> Result<ExpandedFeed> {
    let text = fetch_feed_text(url).await?;
    let expanded = invite::expand_in(&text, from, to);
    Ok(ExpandedFeed {
        name: invite::calendar_name(&text),
        occurrences: expanded.occurrences,
        uncertain: expanded.uncertain,
        refresh: invite::refresh_interval(&text),
    })
}

async fn fetch_feed_text(url: &str) -> Result<String> {
    let url = feed_url(url);
    let parsed =
        Url::parse(&url).map_err(|_| CalendarError::Protocol("not an http(s) address".into()))?;
    let lan_client = crate::tls::http_client()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .timeout(FEED_TIMEOUT)
        .build()
        .map_err(|e| CalendarError::Protocol(e.to_string()))?;
    feed_with(
        parsed,
        &lan_client,
        |rules| crate::safe_http::SafeClient::new(rules, None),
        false,
        MAX_FEED_BYTES,
    )
    .await
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |b: u8| match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                b'A'..=b'F' => Some(b - b'A' + 10),
                _ => None,
            };
            if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Extracts `user:pass` from `url` as a Basic `Authorization` header and
/// strips userinfo from `url` so subsequent relative joins and errors never
/// carry credentials.
fn take_url_auth(url: &mut Url) -> Option<reqwest::header::HeaderValue> {
    if url.username().is_empty() && url.password().is_none() {
        return None;
    }
    use base64::Engine;
    let user = percent_decode(url.username());
    let pass = url.password().map(percent_decode).unwrap_or_default();
    let _ = url.set_username("");
    let _ = url.set_password(None);
    let encoded = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
    reqwest::header::HeaderValue::from_str(&format!("Basic {encoded}")).ok()
}

fn check_feed_url(url: &Url, previous: Option<&Url>) -> Result<()> {
    let shown = crate::safe_http::redact_url(url);
    match url.scheme() {
        "https" => {}
        "http" if previous.is_some_and(|p| p.scheme() == "https") => {
            return Err(CalendarError::Protocol(format!(
                "redirect refused: https to http ({shown})"
            )));
        }
        "http" => {}
        _ => {
            return Err(CalendarError::Protocol("not an http(s) address".into()));
        }
    }
    if previous.is_some() && (!url.username().is_empty() || url.password().is_some()) {
        return Err(CalendarError::Protocol(format!(
            "redirect refused: credentials in address ({shown})"
        )));
    }
    Ok(())
}

async fn feed_with(
    mut url: Url,
    lan_client: &reqwest::Client,
    make_safe: impl Fn(
        crate::safe_http::Rules,
    ) -> std::result::Result<
        crate::safe_http::SafeClient,
        crate::safe_http::FetchError,
    >,
    start_public: bool,
    max_bytes: usize,
) -> Result<String> {
    use std::time::Instant;

    check_feed_url(&url, None)?;
    let auth_header = take_url_auth(&mut url);
    let auth_origin = url.origin();
    let deadline = Instant::now() + FEED_TIMEOUT;
    let mut hops = 0usize;
    let response = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(CalendarError::Connect {
                url: crate::safe_http::redact_url(&url),
                detail: "timed out".into(),
            });
        }
        let mut req = lan_client.get(url.clone()).timeout(left);
        if let Some(auth) = &auth_header {
            if url.origin() == auth_origin {
                req = req.header(reqwest::header::AUTHORIZATION, auth.clone());
            }
        }
        let response = req.send().await.map_err(|e| {
            CalendarError::from(crate::dav::connect(&crate::safe_http::redact_url(&url), e))
        })?;
        // Stay on the LAN client only when the peer is genuinely in a local
        // or private LAN range; fail closed (hand off to SafeClient) when
        // remote_addr() is absent or in public/VPN/metadata/NAT64 ranges.
        let stay_lan = !start_public
            && response
                .remote_addr()
                .is_some_and(|a| crate::safe_http::is_local_lan(a.ip()));
        if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            break response;
        }
        let Some(next) = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|l| l.to_str().ok())
            .and_then(|l| url.join(l).ok())
        else {
            break response;
        };
        if hops == MAX_FEED_REDIRECTS {
            return Err(CalendarError::Protocol(format!(
                "more than {MAX_FEED_REDIRECTS} redirects"
            )));
        }
        hops += 1;
        check_feed_url(&next, Some(&url))?;
        if !stay_lan {
            // Once a non-LAN server answered (or peer IP is unknown), every
            // subsequent redirect hop must stay on public internet addresses.
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(CalendarError::Connect {
                    url: crate::safe_http::redact_url(&next),
                    detail: "timed out".into(),
                });
            }
            let safe = make_safe(crate::safe_http::Rules {
                https_only: url.scheme() == "https",
                max_redirects: MAX_FEED_REDIRECTS - hops,
                timeout: left,
            })
            .map_err(|e| CalendarError::Protocol(e.to_string()))?;
            let mut headers = reqwest::header::HeaderMap::new();
            if let Some(auth) = &auth_header {
                if next.origin() == auth_origin {
                    headers.insert(reqwest::header::AUTHORIZATION, auth.clone());
                }
            }
            url = next;
            break safe.get(url.clone(), headers).await.map_err(|e| match e {
                crate::safe_http::FetchError::Network(err) => CalendarError::from(
                    crate::dav::connect(&crate::safe_http::redact_url(&url), err),
                ),
                crate::safe_http::FetchError::TimedOut => CalendarError::Connect {
                    url: crate::safe_http::redact_url(&url),
                    detail: "timed out".into(),
                },
                other => CalendarError::Protocol(other.to_string()),
            })?;
        }
        url = next;
    };
    let status = response.status();
    if !status.is_success() {
        return Err(CalendarError::Status {
            url: crate::safe_http::redact_url(&url),
            status: status.as_u16(),
        });
    }
    let bytes = crate::safe_http::body_up_to(response, max_bytes)
        .await
        .map_err(|e| match e {
            crate::safe_http::FetchError::Network(err) => CalendarError::from(crate::dav::connect(
                &crate::safe_http::redact_url(&url),
                err,
            )),
            crate::safe_http::FetchError::TimedOut => CalendarError::Connect {
                url: crate::safe_http::redact_url(&url),
                detail: "timed out".into(),
            },
            other => CalendarError::Protocol(other.to_string()),
        })?
        .ok_or_else(|| {
            CalendarError::Protocol(format!("calendar feed is larger than {max_bytes} bytes"))
        })?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if !text.contains("BEGIN:VCALENDAR") {
        return Err(CalendarError::Protocol("not an .ics calendar".into()));
    }
    Ok(text)
}

/// The host of an address, to name a server or a feed.
pub fn host(url: &str) -> Option<String> {
    Url::parse(url).ok()?.host_str().map(str::to_owned)
}

/// webcal:// is how calendar links are often shared: it is plain HTTPS.
pub fn feed_url(url: &str) -> String {
    let url = url.trim();
    match url.strip_prefix("webcal://") {
        Some(rest) => format!("https://{rest}"),
        None => url.to_owned(),
    }
}

/// Unix seconds as a CalDAV UTC time.
fn utc(unix: i64) -> String {
    let (y, m, d) = invite::civil(unix.div_euclid(86_400));
    let s = unix.rem_euclid(86_400);
    format!(
        "{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z",
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

/// "#RRGGBB" from a calendar's colour as the server writes it ("#3A87ADFF"
/// or "#3a87ad"); None when it isn't one.
pub(crate) fn colour(raw: &str) -> Option<String> {
    let c = raw.trim().get(..7)?;
    (c.starts_with('#') && c[1..].bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| c.to_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_are_read_without_cutting_a_character() {
        assert_eq!(colour("#3a87adff"), Some("#3A87AD".into()));
        assert_eq!(colour(" #3A87AD "), Some("#3A87AD".into()));
        // The seventh byte falls inside "€".
        assert_eq!(colour("#12345€"), None);
        assert_eq!(colour("#12"), None);
        assert_eq!(colour("blue"), None);
    }

    async fn server(
        routes: Vec<(&'static str, &'static str, u16, String)>,
    ) -> (String, crate::dav::test_server::Seen) {
        crate::dav::test_server::server(
            routes
                .into_iter()
                .map(|(m, p, s, b)| (m, p.to_owned(), s, b))
                .collect(),
        )
        .await
    }

    #[test]
    fn a_plain_http_origin_kept_is_never_trusted_again() {
        let new = || CalDav::new("user", "password").unwrap();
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
    async fn same_origin_redirects_keep_authorization_and_method() {
        let (base, seen) = server(vec![
            ("PROPFIND", "/start", 301, "/calendar".into()),
            ("PROPFIND", "/calendar", 207, "calendar".into()),
        ])
        .await;
        let dav = CalDav::new("user", "password").unwrap();
        dav.dav.trust_origin(&base);
        let result = dav
            .dav("PROPFIND", &format!("{base}/start"), "1", "body")
            .await;
        assert_eq!(
            result.unwrap(),
            (format!("{base}/calendar"), "calendar".into())
        );
        let requests = seen.lock().unwrap();
        assert_eq!(requests.len(), 2);
        for request in requests.iter() {
            assert!(request.starts_with("PROPFIND "));
            assert!(request.contains(&format!("authorization: {}", dav.dav.authorization())));
            assert!(request.contains("depth: 1"));
            assert!(request.ends_with("body"));
        }
    }

    #[tokio::test]
    async fn a_cross_origin_redirect_is_untrusted_and_never_followed() {
        for change_host in [false, true] {
            // A different port is a different origin, even on the same
            // host. What answers there (a captive portal, a parked
            // domain: here an empty listing) must never become data.
            let (target, target_seen) = server(vec![(
                "REPORT",
                "/calendar",
                207,
                "<d:multistatus xmlns:d=\"DAV:\"/>".into(),
            )])
            .await;
            let target = if change_host {
                target.replace("127.0.0.1", "localhost")
            } else {
                target
            };
            let (base, seen) = server(vec![(
                "REPORT",
                "/start",
                301,
                format!("{target}/calendar"),
            )])
            .await;
            let dav = CalDav::new("user", "password").unwrap();
            dav.dav.trust_origin(&base);
            let err = dav
                .dav("REPORT", &format!("{base}/start"), "1", "body")
                .await
                .unwrap_err();
            assert!(matches!(err, CalendarError::Untrusted(_)), "{err:?}");
            assert!(seen.lock().unwrap()[0].contains("authorization: Basic "));
            assert!(target_seen.lock().unwrap().is_empty());
            // And never as events: a refresh gets the error, not an
            // empty calendar to replace the kept one with.
            let err = dav
                .events(&format!("{base}/start"), 0, 1)
                .await
                .unwrap_err();
            assert!(matches!(err, CalendarError::Untrusted(_)), "{err:?}");
        }
    }

    #[tokio::test]
    async fn a_bounce_back_to_the_original_origin_is_untrusted() {
        let (base, seen) = server(vec![(
            "PROPFIND",
            "/return",
            207,
            "<d:multistatus xmlns:d=\"DAV:\"/>".into(),
        )])
        .await;
        let (hop, hop_seen) = server(vec![(
            "PROPFIND",
            "/redirect",
            301,
            format!("{base}/return"),
        )])
        .await;
        let hop = hop.replace("127.0.0.1", "localhost");
        let (start, _) = server(vec![("PROPFIND", "/start", 301, format!("{hop}/redirect"))]).await;
        let dav = CalDav::new("user", "password").unwrap();
        dav.dav.trust_origin(&start);
        dav.dav.trust_origin(&base);
        // A listing that came this way would forget every calendar.
        let err = dav.calendars(&format!("{start}/start")).await.unwrap_err();
        assert!(matches!(err, CalendarError::Untrusted(_)), "{err:?}");
        assert!(hop_seen.lock().unwrap().is_empty());
        assert!(seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_refresh_trusts_the_mail_server_of_an_account_calendar() {
        // An account calendar kept without its trust (synced from another
        // device, or from before it was kept): its home on one host under
        // the mail server, a calendar on a sibling one. Discovery trusted
        // the mail server's subdomains; the refresh must too.
        let (cal_server, seen) = server(vec![(
            "REPORT",
            "/cal/work/",
            207,
            "<d:multistatus xmlns:d=\"DAV:\"/>".into(),
        )])
        .await;
        let work = format!(
            "{}/cal/work/",
            cal_server.replace("127.0.0.1", "cal.mail.example.net")
        );
        let home = "https://dav.mail.example.net/home/";
        let hosts = ["cal.mail.example.net"];
        let without = on(&hosts);
        without.trust_saved(home, "", Some("alex@example.com"), None);
        assert!(!without.dav.allows(&work));
        let with = on(&hosts);
        with.trust_saved(home, "", Some("alex@example.com"), Some("mail.example.net"));
        assert!(with.dav.allows(&work));
        // Listed by the home, it is listed, not left out as untrusted.
        assert!(with.dav.allows(&work.replace("/cal/work/", "/cal/other/")));
        assert!(seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn finds_the_calendars_reads_the_busy_times_and_adds_an_event() {
        let principal = r#"<d:multistatus xmlns:d="DAV:"><d:response><d:href>/dav/</d:href><d:propstat><d:prop><d:current-user-principal><d:href>/principals/teo/</d:href></d:current-user-principal></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#;
        let home = r#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:response><d:href>/principals/teo/</d:href><d:propstat><d:prop><c:calendar-home-set><d:href>/cal/teo/</d:href></c:calendar-home-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#;
        let list = r##"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:a="http://apple.com/ns/ical/">
<d:response><d:href>/cal/teo/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
<d:response><d:href>/cal/teo/personal/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/><c:calendar/></d:resourcetype><d:displayname>Personal</d:displayname><a:calendar-color>#E0782FFF</a:calendar-color><d:current-user-privilege-set><d:privilege><d:read/></d:privilege><d:privilege><d:write/></d:privilege></d:current-user-privilege-set><c:supported-calendar-component-set><c:comp name="VEVENT"/></c:supported-calendar-component-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
<d:response><d:href>/cal/teo/family/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/><c:calendar/></d:resourcetype><d:displayname>Family</d:displayname><d:current-user-privilege-set><d:privilege><d:read/></d:privilege></d:current-user-privilege-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
<d:response><d:href>/cal/teo/tasks/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/><c:calendar/></d:resourcetype><d:displayname>Tasks</d:displayname><c:supported-calendar-component-set><c:comp name="VTODO"/></c:supported-calendar-component-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
</d:multistatus>"##;
        let events = r#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:response><d:href>/cal/teo/personal/1.ics</d:href><d:propstat><d:prop><c:calendar-data>BEGIN:VCALENDAR
BEGIN:VEVENT
UID:1
DTSTART:20261023T133000Z
DTEND:20261023T143000Z
SUMMARY:Dentist
END:VEVENT
END:VCALENDAR
</c:calendar-data></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#;
        let (base, seen) = server(vec![
            ("PROPFIND", "/.well-known/caldav", 301, "/dav/".into()),
            ("PROPFIND", "/dav/", 207, principal.into()),
            ("PROPFIND", "/principals/teo/", 207, home.into()),
            ("PROPFIND", "/cal/teo/", 207, list.into()),
            ("REPORT", "/cal/teo/personal/", 207, events.into()),
            (
                "PUT",
                "/cal/teo/personal/x-1-example.org.ics",
                201,
                String::new(),
            ),
        ])
        .await;
        let dav = CalDav::new("teo", "secret").unwrap();
        let found = dav
            .discover(&format!("{base}/.well-known/caldav"), None)
            .await
            .unwrap();
        assert_eq!(found.home, format!("{base}/cal/teo/"));
        assert_eq!(
            found.calendars,
            vec![
                RemoteCalendar {
                    url: format!("{base}/cal/teo/personal/"),
                    name: "Personal".into(),
                    color: Some("#E0782F".into()),
                    read_only: false,
                },
                RemoteCalendar {
                    url: format!("{base}/cal/teo/family/"),
                    name: "Family".into(),
                    color: None,
                    read_only: true,
                },
            ]
        );
        let busy = dav
            .events(&found.calendars[0].url, 1_792_800_000, 1_793_000_000)
            .await
            .unwrap();
        assert_eq!(busy.len(), 1);
        assert_eq!(busy[0].summary, "Dentist");
        dav.add(
            &found.calendars[0].url,
            "x/1@example.org",
            "BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n",
        )
        .await
        .unwrap();
        let seen = seen.lock().unwrap();
        assert!(seen
            .iter()
            .all(|r| r.contains("authorization: Basic dGVvOnNlY3JldA==")));
        assert!(seen
            .iter()
            .any(|r| r.contains("<c:expand start=\"20261024T000000Z\"")));
        assert!(seen.last().unwrap().contains("if-none-match: *"));
    }

    #[tokio::test]
    async fn an_event_follows_its_calendar_to_where_it_moved() {
        let (base, seen) = server(vec![
            ("PUT", "/old/1.ics", 301, "/new/1.ics".into()),
            ("PUT", "/new/1.ics", 201, String::new()),
            ("PUT", "/there/1.ics", 412, String::new()),
            ("PUT", "/refused/1.ics", 401, String::new()),
            ("PUT", "/full/1.ics", 507, String::new()),
        ])
        .await;
        let dav = CalDav::new("teo", "secret").unwrap();
        let add = |folder: &str| {
            let calendar = format!("{base}/{folder}/");
            let dav = &dav;
            async move { dav.add(&calendar, "1", "BEGIN:VCALENDAR").await }
        };
        add("old").await.unwrap();
        {
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 2);
            for request in seen.iter() {
                assert!(request.starts_with("PUT "), "{request}");
                assert!(request.contains("if-none-match: *"));
                assert!(request.contains("content-type: text/calendar; charset=utf-8"));
                assert!(request.contains("authorization: Basic "));
                assert!(request.ends_with("BEGIN:VCALENDAR"));
            }
        }
        // Already there is done.
        add("there").await.unwrap();
        assert!(matches!(
            add("refused").await,
            Err(CalendarError::WrongPassword)
        ));
        assert!(matches!(
            add("full").await,
            Err(CalendarError::Status { status: 507, .. })
        ));
    }

    #[tokio::test]
    async fn an_event_never_follows_a_redirect_to_a_server_not_trusted() {
        let (other, other_seen) = server(vec![("PUT", "/new/1.ics", 201, String::new())]).await;
        let (base, _) = server(vec![(
            "PUT",
            "/old/1.ics",
            301,
            format!("{other}/new/1.ics"),
        )])
        .await;
        let dav = CalDav::new("teo", "secret").unwrap();
        let err = dav
            .add(&format!("{base}/old/"), "1", "BEGIN:VCALENDAR")
            .await
            .unwrap_err();
        assert!(matches!(err, CalendarError::Untrusted(_)), "{err:?}");
        assert!(other_seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_feed_too_large_is_refused() {
        let start = "BEGIN:VCALENDAR\r\nX-WR-CALNAME:Work\r\n";
        let sized = |len: usize| format!("{start}{}", "x".repeat(len - start.len()));
        let (base, _) = server(vec![
            ("GET", "/fits.ics", 200, sized(MAX_FEED_BYTES)),
            ("GET", "/over.ics", 200, sized(MAX_FEED_BYTES + 1)),
        ])
        .await;
        let fits = feed(&format!("{base}/fits.ics")).await.unwrap();
        assert!(fits.events.is_empty());
        let err = feed(&format!("{base}/over.ics")).await.unwrap_err();
        assert!(
            matches!(&err, CalendarError::Protocol(m) if m.contains("larger than")),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn discovery_never_signs_in_to_a_server_an_answer_points_to() {
        let (other, other_seen) =
            server(vec![("PROPFIND", "/principals/teo/", 207, String::new())]).await;
        let other = other.replace("127.0.0.1", "localhost");
        let principal = format!(
            r#"<d:multistatus xmlns:d="DAV:"><d:response><d:href>/dav/</d:href><d:propstat><d:prop><d:current-user-principal><d:href>{other}/principals/teo/</d:href></d:current-user-principal></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#
        );
        let (base, _) = server(vec![("PROPFIND", "/dav/", 207, principal)]).await;
        let dav = CalDav::new("teo", "secret").unwrap();
        let err = dav
            .discover(&format!("{base}/dav/"), None)
            .await
            .unwrap_err();
        assert!(matches!(&err, CalendarError::Untrusted(_)), "{err:?}");
        assert!(other_seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_wrong_password_is_said_so() {
        let (base, _) = server(vec![("PROPFIND", "/dav/", 401, String::new())]).await;
        let dav = CalDav::new("teo", "nope").unwrap();
        assert!(matches!(
            dav.discover(&format!("{base}/dav/"), None).await,
            Err(CalendarError::WrongPassword)
        ));
    }

    fn plan(address: &str, mail_host: Option<&str>) -> crate::dav::Plan {
        crate::dav::plan(&SERVICE, address, mail_host, &Default::default())
    }

    fn allows(plan: &crate::dav::Plan, url: &str) -> bool {
        plan.trusted.allows(&Url::parse(url).unwrap())
    }

    #[test]
    fn discovery_tries_the_provider_then_the_mail_server_then_guesses() {
        let start = |url: &str, sure| Start {
            url: url.into(),
            sure,
        };
        // The mail server first, even on the email's own domain; only
        // then the domain's guesses, none of them sure.
        let p = plan("alex@example.com", Some("Mail.Example.com."));
        assert_eq!(
            p.starts,
            [
                start("https://mail.example.com/.well-known/caldav", false),
                start("https://example.com/.well-known/caldav", false),
                start("https://caldav.example.com/.well-known/caldav", false),
                start("https://caldav.example.com/", false),
            ]
        );
        // A mail server elsewhere: it and its subdomains, never its parent.
        let p = plan("alex@example.com", Some("mail.alice.example.net"));
        assert!(allows(
            &p,
            "https://mail.alice.example.net/.well-known/caldav"
        ));
        assert!(allows(&p, "https://dav.mail.alice.example.net/"));
        assert!(!allows(&p, "https://alice.example.net/"));
        assert!(!allows(&p, "https://example.net/"));
        // iCloud by the email, by the mail server, or typed: the
        // provider's servers, its shards included.
        for p in [
            plan("Alex@me.com", None),
            plan("alex@example.com", Some("imap.mail.me.com")),
            plan("https://caldav.icloud.com/", None),
            plan("caldav.icloud.com", None),
        ] {
            assert_eq!(p.starts[0], start("https://caldav.icloud.com/", true));
            assert!(allows(&p, "https://p42-caldav.icloud.com/123/calendars/"));
            assert!(!allows(&p, "https://icloud.com.evil.example/"));
        }
        assert_eq!(starts("alex@me.com"), ["https://caldav.icloud.com/"]);
    }

    #[test]
    fn a_domain_of_one_label_is_never_guessed_on() {
        // "alice@com" would otherwise try (and trust) caldav.com, a
        // stranger's server.
        for address in ["alice@com", "com", "alice@localhost", "COM."] {
            let p = plan(address, None);
            assert!(p.starts.is_empty(), "{address}: {:?}", p.starts);
            assert!(p.trusted.is_empty(), "{address}");
            assert!(!allows(&p, "https://caldav.com/"));
            assert!(!allows(&p, "https://com/.well-known/caldav"));
        }
        // A mail server of one label (a NAS at home) is still tried, as
        // its own origin, and nothing guessed beside it.
        let p = plan("alice@com", Some("nas"));
        assert_eq!(
            p.starts,
            [Start {
                url: "https://nas/.well-known/caldav".into(),
                sure: false
            }]
        );
        assert!(!allows(&p, "https://caldav.com/"));
        // Every start is one the rules trust, never trusted for being one.
        for p in [
            plan("alex@example.com", Some("mail.example.net")),
            plan("alex@me.com", None),
            plan("https://cloud.example.com/dav", None),
        ] {
            for s in &p.starts {
                assert!(allows(&p, &s.url), "{}", s.url);
            }
        }
    }

    /// A CalDAV client whose requests to these hosts reach the test
    /// servers on this computer.
    fn on(hosts: &[&str]) -> CalDav {
        let auth = Auth::Basic {
            username: "teo".into(),
            password: "secret".into(),
        };
        CalDav {
            dav: Dav::for_tests(&auth, hosts),
        }
    }

    const SHARDS: [&str; 3] = [
        "caldav.icloud.com",
        "p42-caldav.icloud.com",
        "p43-caldav.icloud.com",
    ];

    /// An iCloud-like account, each host a server on this computer: the
    /// typed server names the principal on one shard (p42), whose home
    /// lists a calendar there and one on another shard (p43).
    struct Icloud {
        front: String,
        home: String,
        work: String,
        p42: crate::dav::test_server::Seen,
        p43: crate::dav::test_server::Seen,
    }

    async fn icloud() -> Icloud {
        let ms = |inner: String| {
            format!(
                r#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">{inner}</d:multistatus>"#
            )
        };
        let cal = |href: &str, name: &str| {
            format!(
                r#"<d:response><d:href>{href}</d:href><d:propstat><d:prop><d:resourcetype><d:collection/><c:calendar/></d:resourcetype><d:displayname>{name}</d:displayname></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"#
            )
        };
        let (p43, p43_seen) = server(vec![
            ("REPORT", "/123/calendars/work/", 207, ms(String::new())),
            ("PROPFIND", "/moved/", 207, ms(String::new())),
        ])
        .await;
        let p43 = p43.replace("127.0.0.1", "p43-caldav.icloud.com");
        let work = format!("{p43}/123/calendars/work/");
        let (p42, p42_seen) = server(vec![
            (
                "PROPFIND",
                "/123/principal/",
                207,
                ms(r#"<d:response><d:href>/123/principal/</d:href><d:propstat><d:prop><c:calendar-home-set><d:href>/123/calendars/</d:href></c:calendar-home-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"#.into()),
            ),
            (
                "PROPFIND",
                "/123/calendars/",
                207,
                ms(cal("/123/calendars/home/", "Home") + &cal(&work, "Work")),
            ),
            ("REPORT", "/123/calendars/home/", 207, ms(String::new())),
            // The account moved to the other shard.
            ("REPORT", "/123/calendars/old/", 301, format!("{p43}/123/calendars/work/")),
        ])
        .await;
        let p42 = p42.replace("127.0.0.1", "p42-caldav.icloud.com");
        let (front, _) = server(vec![(
            "PROPFIND",
            "/",
            207,
            ms(format!(r#"<d:response><d:href>/</d:href><d:propstat><d:prop><d:current-user-principal><d:href>{p42}/123/principal/</d:href></d:current-user-principal></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"#)),
        )])
        .await;
        Icloud {
            front: format!("{}/", front.replace("127.0.0.1", "caldav.icloud.com")),
            home: format!("{p42}/123/calendars/"),
            work,
            p42: p42_seen,
            p43: p43_seen,
        }
    }

    fn signed_in(seen: &crate::dav::test_server::Seen) -> bool {
        let seen = seen.lock().unwrap();
        !seen.is_empty()
            && seen
                .iter()
                .all(|r| r.contains("authorization: Basic dGVvOnNlY3JldA=="))
    }

    #[tokio::test]
    async fn a_typed_provider_server_finds_calendars_on_its_other_shards() {
        let i = icloud().await;
        let found = on(&SHARDS).discover(&i.front, None).await.unwrap();
        assert_eq!(found.home, i.home);
        let urls: Vec<&str> = found.calendars.iter().map(|c| c.url.as_str()).collect();
        assert_eq!(urls, [format!("{}home/", i.home).as_str(), i.work.as_str()]);
        assert!(found.untrusted.is_empty());
        assert!(signed_in(&i.p42));
        // What it trusted is kept, the provider's domain with it.
        assert!(
            found.trust.lines().any(|l| l == "icloud.com"),
            "{}",
            found.trust
        );
    }

    #[tokio::test]
    async fn a_refresh_trusts_what_discovery_did_and_keeps_old_calendars() {
        let i = icloud().await;
        let found = on(&SHARDS).discover(&i.front, None).await.unwrap();
        // A refresh: a new client, the trust kept with the source.
        let dav = on(&SHARDS);
        dav.trust_saved(&i.home, &found.trust, None, None);
        let listing = dav.calendars(&i.home).await.unwrap();
        assert_eq!(listing.calendars, found.calendars);
        dav.events(&i.work, 0, 1).await.unwrap();
        assert!(signed_in(&i.p43));
        // A source connected before the trust was kept: its home's
        // provider is trusted all the same.
        let dav = on(&SHARDS);
        dav.trust_saved(&i.home, "", None, None);
        assert_eq!(dav.calendars(&i.home).await.unwrap(), listing);
        // And a calendar kept from back then, on a server no rule
        // trusts, stays listed and readable.
        let dav = on(&SHARDS);
        dav.trust_kept(&i.work);
        let listing = dav.calendars(&i.home).await.unwrap();
        assert_eq!(listing.calendars.len(), 2);
        assert!(listing.untrusted.is_empty());
        // Without any of it, the calendar elsewhere is said, never
        // silently left out.
        let dav = on(&SHARDS);
        let listing = dav.calendars(&i.home).await.unwrap();
        assert_eq!(listing.calendars.len(), 1);
        assert_eq!(listing.untrusted, std::slice::from_ref(&i.work));
    }

    #[tokio::test]
    async fn a_shard_move_keeps_the_sign_in_only_where_trusted() {
        let i = icloud().await;
        let old = i.home.replace("/calendars/", "/calendars/old/");
        let dav = on(&SHARDS);
        dav.trust_saved(&i.home, "", None, None);
        dav.events(&old, 0, 1).await.unwrap();
        assert!(signed_in(&i.p43));
        // Not trusted there: the refusal that follows is not a wrong
        // password.
        let (p43_refuses, _) = server(vec![("REPORT", "/x/", 401, String::new())]).await;
        let (start, _) = server(vec![(
            "REPORT",
            "/start/",
            301,
            format!("{}/x/", p43_refuses.replace("127.0.0.1", "localhost")),
        )])
        .await;
        let dav = on(&[]);
        let err = dav
            .events(&format!("{start}/start/"), 0, 1)
            .await
            .unwrap_err();
        assert!(matches!(err, CalendarError::Untrusted(_)), "{err:?}");
    }

    #[tokio::test]
    async fn a_refused_sign_in_where_discovery_only_guessed_does_not_stop_it() {
        let (base, _) = server(vec![
            ("PROPFIND", "/guess/", 401, String::new()),
            ("PROPFIND", "/none/", 404, String::new()),
        ])
        .await;
        let i = icloud().await;
        let dav = on(&SHARDS);
        dav.dav.trust_origin(&base);
        dav.dav.trust(&plan(&i.front, None).trusted);
        let start = |url: String, sure| Start { url, sure };
        let found = dav
            .discover_among(
                "a",
                &[
                    start(format!("{base}/guess/"), false),
                    start(i.front.clone(), false),
                ],
            )
            .await;
        assert_eq!(found.unwrap().calendars.len(), 2);
        assert!(matches!(
            dav.discover_among(
                "a",
                &[
                    start(format!("{base}/guess/"), false),
                    start(format!("{base}/none/"), false)
                ]
            )
            .await,
            Err(CalendarError::WrongPassword)
        ));
        assert!(matches!(
            dav.discover_among(
                "a",
                &[
                    start(format!("{base}/guess/"), true),
                    start(i.front.clone(), false)
                ]
            )
            .await,
            Err(CalendarError::WrongPassword)
        ));
    }

    #[test]
    fn where_to_look() {
        assert_eq!(starts("teo@icloud.com"), ["https://caldav.icloud.com/"]);
        assert_eq!(
            starts("https://cloud.example.com/dav"),
            ["https://cloud.example.com/dav"]
        );
        assert_eq!(
            starts("m@studio.it")[0],
            "https://studio.it/.well-known/caldav"
        );
        assert_eq!(
            feed_url("webcal://example.com/h.ics"),
            "https://example.com/h.ics"
        );
        assert!(offers_calendar("Teo@iCloud.com"));
        assert!(!offers_calendar("matteo@posta.it"));
        assert_eq!(utc(0), "19700101T000000Z");
    }

    const SAMPLE_ICS: &str =
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nX-WR-CALNAME:Holidays\r\nEND:VCALENDAR\r\n";

    #[test]
    fn feed_redirects_never_downgrade_or_carry_credentials() {
        let https = Url::parse("https://cal.example/a.ics").unwrap();
        let http = Url::parse("http://cal.example/a.ics").unwrap();
        let file = Url::parse("file:///etc/passwd").unwrap();
        let creds = Url::parse("https://u:p@cal.example/a.ics").unwrap();
        assert!(check_feed_url(&https, None).is_ok());
        assert!(check_feed_url(&http, None).is_ok());
        assert!(check_feed_url(&file, None).is_err());
        assert!(check_feed_url(&https, Some(&http)).is_ok());
        assert!(check_feed_url(&http, Some(&https)).is_err());
        assert!(check_feed_url(&file, Some(&https)).is_err());
        assert!(check_feed_url(&creds, Some(&https)).is_err());
    }

    #[tokio::test]
    async fn feed_allows_lan_redirects_but_caps_hops_and_size() {
        use crate::safe_http::tests::{ok, redirect, serve};
        // A LAN/loopback feed works and follows a relative redirect.
        let (port, seen) = serve(vec![redirect("/cal.ics", 302), ok(SAMPLE_ICS)]).await;
        let got = feed(&format!("http://127.0.0.1:{port}/start.ics"))
            .await
            .unwrap();
        assert_eq!(got.name.as_deref(), Some("Holidays"));
        assert_eq!(seen.lock().unwrap().len(), 2);

        // More than MAX_FEED_REDIRECTS hops is refused.
        let mut hops = vec![redirect("/next", 302); MAX_FEED_REDIRECTS + 1];
        hops.push(ok(SAMPLE_ICS));
        let (port, _) = serve(hops).await;
        let err = feed(&format!("http://127.0.0.1:{port}/start.ics"))
            .await
            .unwrap_err();
        assert!(matches!(err, CalendarError::Protocol(_)), "{err:?}");

        // A body larger than the cap is refused.
        let (port, _) = serve(vec![ok(SAMPLE_ICS)]).await;
        let lan_client = crate::tls::http_client()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .referer(false)
            .build()
            .unwrap();
        let err = feed_with(
            Url::parse(&format!("http://127.0.0.1:{port}/cal.ics")).unwrap(),
            &lan_client,
            |r| crate::safe_http::SafeClient::new(r, None),
            false,
            10,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, CalendarError::Protocol(_)), "{err:?}");
    }

    #[tokio::test]
    async fn public_feed_redirect_cannot_reach_local_network() {
        use crate::safe_http::tests::{ok, redirect, serve};
        // When a public feed redirects into the local network, SafeClient
        // blocks it before connecting.
        let (target_port, target_seen) = serve(vec![ok(SAMPLE_ICS)]).await;
        let (port, _) = serve(vec![redirect(
            &format!("http://127.0.0.1:{target_port}/secret.ics"),
            302,
        )])
        .await;
        let lan_client = crate::tls::http_client()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .referer(false)
            .build()
            .unwrap();
        let err = feed_with(
            Url::parse(&format!("http://127.0.0.1:{port}/public.ics")).unwrap(),
            &lan_client,
            |r| crate::safe_http::SafeClient::new(r, None),
            true,
            MAX_FEED_BYTES,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, CalendarError::Protocol(_)), "{err:?}");
        assert!(target_seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn feed_url_credentials_stay_same_origin_and_never_leak_in_errors() {
        use crate::safe_http::tests::{ok, redirect, serve_logging};
        // Basic YWxpY2U6aHVudGVyMg== is "alice:hunter2".
        let expected_auth = "authorization: Basic YWxpY2U6aHVudGVyMg==";

        // 1. Relative same-origin redirect keeps Basic auth.
        let (port, _, full) = serve_logging(vec![redirect("/cal.ics", 302), ok(SAMPLE_ICS)]).await;
        let got = feed(&format!("http://alice:hunter2@127.0.0.1:{port}/start.ics"))
            .await
            .unwrap();
        assert_eq!(got.name.as_deref(), Some("Holidays"));
        {
            let reqs = full.lock().unwrap();
            assert_eq!(reqs.len(), 2);
            assert!(
                reqs.iter().all(|r| r
                    .to_ascii_lowercase()
                    .contains(&expected_auth.to_ascii_lowercase())),
                "{reqs:?}"
            );
        }

        // 2. Absolute same-origin redirect keeps Basic auth.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let same_port = listener.local_addr().unwrap().port();
        let abs_reqs = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let abs_reqs_bg = abs_reqs.clone();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let answers = [
                redirect(&format!("http://127.0.0.1:{same_port}/next.ics"), 302),
                ok(SAMPLE_ICS),
            ];
            for answer in answers {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = socket.read(&mut buf).await.unwrap();
                abs_reqs_bg
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf[..n]).into_owned());
                let _ = socket.write_all(answer.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        let got = feed(&format!(
            "http://alice:hunter2@127.0.0.1:{same_port}/start.ics"
        ))
        .await
        .unwrap();
        assert_eq!(got.name.as_deref(), Some("Holidays"));
        {
            let reqs = abs_reqs.lock().unwrap();
            assert_eq!(reqs.len(), 2);
            assert!(
                reqs.iter().all(|r| r
                    .to_ascii_lowercase()
                    .contains(&expected_auth.to_ascii_lowercase())),
                "{reqs:?}"
            );
        }

        // 3. Cross-origin redirect drops Basic auth.
        let (other_port, _, other_full) = serve_logging(vec![ok(SAMPLE_ICS)]).await;
        let (port, _, first_full) = serve_logging(vec![redirect(
            &format!("http://127.0.0.1:{other_port}/public.ics"),
            302,
        )])
        .await;
        let got = feed(&format!("http://alice:hunter2@127.0.0.1:{port}/start.ics"))
            .await
            .unwrap();
        assert_eq!(got.name.as_deref(), Some("Holidays"));
        assert!(first_full.lock().unwrap()[0]
            .to_ascii_lowercase()
            .contains(&expected_auth.to_ascii_lowercase()));
        assert!(!other_full.lock().unwrap()[0]
            .to_ascii_lowercase()
            .contains("authorization:"));

        // 4. Redirect Location supplying credentials is refused, and error
        // output never leaks credentials.
        let (port, _, _) = serve_logging(vec![redirect(
            "http://evil:topsecret@127.0.0.1/cal.ics",
            302,
        )])
        .await;
        let err = feed(&format!("http://alice:hunter2@127.0.0.1:{port}/start.ics"))
            .await
            .unwrap_err()
            .to_string();
        assert!(!err.contains("evil"), "{err}");
        assert!(!err.contains("topsecret"), "{err}");
        assert!(!err.contains("alice"), "{err}");
        assert!(!err.contains("hunter2"), "{err}");

        // 5. Status error on an authenticated URL never leaks credentials.
        let (port, _, _) = serve_logging(vec![
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
        ])
        .await;
        let err = feed(&format!(
            "http://alice:hunter2@127.0.0.1:{port}/missing.ics"
        ))
        .await
        .unwrap_err()
        .to_string();
        assert!(!err.contains("alice"), "{err}");
        assert!(!err.contains("hunter2"), "{err}");
    }

    #[tokio::test]
    async fn feed_decodes_iso_8859_1_lossily() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            // ISO-8859-1 0xE9 ('é') inside X-WR-CALNAME.
            let mut body = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nX-WR-CALNAME:Caf".to_vec();
            body.push(0xE9);
            body.extend_from_slice(b"\r\nEND:VCALENDAR\r\n");
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/calendar; charset=iso-8859-1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = socket.write_all(head.as_bytes()).await;
            let _ = socket.write_all(&body).await;
            let _ = socket.shutdown().await;
        });
        let got = feed(&format!("http://127.0.0.1:{port}/latin1.ics"))
            .await
            .unwrap();
        assert!(got.name.as_deref().unwrap_or("").starts_with("Caf"));
    }

    #[test]
    fn feed_percent_decode_preserves_special_chars_and_utf8() {
        use base64::Engine;
        assert_eq!(percent_decode("a&b%26c+d%25e%C3%A9"), "a&b&c+d%eé");
        let mut url =
            Url::parse("https://a&b%26+u%25%C3%A9:p&q%26+r%25%C3%A9@cal.example/cal.ics").unwrap();
        let auth = take_url_auth(&mut url).unwrap();
        assert_eq!(url.as_str(), "https://cal.example/cal.ics");
        let expected = base64::engine::general_purpose::STANDARD.encode("a&b&+u%é:p&q&+r%é");
        assert_eq!(auth.to_str().unwrap(), format!("Basic {expected}"));
    }

    #[tokio::test]
    async fn feed_unsupported_scheme_error_omits_raw_url() {
        // Missing scheme makes Url::parse treat "alice:" as the scheme and
        // "hunter2@host/cal.ics" as the path; neither may appear in the error.
        let err = feed("alice:hunter2@host/cal.ics")
            .await
            .unwrap_err()
            .to_string();
        assert!(!err.contains("alice"), "{err}");
        assert!(!err.contains("hunter2"), "{err}");
    }
}
