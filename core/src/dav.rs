//! WebDAV, as CalDAV (`calendar.rs`) and CardDAV (`carddav.rs`) speak it:
//! requests that follow redirects by hand, keeping the method and never
//! carrying the sign-in outside the servers trusted for it, with the
//! certificates of the mail account trusted; and the few XML helpers both
//! read answers with.
//!
//! Which servers may get the sign-in is decided here, once for every
//! request: an address the caller confirmed (its origin), or an https
//! address on a domain the caller named (see [`plan`]: the email's
//! domain, the mail server, a known provider's; never a parent domain
//! found by guessing). Addresses a server hands back (a
//! redirect, an href in its XML) are only followed within that set: a
//! request elsewhere is refused before it is made, and a redirect
//! elsewhere ends the request as untrusted, without following it.

use std::sync::Mutex;
use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::{Method, StatusCode};
use roxmltree::{Document, Node};
use url::Url;

pub const DAV: &str = "DAV:";

/// The most an answer may weigh. A server that sends more is refused
/// rather than read into memory. Smaller in tests, to check it cheaply.
const MAX_BODY: usize = if cfg!(test) { 1 << 20 } else { 64 << 20 };

/// How a request signs in.
#[derive(Clone)]
pub enum Auth {
    /// A user name and password (or app password).
    Basic { username: String, password: String },
    /// An OAuth access token, for providers that take one (Google's
    /// CardDAV).
    Bearer(String),
}

impl std::fmt::Debug for Auth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the password or the token.
        match self {
            Self::Basic { username, .. } => write!(f, "Basic({username})"),
            Self::Bearer(_) => f.write_str("Bearer"),
        }
    }
}

impl Auth {
    fn header(&self) -> String {
        use base64::Engine;
        match self {
            Self::Basic { username, password } => format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"))
            ),
            Self::Bearer(token) => format!("Bearer {token}"),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DavError {
    /// The server refused the sign-in (401).
    #[error("wrong user name or password")]
    WrongPassword,
    #[error("can't reach {url}: {detail}")]
    Connect { url: String, detail: String },
    /// The server's certificate was refused. For a mail account's
    /// server, the certificates trusted for the account count.
    #[error("{0}")]
    Certificate(Box<crate::tls::Refused>),
    #[error("unexpected answer: {0}")]
    Protocol(String),
    /// An address outside the servers trusted with the sign-in: no
    /// request was made.
    #[error("{0} is not on a server trusted with the sign-in")]
    Untrusted(String),
}

pub type Result<T> = std::result::Result<T, DavError>;

/// A host as the trust rules compare it: IDNA ToASCII and lowercase,
/// without the final dot; an IPv6 address may come without brackets.
/// None for what is not a host, or a name with an empty label.
pub fn parse_host(host: &str) -> Option<url::Host<String>> {
    let host = host.trim();
    let host = host.strip_suffix('.').unwrap_or(host);
    if host.is_empty() || host.starts_with('.') {
        return None;
    }
    let parsed = if host.contains(':') && !host.starts_with('[') {
        url::Host::parse(&format!("[{host}]"))
    } else {
        url::Host::parse(host)
    }
    .ok()?;
    match &parsed {
        url::Host::Domain(d) if d.is_empty() || d.split('.').any(str::is_empty) => None,
        _ => Some(parsed),
    }
}

/// A domain name as the trust rules compare it (see [`parse_host`]);
/// None for an IP address.
pub fn domain_name(host: &str) -> Option<String> {
    match parse_host(host)? {
        url::Host::Domain(d) => Some(d),
        _ => None,
    }
}

/// The servers trusted with the sign-in.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Trusted {
    /// Exact origins (scheme, host, port), as the caller confirmed them.
    origins: Vec<url::Origin>,
    /// Domain names (see [`domain_name`]): an https address on one of
    /// them or a subdomain, on any port.
    domains: Vec<String>,
    /// Tests only: plain http counts as https for domains, so a test
    /// server can stand for a provider's sibling hosts.
    #[cfg(test)]
    plain_http: bool,
}

impl Trusted {
    pub fn add_origin(&mut self, url: &str) {
        if let Ok(u) = Url::parse(url.trim()) {
            let origin = u.origin();
            if origin.is_tuple() && !self.origins.contains(&origin) {
                self.origins.push(origin);
            }
        }
    }

    /// Trusts a domain name and its subdomains, over https. An IP address
    /// or a bare top-level domain is refused (false).
    pub fn add_domain(&mut self, domain: &str) -> bool {
        match domain_name(domain) {
            // A bare top-level domain ("com") would trust half the web.
            Some(d) if d.contains('.') => {
                if !self.domains.contains(&d) {
                    self.domains.push(d);
                }
                true
            }
            _ => false,
        }
    }

