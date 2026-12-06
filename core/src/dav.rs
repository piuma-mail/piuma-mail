//! WebDAV, as CalDAV (`calendar.rs`) and CardDAV (`carddav.rs`) speak it:
//! requests that follow redirects by hand, keeping the method and never
//! carrying the sign-in outside the servers trusted for it, with the
//! certificates of the mail account trusted; and the few XML helpers both
//! read answers with.
//!
//! Which servers may get the sign-in is decided here, once for every
//! request: an address the caller confirmed (its origin), or an https
//! address on a domain the caller named (the account's email or mail
//! server domain, a known provider's). Addresses a server hands back (a
//! redirect, an href in its XML) are only followed within that set: a
//! request elsewhere is refused before it is made, and a redirect
//! elsewhere is followed without the sign-in, which never comes back in
//! that chain.

use std::sync::Mutex;
use std::time::Duration;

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

/// The servers trusted with the sign-in.
#[derive(Debug, Default, Clone)]
pub struct Trusted {
    /// Exact origins (scheme, host, port), as the caller confirmed them.
    origins: Vec<url::Origin>,
    /// Domains, lowercase: an https address on one of them or a
    /// subdomain, on any port.
    domains: Vec<String>,
}

impl Trusted {
    pub fn add_origin(&mut self, url: &str) {
        if let Ok(u) = Url::parse(url) {
            let origin = u.origin();
            if origin.is_tuple() && !self.origins.contains(&origin) {
                self.origins.push(origin);
            }
        }
    }

    pub fn add_domain(&mut self, domain: &str) {
        let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
        // A bare top-level domain ("com") would trust half the web.
        if domain.contains('.') && !self.domains.contains(&domain) {
            self.domains.push(domain);
        }
    }

    pub fn allows(&self, url: &Url) -> bool {
        if self.origins.contains(&url.origin()) {
            return true;
        }
        url.scheme() == "https"
            && matches!(url.host(), Some(url::Host::Domain(_)))
            && url
                .host_str()
                .is_some_and(|host| self.domains.iter().any(|d| within(host, d)))
    }
}

/// Whether `host` is `domain` or one of its subdomains.
pub fn within(host: &str, domain: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let domain = domain.trim_end_matches('.').to_ascii_lowercase();
    !domain.is_empty()
        && (host == domain
            || host
                .strip_suffix(&domain)
                .is_some_and(|rest| rest.ends_with('.')))
}

/// A server's final answer, after redirects.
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
    /// trusted servers is followed without the sign-in from there on.
    pub async fn send(
        &self,
        method: &str,
        url: &str,
        depth: Option<&str>,
        body: &str,
    ) -> Result<Answer> {
        let method =
            Method::from_bytes(method.as_bytes()).map_err(|e| DavError::Protocol(e.to_string()))?;
        let first = Url::parse(url).map_err(|e| DavError::Protocol(e.to_string()))?;
        if !self.allows_url(&first) {
            return Err(DavError::Untrusted(url.to_owned()));
        }
        let mut send_authorization = true;
        let mut url = url.to_owned();
        for _ in 0..6 {
            let mut request = self.http.request(method.clone(), &url);
            if let Some(depth) = depth {
                request = request.header("Depth", depth);
            }
            if !body.is_empty() {
                request = request
                    .header(
                        reqwest::header::CONTENT_TYPE,
                        "application/xml; charset=utf-8",
                    )
                    .body(body.to_owned());
            }
            if send_authorization {
                request = request.header(reqwest::header::AUTHORIZATION, &self.authorization);
            }
            let mut response = request.send().await.map_err(|e| self.failed(&url, e))?;
            let status = response.status();
            if status.is_redirection() {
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
                // Never forward credentials out of the trusted servers
                // (a change of scheme, host or port to one not trusted),
                // or restore them later in the chain.
                send_authorization &= self.allows_url(&next);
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
    async fn a_redirect_out_of_the_trusted_servers_goes_on_without_the_sign_in() {
        let (other, other_seen) =
            test_server::server(vec![("GET", "/card".into(), 200, "card".into())]).await;
        let other = other.replace("127.0.0.1", "localhost");
        let (base, seen) =
            test_server::server(vec![("GET", "/start".into(), 301, format!("{other}/card"))]).await;
        let dav = Dav::new(&Auth::Bearer("t".into()), &[]).unwrap();
        dav.trust_origin(&base);
        let answer = dav
            .send("GET", &format!("{base}/start"), None, "")
            .await
            .unwrap();
        assert_eq!(answer.url, format!("{other}/card"));
        assert!(seen.lock().unwrap()[0].contains("authorization: Bearer t"));
        assert!(!other_seen.lock().unwrap()[0]
            .to_ascii_lowercase()
            .contains("authorization:"));
        // And a later request there, as an href in that answer would
        // make, is refused.
        assert!(matches!(
            dav.send("GET", &answer.url, None, "").await,
            Err(DavError::Untrusted(_))
        ));
        assert_eq!(other_seen.lock().unwrap().len(), 1);
    }
}