    /// Trusts a server named by its host alone (a mail server): a domain
    /// name with its subdomains, never its parent; an IP address or a
    /// name of one label only as its https origin.
    pub fn add_host(&mut self, host: &str) {
        match parse_host(host) {
            Some(url::Host::Domain(d)) if d.contains('.') => {
                self.add_domain(&d);
            }
            Some(h) => self.add_origin(&format!("https://{h}/")),
            None => {}
        }
    }

    /// Adds everything another set trusts.
    pub fn merge(&mut self, other: &Trusted) {
        for o in &other.origins {
            if !self.origins.contains(o) {
                self.origins.push(o.clone());
            }
        }
        for d in &other.domains {
            if !self.domains.contains(d) {
                self.domains.push(d.clone());
            }
        }
    }

    /// The set as text, to keep with what discovery found: one origin or
    /// domain a line.
    pub fn to_text(&self) -> String {
        self.origins
            .iter()
            .map(url::Origin::ascii_serialization)
            .chain(self.domains.iter().cloned())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// A set kept with [`Self::to_text`].
    pub fn from_text(text: &str) -> Self {
        let mut t = Self::default();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if line.contains("://") {
                t.add_origin(line);
            } else {
                t.add_domain(line);
            }
        }
        t
    }

    pub fn is_empty(&self) -> bool {
        self.origins.is_empty() && self.domains.is_empty()
    }

    /// The set without its origins that aren't https (domains only ever
    /// count over https).
    fn https_only(mut self) -> Self {
        self.origins
            .retain(|o| matches!(o, url::Origin::Tuple(scheme, ..) if scheme == "https"));
        self
    }

    pub fn allows(&self, url: &Url) -> bool {
        if self.origins.contains(&url.origin()) {
            return true;
        }
        #[cfg(test)]
        let https = url.scheme() == "https" || (self.plain_http && url.scheme() == "http");
        #[cfg(not(test))]
        let https = url.scheme() == "https";
        https
            && matches!(url.host(), Some(url::Host::Domain(_)))
            && url
                .host_str()
                .is_some_and(|host| self.domains.iter().any(|d| within(host, d)))
    }
}

/// Whether `host` is `domain` or one of its subdomains, both compared as
/// [`domain_name`] gives them; never for an IP address.
pub fn within(host: &str, domain: &str) -> bool {
    let (Some(host), Some(domain)) = (domain_name(host), domain_name(domain)) else {
        return false;
    };
    host == domain
        || host
            .strip_suffix(&domain)
            .is_some_and(|rest| rest.ends_with('.'))
}

/// What a discovery protocol (CalDAV, CardDAV) needs to plan where to
/// look: its well-known name and the known providers' servers.
pub struct Service {
    /// "caldav" or "carddav", as in `/.well-known/carddav`.
    pub well_known: &'static str,
    /// For an email domain of a known provider: its server, and the
    /// domain its servers live on (iCloud answers from `pNN-…icloud.com`).
    pub provider: fn(&str) -> Option<(&'static str, &'static str)>,
    /// A subdomain servers of this kind often use ("caldav"), tried on
    /// the email's domain after its well-known address.
    pub subdomain: Option<&'static str>,
}

impl Service {
    /// The known provider of a host (a mail server's, a server typed by
    /// the person): the provider of the host or of one of its parents,
    /// or the provider whose servers it is on. An explicit list only:
    /// no parent domain is trusted by guessing.
    fn provider_of(&self, host: &str) -> Option<(&'static str, &'static str)> {
        let host = domain_name(host)?;
        let mut rest = host.as_str();
        loop {
            if let Some(p) = (self.provider)(rest) {
                return Some(p);
            }
            match rest.split_once('.') {
                Some((_, parent)) if parent.contains('.') => rest = parent,
                _ => break,
            }
        }
        PROVIDER_EMAIL_DOMAINS
            .iter()
            .filter_map(|d| (self.provider)(d))
            .find(|(_, servers)| within(&host, servers))
    }
}

/// Email domains of the known providers, to find which one a server
/// typed by the person belongs to.
const PROVIDER_EMAIL_DOMAINS: &[&str] = &[
    "icloud.com",
    "fastmail.com",
    "mailbox.org",
    "gmx.net",
    "web.de",
    "gmail.com",
];

/// A place to look for a service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    pub url: String,
    /// A known provider's server or the address typed by the person: a
    /// refused sign-in there means the password is wrong. Elsewhere it
    /// may only be a server that is not this account's, and the search
    /// goes on.
    pub sure: bool,
}

/// Where discovery looks, in order, and the servers that may get the
/// sign-in on the way.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub starts: Vec<Start>,
    pub trusted: Trusted,
}

impl Plan {
    fn add(&mut self, url: String, sure: bool) {
        if !self.starts.iter().any(|s| s.url == url) {
            self.starts.push(Start { url, sure });
        }
    }
}

/// The domain part of an email address (or the address itself).
pub fn domain_of(address: &str) -> &str {
    let address = address.trim();
    address
        .rsplit_once('@')
        .map_or(address, |(_, d)| d)
        .trim_end_matches('/')
}

/// The plan for an address, `mail_host` being the account's IMAP (or
/// JMAP) server.
///
/// A URL typed by the person is tried alone, trusting its origin, its
/// host with its subdomains, and the known provider it is on. Else, in
/// order: the known providers of the email's domain and of the mail
/// server; the mail server itself, whatever its domain; the email
/// domain's well-known address (and the service's subdomain); then what
/// DNS says (`srv`, by domain), kept only when it points to a server
/// already trusted. Trusted: the email's domain and its subdomains, the
/// mail server and its subdomains (an IP address only as its origin),
/// the providers' domains. Never a parent domain: `mail.example.net`
/// does not make `example.net` trusted.
pub fn plan(
    service: &Service,
    address: &str,
    mail_host: Option<&str>,
    srv: &std::collections::HashMap<String, Vec<String>>,
) -> Plan {
    let address = address.trim();
    let mut plan = Plan::default();
    if address.contains("://") {
        plan.add(address.to_owned(), true);
        plan.trusted.add_origin(address);
        if let Some(host) = Url::parse(address)
            .ok()
            .and_then(|u| u.host_str().and_then(domain_name))
        {
            plan.trusted.add_domain(&host);
            if let Some((_, servers)) = service.provider_of(&host) {
                plan.trusted.add_domain(servers);
            }
        }
        return plan;
    }
    let Some(domain) = domain_name(domain_of(address)) else {
        return plan;
    };
    let host = mail_host.and_then(parse_host);
    let host_domain = match &host {
        Some(url::Host::Domain(d)) => Some(d.clone()),
        _ => None,
    };
    plan.trusted.add_domain(&domain);
    // The provider of the email's domain, or of a server named in its
    // place ("caldav.icloud.com" typed without https://).
    let own = service.provider_of(&domain);
    let mail_provider = host_domain.as_deref().and_then(|h| service.provider_of(h));
    for (url, servers) in [own, mail_provider].into_iter().flatten() {
        plan.add(url.to_owned(), true);
        plan.trusted.add_origin(url);
        plan.trusted.add_domain(servers);
    }
    if let Some(host) = &host {
        plan.trusted.add_host(&host.to_string());
        if mail_provider.is_none() {
            plan.add(
                format!("https://{host}/.well-known/{}", service.well_known),
                false,
            );
        }
    }
    // A domain of one label ("com", "localhost") is never trusted: no
    // server is guessed on it, nor under it ("caldav.com").
    if own.is_none() && domain.contains('.') {
        plan.add(
            format!("https://{domain}/.well-known/{}", service.well_known),
            false,
        );
        if let Some(sub) = service.subdomain {
            plan.add(
                format!("https://{sub}.{domain}/.well-known/{}", service.well_known),
                false,
            );
            plan.add(format!("https://{sub}.{domain}/"), false);
        }
    }
    // DNS without DNSSEC can be forged: its answer counts only on the
    // servers already trusted.
    for d in [Some(&domain), host_domain.as_ref()].into_iter().flatten() {
        for url in srv.get(d).into_iter().flatten() {
            if Url::parse(url).is_ok_and(|u| plan.trusted.allows(&u)) {
                plan.add(url.clone(), false);
            }
        }
    }
    // A start is only ever where the rules above trust the sign-in:
    // being tried never makes a server trusted.
    let trusted = &plan.trusted;
    plan.starts
        .retain(|s| Url::parse(&s.url).is_ok_and(|u| trusted.allows(&u)));
    plan
}

/// What to trust again for something discovery found before, kept on this
/// device: `trust` as [`Trusted::to_text`] gave it; for one kept without
/// it, what [`plan`] trusts for its `home` typed as an address, and for
/// the account's `email` and `mail_host`. Never an origin that isn't
/// https, whatever was kept: a redirect could then take the sign-in from
/// https to plain http.
pub fn saved_trust(
    service: &Service,
    home: &str,
    trust: &str,
    email: Option<&str>,
    mail_host: Option<&str>,
) -> Trusted {
    let mut saved = Trusted::from_text(trust);
    if saved.is_empty() {
        let none = Default::default();
        saved = plan(service, home, None, &none).trusted;
        if let Some(email) = email {
            saved.merge(&plan(service, email, mail_host, &none).trusted);
        }
    }
    saved.https_only()
}

/// The domains DNS is asked about for an address: the email's domain and
/// the mail server's name, normalized as [`plan`] takes them. None for a
/// typed URL, nor for an email domain of one label ("com"): [`plan`]
/// never trusts one, so what DNS says of it could not be used.
pub fn dns_domains(address: &str, mail_host: Option<&str>) -> Vec<String> {
    if address.contains("://") {
        return Vec::new();
    }
    let mut out: Vec<String> = domain_name(domain_of(address))
        .filter(|d| d.contains('.'))
        .into_iter()
        .collect();
    if let Some(h) = mail_host.and_then(domain_name) {
        if !out.contains(&h) {
            out.push(h);
        }
    }
    out
}

/// A server's final answer, after redirects: always one reached with the
/// sign-in all the way (see [`Dav::send`]).
#[derive(Debug)]
pub struct Answer {
    /// The address that answered.
    pub url: String,
    pub status: StatusCode,
    pub etag: Option<String>,
    pub body: String,
}

/// A signed-in WebDAV client.
pub struct Dav {
    http: reqwest::Client,
    authorization: String,
    refused: crate::tls::Refusals,
    /// Where requests (and the sign-in) may go; nowhere at first.
    trusted: Mutex<Trusted>,
}

impl Dav {
    /// A client that signs in with `auth`, also trusting the certificates
    /// in `pins`: those of the mail account the server belongs to.
    pub fn new(auth: &Auth, pins: &[crate::tls::Pin]) -> Result<Self> {
        let (http, refused) = crate::tls::http_client_pinned(pins);
        let http = http
            .timeout(Duration::from_secs(30))
            // Redirects are followed here, keeping PROPFIND a PROPFIND.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| DavError::Protocol(e.to_string()))?;
        Ok(Self {
            http,
            refused,
            authorization: auth.header(),
            trusted: Mutex::new(Trusted::default()),
        })
    }

    /// Trusts the origin of an address the caller confirmed (typed by
    /// the person, kept from an earlier discovery).
    pub fn trust_origin(&self, url: &str) {
        self.trusted.lock().expect("not poisoned").add_origin(url);
    }

    /// Trusts https addresses on a domain and its subdomains.
    pub fn trust_domain(&self, domain: &str) {
        self.trusted
            .lock()
            .expect("not poisoned")
            .add_domain(domain);
    }

    /// Trusts everything in `trusted` too.
    pub fn trust(&self, trusted: &Trusted) {
        self.trusted.lock().expect("not poisoned").merge(trusted);
    }

    /// What is trusted now, to keep with what discovery found.
    pub fn trusted(&self) -> Trusted {
        self.trusted.lock().expect("not poisoned").clone()
    }

    /// Tests only: a client that reaches `hosts` on this computer (each
    /// at the port its URL names), over plain http taken as https for
    /// trusted domains, so a test server can stand for a provider's
    /// sibling hosts.
    #[cfg(test)]
    pub(crate) fn for_tests(auth: &Auth, hosts: &[&str]) -> Self {
        let mut http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none());
        for host in hosts {
            http = http.resolve(host, std::net::SocketAddr::from(([127, 0, 0, 1], 0)));
        }
        let trusted = Trusted {
            plain_http: true,
            ..Trusted::default()
        };
        Self {
            http: http.build().unwrap(),
            refused: crate::tls::Refusals::default(),
            authorization: auth.header(),
            trusted: Mutex::new(trusted),
        }
    }

    /// Tests only: whether plain http stands for https.
    #[cfg(test)]
    pub(crate) fn plain_http_for_tests(&self) -> bool {
        self.trusted.lock().expect("not poisoned").plain_http
    }

    /// Whether a request to this address may be made, signed in.
    pub fn allows(&self, url: &str) -> bool {
        Url::parse(url).is_ok_and(|u| self.allows_url(&u))
    }

    fn allows_url(&self, url: &Url) -> bool {
        self.trusted.lock().expect("not poisoned").allows(url)
    }

    #[cfg(test)]
    pub(crate) fn authorization(&self) -> &str {
        &self.authorization
    }

    /// A request that failed: a refused certificate, or no answer.
    pub fn failed(&self, url: &str, e: reqwest::Error) -> DavError {
        match self.refused.take() {
            Some(r) => DavError::Certificate(Box::new(r)),
            None => connect(url, e),
        }
    }

    /// The HTTP client, signed-in requests are made with [`Self::sign`].
    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    /// Adds the sign-in to a request to `url`, refused when `url` is
    /// not trusted with it.
    pub fn sign(
        &self,
        url: &str,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::RequestBuilder> {
        if !self.allows(url) {
            return Err(DavError::Untrusted(url.to_owned()));
        }
        Ok(request.header(reqwest::header::AUTHORIZATION, &self.authorization))
    }

    /// A WebDAV request, following redirects with the same method. A
    /// refused sign-in (401) is an error; every other final answer is
    /// given back with its status, for the caller to judge. An address
    /// not trusted is refused before any request; a redirect out of the
    /// trusted servers is `Untrusted`, and not followed: nothing at its
    /// end (a captive portal's page, a parked domain's empty listing, a
    /// forged one, a refusal that says nothing of the password, even a
    /// bounce back to a trusted server) may become data, and the sign-in
    /// never leaves.
    pub async fn send(
        &self,
        method: &str,
        url: &str,
        depth: Option<&str>,
        body: &str,
    ) -> Result<Answer> {
        let method =
            Method::from_bytes(method.as_bytes()).map_err(|e| DavError::Protocol(e.to_string()))?;
        let mut headers = HeaderMap::new();
        if let Some(depth) = depth {
            let depth =
                HeaderValue::from_str(depth).map_err(|e| DavError::Protocol(e.to_string()))?;
            headers.insert("Depth", depth);
        }
        if !body.is_empty() {
            headers.insert(
                reqwest::header::CONTENT_TYPE,
                HeaderValue::from_static("application/xml; charset=utf-8"),
            );
        }
        self.follow(method, url, headers, body).await
    }

    /// Puts something new at `url`, unless something is there already (the
    /// answer is then 412). Redirects are followed as [`Self::send`] does,
    /// each hop with the same method, `Content-Type`, `If-None-Match` and
    /// body, and never out of the trusted servers.
    pub async fn put_new(&self, url: &str, content_type: &str, body: &str) -> Result<Answer> {
        let content_type =
            HeaderValue::from_str(content_type).map_err(|e| DavError::Protocol(e.to_string()))?;
        let headers = HeaderMap::from_iter([
            (reqwest::header::CONTENT_TYPE, content_type),
            (
                reqwest::header::IF_NONE_MATCH,
                HeaderValue::from_static("*"),
            ),
        ]);
        self.follow(Method::PUT, url, headers, body).await
    }

    /// The request of [`Self::send`] and [`Self::put_new`], signed in and
    /// made again at each address a redirect gives.
    async fn follow(
        &self,
        method: Method,
        url: &str,
        headers: HeaderMap,
        body: &str,
    ) -> Result<Answer> {
        let first = Url::parse(url).map_err(|e| DavError::Protocol(e.to_string()))?;
        if !self.allows_url(&first) {
            return Err(DavError::Untrusted(url.to_owned()));
        }
        let mut url = url.to_owned();
        for _ in 0..6 {
            let mut request = self
                .http
                .request(method.clone(), &url)
                .headers(headers.clone())
                .header(reqwest::header::AUTHORIZATION, &self.authorization);
            if !body.is_empty() {
                request = request.body(body.to_owned());
            }
            let mut response = request.send().await.map_err(|e| self.failed(&url, e))?;
            let status = response.status();
            // 303 answers a write that was done with a page to read: not
            // somewhere to write it again.
            let elsewhere = status == StatusCode::SEE_OTHER && method == Method::PUT;
            if status.is_redirection() && !elsewhere {
                let Some(next) = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|l| l.to_str().ok())
                else {
                    break;
                };
                let next = response
                    .url()
                    .join(next)
                    .map_err(|e| DavError::Protocol(e.to_string()))?;
                // Never out of the trusted servers (a change of scheme,
                // host or port to one not trusted).
                if !self.allows_url(&next) {
                    return Err(DavError::Untrusted(next.into()));
                }
                url = next.into();
                continue;
            }
            if status == StatusCode::UNAUTHORIZED {
                return Err(DavError::WrongPassword);
            }
            let etag = response
                .headers()
                .get(reqwest::header::ETAG)
                .and_then(|e| e.to_str().ok())
                .map(str::to_owned);
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|e| self.failed(&url, e))? {
                if bytes.len() + chunk.len() > MAX_BODY {
                    return Err(DavError::Protocol(format!(
                        "the answer from {url} is larger than {MAX_BODY} bytes"
                    )));
                }
                bytes.extend_from_slice(&chunk);
            }
            return Ok(Answer {
                url,
                status,
                etag,
                body: String::from_utf8_lossy(&bytes).into_owned(),
            });
        }
        Err(DavError::Protocol(format!("too many redirects from {url}")))
    }
}

pub fn connect(url: &str, e: reqwest::Error) -> DavError {
    DavError::Connect {
        url: url.to_owned(),
        detail: e.to_string(),
    }
}

pub fn parse(body: &str) -> Result<Document<'_>> {
    Document::parse(body).map_err(|e| DavError::Protocol(e.to_string()))
}

pub fn child<'a, 'i>(node: Node<'a, 'i>, ns: &str, name: &str) -> Option<Node<'a, 'i>> {
    node.children()
        .find(|n| n.tag_name().namespace() == Some(ns) && n.tag_name().name() == name)
}

pub fn children<'a, 'i: 'a>(
    node: Node<'a, 'i>,
    ns: &'a str,
    name: &'a str,
) -> impl Iterator<Item = Node<'a, 'i>> + 'a {
    node.children()
        .filter(move |n| n.tag_name().namespace() == Some(ns) && n.tag_name().name() == name)
}

/// The first href inside a property, wherever it is in the answer.
pub fn href_in(doc: &Document, ns: &str, property: &str) -> Option<String> {
    doc.descendants()
        .filter(|n| n.tag_name().namespace() == Some(ns) && n.tag_name().name() == property)
        .find_map(|p| child(p, DAV, "href").and_then(|h| h.text()))
        .map(|h| h.trim().to_owned())
        .filter(|h| !h.is_empty())
}

/// The prop of a response's "200 OK" propstat.
pub fn ok_prop<'a, 'i>(response: Node<'a, 'i>) -> Option<Node<'a, 'i>> {
    children(response, DAV, "propstat")
        .find(|p| {
            child(*p, DAV, "status")
                .and_then(|s| s.text())
                .is_none_or(|s| s.contains(" 200"))
        })
        .and_then(|p| child(p, DAV, "prop"))
}

/// The text of a property in a prop, trimmed; None when empty.
pub fn text_of(prop: Node, ns: &str, name: &str) -> Option<String> {
    child(prop, ns, name)
        .and_then(|n| n.text())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
}

pub fn join(base: &str, href: &str) -> String {
    match Url::parse(base).and_then(|b| b.join(href)) {
        Ok(u) => u.to_string(),
        Err(_) => href.to_owned(),
    }
}

pub fn ensure_slash(url: &str) -> String {
    if url.ends_with('/') {
        url.to_owned()
    } else {
        format!("{url}/")
    }
}

pub fn last_segment(url: &str) -> String {
    url.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// Text made safe to put inside an XML element.
pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
pub(crate) mod test_server {
    //! A WebDAV server that answers each request from a list, by method
    //! and path, and keeps what it was sent.

    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    pub type Seen = Arc<Mutex<Vec<String>>>;

    /// Routes: (method, path, status, body), the first that fits answers;
    /// a path written "path|needle" fits only requests that contain the
    /// needle. A 301 answers with the body
    /// as its Location. A route whose body starts with "ETAG:" sends the
    /// rest of its first line as the ETag header.
    pub async fn server(routes: Vec<(&'static str, String, u16, String)>) -> (String, Seen) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen: Seen = Arc::new(Mutex::new(Vec::new()));
        let kept = seen.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                // Read the head, then as much body as it announces.
                loop {
                    let n = socket.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf);
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length = text[..end]
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                            })
                            .unwrap_or(0);
                        if buf.len() >= end + 4 + length {
                            break;
                        }
                    }
                }
                let request = String::from_utf8_lossy(&buf).to_string();
                let mut first = request.lines().next().unwrap_or("").split(' ');
                let (method, path) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
                kept.lock().unwrap().push(request.clone());
                // "path|needle" also needs the needle in the request.
                let (status, body) = routes
                    .iter()
                    .find(|(m, p, _, _)| {
                        let (p, needle) = p.split_once('|').unwrap_or((p, ""));
                        *m == method && p == path && request.contains(needle)
                    })
                    .map_or((404, String::new()), |(_, _, s, b)| (*s, b.clone()));
                let response = if status == 301 {
                    format!("HTTP/1.1 301 X\r\nLocation: {body}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                } else {
                    let (etag, body) = match body.strip_prefix("ETAG:") {
                        Some(rest) => {
                            let (tag, body) = rest.split_once('\n').unwrap_or((rest, ""));
                            (format!("ETag: {tag}\r\n"), body.to_owned())
                        }
                        None => (String::new(), body),
                    };
                    format!(
                        "HTTP/1.1 {status} X\r\n{etag}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                };
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        (base, seen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sign_in_never_shows_in_debug_output() {
        let basic = Auth::Basic {
            username: "alex".into(),
            password: "hunter2".into(),
        };
        assert_eq!(format!("{basic:?}"), "Basic(alex)");
        assert_eq!(format!("{:?}", Auth::Bearer("ya29.token".into())), "Bearer");
        assert_eq!(Auth::Bearer("t".into()).header(), "Bearer t");
        assert_eq!(basic.header(), "Basic YWxleDpodW50ZXIy");
    }

    #[test]
    fn xml_text_is_escaped() {
        assert_eq!(escape(r#"a<b>&"c""#), "a&lt;b&gt;&amp;&quot;c&quot;");
    }

    #[tokio::test]
    async fn an_answer_too_large_is_refused() {
        let (base, _) =
            test_server::server(vec![("GET", "/big".into(), 200, "x".repeat(MAX_BODY + 1))]).await;
        let dav = Dav::new(&Auth::Bearer("t".into()), &[]).unwrap();
        dav.trust_origin(&base);
        let err = dav
            .send("GET", &format!("{base}/big"), None, "")
            .await
            .unwrap_err();
        assert!(matches!(err, DavError::Protocol(m) if m.contains("larger than")));
    }

    #[test]
    fn trust_is_by_origin_or_by_domain_over_https() {
        let mut t = Trusted::default();
        t.add_origin("https://dav.example.com/books/");
        t.add_domain("Example.org.");
        t.add_domain("com");
        let ok = |u: &str| t.allows(&Url::parse(u).unwrap());
        assert!(ok("https://dav.example.com/other/1.vcf"));
        assert!(!ok("http://dav.example.com/books/"), "another scheme");
        assert!(!ok("https://dav.example.com:8443/books/"), "another port");
        assert!(!ok("https://example.com/"), "the parent of an origin");
        assert!(ok("https://example.org/.well-known/carddav"));
        assert!(ok("https://p42.dav.example.org:8443/x"));
        assert!(!ok("http://dav.example.org/"), "a domain only over https");
        assert!(!ok("https://badexample.org/"), "not a subdomain");
        assert!(!ok("https://example.org.evil.example/"));
        assert!(
            !ok("https://attacker.com/"),
            "a bare top-level domain is never trusted"
        );
        assert!(within("a.b.example.org", "example.org"));
        assert!(!within("example.org", ""));
    }

    #[test]
    fn names_are_compared_as_idna_lowercase_without_the_final_dot() {
        let mut t = Trusted::default();
        assert!(t.add_domain("München.Example."));
        let ok = |t: &Trusted, u: &str| t.allows(&Url::parse(u).unwrap());
        assert!(ok(&t, "https://xn--mnchen-3ya.example/"));
        assert!(ok(&t, "https://dav.münchen.example/"));
        assert!(ok(&t, "https://DAV.MÜNCHEN.EXAMPLE./"));
        assert!(!ok(&t, "https://xn--mnchen-3ya.example.test/"));
        assert!(within("Dav.München.example.", "xn--mnchen-3ya.example"));
        assert_eq!(
            domain_name(" Mail.Example.COM. ").as_deref(),
            Some("mail.example.com")
        );
        // Not names a domain can be trusted by.
        for bad in [
            "",
            ".",
            ".example.com",
            "a..example.com",
            "192.168.1.5",
            "1.5",
            "::1",
            "[::1]",
            "exa mple.com",
        ] {
            assert!(!Trusted::default().add_domain(bad), "{bad}");
        }
        assert!(!within("192.168.1.5", "1.5"));
    }

    #[test]
    fn a_host_is_trusted_with_its_subdomains_and_an_ip_as_its_origin_alone() {
        let ok = |t: &Trusted, u: &str| t.allows(&Url::parse(u).unwrap());
        let mut t = Trusted::default();
        t.add_host("Mail.Example.NET.");
        assert!(ok(&t, "https://mail.example.net/"));
        assert!(ok(&t, "https://dav.mail.example.net:8443/"));
        assert!(!ok(&t, "https://example.net/"), "never the parent");
        let mut t = Trusted::default();
        t.add_host("192.168.1.5");
        t.add_host("fe80::1");
        t.add_host("nas");
        assert!(ok(&t, "https://192.168.1.5/dav/"));
        assert!(!ok(&t, "https://192.168.1.5:8443/"));
        assert!(!ok(&t, "http://192.168.1.5/"));
        assert!(!ok(&t, "https://1.5/"));
        assert!(ok(&t, "https://[fe80::1]/"));
        assert!(ok(&t, "https://nas/"));
        assert!(!ok(&t, "https://x.nas/"));
        // Kept as text and read back the same.
        let mut both = t.clone();
        both.add_domain("example.org");
        assert_eq!(Trusted::from_text(&both.to_text()), both);
        assert!(Trusted::from_text("").is_empty());
    }

    #[test]
    fn dns_is_never_asked_about_an_email_domain_of_one_label() {
        for address in ["alice@com", "alice@localhost", "alice@com."] {
            assert!(dns_domains(address, None).is_empty(), "{address}");
        }
        assert_eq!(dns_domains("alice@Example.com", None), ["example.com"]);
        // The mail server is still asked about.
        assert_eq!(
            dns_domains("alice@com", Some("mail.example.net")),
            ["mail.example.net"]
        );
        assert!(dns_domains("https://dav.example.com/", None).is_empty());
    }

    #[tokio::test]
    async fn a_refusal_without_the_sign_in_is_not_a_wrong_password() {
        let (other, _) = test_server::server(vec![("GET", "/x".into(), 401, String::new())]).await;
        let other = other.replace("127.0.0.1", "localhost");
        let (base, _) = test_server::server(vec![
            ("GET", "/moved".into(), 301, format!("{other}/x")),
            ("GET", "/refused".into(), 401, String::new()),
        ])
        .await;
        let dav = Dav::new(&Auth::Bearer("t".into()), &[]).unwrap();
        dav.trust_origin(&base);
        let err = dav
            .send("GET", &format!("{base}/moved"), None, "")
            .await
            .unwrap_err();
        assert!(matches!(err, DavError::Untrusted(u) if u == format!("{other}/x")));
        let err = dav
            .send("GET", &format!("{base}/refused"), None, "")
            .await
            .unwrap_err();
        assert!(matches!(err, DavError::WrongPassword), "{err:?}");
    }

    #[tokio::test]
    async fn nothing_is_sent_to_a_server_not_trusted() {
        let (base, seen) = test_server::server(vec![("GET", "/x".into(), 200, "x".into())]).await;
        let dav = Dav::new(&Auth::Bearer("t".into()), &[]).unwrap();
        let err = dav
            .send("GET", &format!("{base}/x"), None, "")
            .await
            .unwrap_err();
        assert!(matches!(err, DavError::Untrusted(_)), "{err:?}");
        assert!(dav
            .sign(&format!("{base}/x"), dav.http().get(format!("{base}/x")))
            .is_err());
        assert!(seen.lock().unwrap().is_empty());
        dav.trust_origin(&base);
        assert_eq!(
            dav.send("GET", &format!("{base}/x"), None, "")
                .await
                .unwrap()
                .body,
            "x"
        );
        assert!(seen.lock().unwrap()[0].contains("authorization: Bearer t"));
    }

    #[tokio::test]
    async fn a_redirect_out_of_the_trusted_servers_ends_the_request_as_untrusted() {
        // What a captive portal or a parked domain would answer: a 200,
        // an empty listing, a refusal. None of it is ever an answer.
        let (other, other_seen) = test_server::server(vec![
            ("GET", "/card".into(), 200, "card".into()),
            (
                "PROPFIND",
                "/empty".into(),
                207,
                r#"<d:multistatus xmlns:d="DAV:"/>"#.into(),
            ),
            ("GET", "/forbidden".into(), 403, String::new()),
        ])
        .await;
        let other = other.replace("127.0.0.1", "localhost");
        let (base, seen) = test_server::server(vec![
            ("GET", "/start".into(), 301, format!("{other}/card")),
            ("PROPFIND", "/home".into(), 301, format!("{other}/empty")),
            ("GET", "/refused".into(), 301, format!("{other}/forbidden")),
        ])
        .await;
        let dav = Dav::new(&Auth::Bearer("t".into()), &[]).unwrap();
        dav.trust_origin(&base);
        for (method, path, to) in [
            ("GET", "/start", "/card"),
            ("PROPFIND", "/home", "/empty"),
            ("GET", "/refused", "/forbidden"),
        ] {
            let err = dav
                .send(method, &format!("{base}{path}"), Some("1"), "")
                .await
                .unwrap_err();
            assert!(
                matches!(&err, DavError::Untrusted(u) if *u == format!("{other}{to}")),
                "{path}: {err:?}"
            );
        }
        assert!(seen.lock().unwrap()[0].contains("authorization: Bearer t"));
        // Never followed, so the sign-in never left.
        assert!(other_seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_bounce_through_a_server_not_trusted_is_untrusted() {
        // trusted → untrusted → trusted: the end of the chain is on a
        // trusted server, but what it says passed through another.
        let (base, seen) = test_server::server(vec![(
            "PROPFIND",
            "/home".into(),
            207,
            r#"<d:multistatus xmlns:d="DAV:"/>"#.into(),
        )])
        .await;
        let (other, other_seen) = test_server::server(vec![(
            "PROPFIND",
            "/hop".into(),
            301,
            format!("{base}/home"),
        )])
        .await;
        let other = other.replace("127.0.0.1", "localhost");
        let (start, _) = test_server::server(vec![(
            "PROPFIND",
            "/start".into(),
            301,
            format!("{other}/hop"),
        )])
        .await;
        let dav = Dav::new(&Auth::Bearer("t".into()), &[]).unwrap();
        dav.trust_origin(&start);
        dav.trust_origin(&base);
        let err = dav
            .send("PROPFIND", &format!("{start}/start"), Some("1"), "")
            .await
            .unwrap_err();
        assert!(matches!(err, DavError::Untrusted(_)), "{err:?}");
        assert!(other_seen.lock().unwrap().is_empty());
        assert!(seen.lock().unwrap().is_empty());
    }
}
