//! The one web client for requests driven by untrusted mail or discovery:
//! remote images, sender pictures (BIMI logos and site icons), the RFC 8058
//! one-click unsubscribe, account autoconfig lookups, and redirects out of
//! public `.ics` calendar feeds. Their addresses come from untrusted senders
//! or domains, so the client only ever talks to public hosts on the internet,
//! never to the person's own network.
//!
//! - **Addresses.** Names are resolved by [`PublicResolver`], which drops
//!   every address that isn't public ([`is_public`]): loopback, private
//!   (RFC 1918), shared (CGNAT, 100.64.0.0/10), link-local (169.254.0.0/16,
//!   fe80::/10), unique local (fc00::/7), multicast, unspecified,
//!   documentation, benchmarking and the other reserved ranges, and IPv6
//!   addresses that carry one of those inside (IPv4-mapped, compatible,
//!   NAT64, 6to4; the local-use NAT64 range whole). An IP address written in the URL never reaches a resolver,
//!   so [`SafeClient`] checks it itself, at every hop.
//! - **Pinning.** The resolver is reqwest's own hook: the addresses it
//!   returns are the ones the connection is opened to, with no second
//!   lookup, so a name can't answer public for the check and private for
//!   the connection (DNS rebinding). The TLS setup stays the one of
//!   [`crate::tls::http_client`], certificates checked against the name.
//!   As a second check, the address a response came from is checked too.
//!   A custom connector would do the same at the cost of rebuilding
//!   reqwest's TLS and HTTP/2 plumbing; the resolver keeps all of that.
//! - **Redirects.** reqwest follows none; [`SafeClient::get`] follows them
//!   itself (301, 302, 303, 307 and 308 only), up to
//!   [`Rules::max_redirects`], checking the scheme (https only where
//!   [`Rules::https_only`], never from https down to http) and the address
//!   again at every hop; credentials headers are dropped when the redirect
//!   leaves the origin. [`SafeClient::post`] follows none: a POST is never
//!   sent on to another address.
//! - **No proxy.** Proxy settings from the environment are ignored: a proxy
//!   would resolve the name itself, out of reach of the check.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{HeaderMap, AUTHORIZATION, COOKIE, LOCATION, PROXY_AUTHORIZATION};
use reqwest::{Method, Response, Url};

/// Why a request was not sent, or not followed.
#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    /// The address isn't one the app may reach: not http(s), plain http
    /// where https is required, https redirected to http, credentials in
    /// it, or a host that isn't (or doesn't resolve to) a public address.
    #[error("address refused: {0}")]
    Refused(String),
    #[error("more than {0} redirects")]
    TooManyRedirects(usize),
    #[error("timed out")]
    TimedOut,
    #[error("network: {0}")]
    Network(reqwest::Error),
}

impl From<reqwest::Error> for FetchError {
    fn from(e: reqwest::Error) -> Self {
        // A name the resolver refused comes back wrapped in a connect
        // error; it is a refusal, not a network failure.
        let mut source: Option<&(dyn std::error::Error + 'static)> = Some(&e);
        while let Some(s) = source {
            if let Some(blocked) = s.downcast_ref::<Blocked>() {
                return FetchError::Refused(blocked.0.clone());
            }
            source = s.source();
        }
        if e.is_timeout() {
            return FetchError::TimedOut;
        }
        FetchError::Network(e)
    }
}

/// A name with no public address, from the resolver.
#[derive(Debug, thiserror::Error)]
#[error("{0} has no public address")]
struct Blocked(String);

/// What a kind of request may do.
#[derive(Debug, Clone, Copy)]
pub struct Rules {
    /// Only https addresses, the first one and every redirect.
    pub https_only: bool,
    /// Redirects [`SafeClient::get`] follows; [`SafeClient::post`] none.
    pub max_redirects: usize,
    /// The whole request, from connecting to the last byte, every
    /// redirect included.
    pub timeout: Duration,
}

/// Whether `ip` is an address on the public internet: none of the
/// special-purpose ranges of the IANA registries, nor an IPv6 address
/// that carries one of them inside.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public_v4(v4),
        IpAddr::V6(v6) => public_v6(v6),
    }
}

/// Whether `ip` belongs to a genuine local or private LAN range (loopback,
/// RFC 1918, IPv6 ULA `fc00::/7`, IPv6 link-local `fe80::/10`, and
/// IPv4-mapped forms of loopback/RFC 1918). Excludes public addresses,
/// CGNAT/VPN (`100.64.0.0/10`), IPv4 link-local (`169.254.0.0/16` cloud
/// metadata), NAT64, 6to4, and other special ranges.
pub fn is_local_lan(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private(),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return v4.is_loopback() || v4.is_private();
            }
            let hi = v6.segments()[0];
            v6.is_loopback()
                || (hi & 0xfe00) == 0xfc00 // ULA, fc00::/7
                || (hi & 0xffc0) == 0xfe80 // link-local, fe80::/10
        }
    }
}

/// `url` formatted with any username and password removed, safe for error
/// messages and logs.
pub fn redact_url(url: &Url) -> String {
    if url.username().is_empty() && url.password().is_none() {
        return url.to_string();
    }
    let mut clean = url.clone();
    let _ = clean.set_username("");
    let _ = clean.set_password(None);
    clean.to_string()
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0                                    // "this network", 0.0.0.0/8
        || a == 10                              // private, RFC 1918
        || (a == 100 && (64..128).contains(&b)) // shared / CGNAT, 100.64.0.0/10
        || a == 127                             // loopback
        || (a == 169 && b == 254)               // link-local, cloud metadata
        || (a == 172 && (16..32).contains(&b))  // private, RFC 1918
        || (a == 192 && b == 0 && c == 0)       // IETF protocol assignments
        || (a == 192 && b == 0 && c == 2)       // TEST-NET-1
        || (a == 192 && b == 88 && c == 99)     // 6to4 relay anycast
        || (a == 192 && b == 168)               // private, RFC 1918
        || (a == 198 && (b == 18 || b == 19))   // benchmarking, 198.18.0.0/15
        || (a == 198 && b == 51 && c == 100)    // TEST-NET-2
        || (a == 203 && b == 0 && c == 113)     // TEST-NET-3
        || a >= 224) // multicast 224/4, reserved 240/4, broadcast
}

fn public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    let embedded = |hi: u16, lo: u16| {
        public_v4(Ipv4Addr::new(
            (hi >> 8) as u8,
            hi as u8,
            (lo >> 8) as u8,
            lo as u8,
        ))
    };
    // IPv4-mapped (::ffff:a.b.c.d): the IPv4 address it stands for.
    if let Some(v4) = ip.to_ipv4_mapped() {
        return public_v4(v4);
    }
    // NAT64 (64:ff9b::/96): what DNS64 gives on IPv6-only networks,
    // public when the address inside is. The local-use 64:ff9b:1::/48
    // (RFC 8215) can carry the IPv4 address at several places (RFC 6052),
    // so where it sits isn't known: it is refused whole.
    if s[0] == 0x64 && s[1] == 0xff9b && s[2..6] == [0; 4] {
        return embedded(s[6], s[7]);
    }
    if s[0] == 0x64 && s[1] == 0xff9b && s[2] == 1 {
        return false;
    }
    // 6to4 (2002::/16): the IPv4 address in its second and third groups.
    if s[0] == 0x2002 {
        return embedded(s[1], s[2]);
    }
    // Everything else outside global unicast (2000::/3): unspecified,
    // loopback, IPv4-compatible (::/96), discard (100::/64), SRv6 SIDs
    // (5f00::/16), unique local (fc00::/7), link-local (fe80::/10),
    // site-local (fec0::/10), multicast (ff00::/8).
    if s[0] & 0xe000 != 0x2000 {
        return false;
    }
    !((s[0] == 0x2001 && s[1] < 0x0200)          // IETF protocol assignments, 2001::/23 (Teredo, ORCHID…)
        || (s[0] == 0x2001 && s[1] == 0x0db8)   // documentation, 2001:db8::/32
        || (s[0] == 0x3fff && s[1] < 0x1000)) // documentation, 3fff::/20
}

/// Which addresses the client may reach. Only [`is_public`] ones, outside
/// tests: there a test can let loopback through, for servers on 127.0.0.1,
/// and answer names itself. Neither exists in a build of the app.
#[derive(Clone, Default)]
struct Guard {
    #[cfg(any(test, feature = "test-support"))]
    loopback: bool,
    #[cfg(test)]
    names: Option<Arc<std::collections::HashMap<String, Vec<IpAddr>>>>,
}

impl Guard {
    fn allowed(&self, ip: IpAddr) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        if self.loopback && ip.is_loopback() {
            return true;
        }
        is_public(ip)
    }

    async fn lookup(&self, host: &str) -> std::io::Result<Vec<IpAddr>> {
        #[cfg(test)]
        if let Some(names) = &self.names {
            return Ok(names.get(host).cloned().unwrap_or_default());
        }
        Ok(tokio::net::lookup_host((host, 0))
            .await?
            .map(|a| a.ip())
            .collect())
    }
}

/// reqwest's resolver for [`SafeClient`]: the system's lookup, with every
/// address that isn't public dropped, and an error when none is left.
struct PublicResolver(Guard);

impl Resolve for PublicResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let guard = self.0.clone();
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let found = guard.lookup(&host).await?;
            let public: Vec<SocketAddr> = found
                .into_iter()
                .filter(|ip| guard.allowed(*ip))
                .map(|ip| SocketAddr::new(ip, 0))
                .collect();
            if public.is_empty() {
                return Err(Box::new(Blocked(host)) as Box<dyn std::error::Error + Send + Sync>);
            }
            Ok(Box::new(public.into_iter()) as Addrs)
        })
    }
}

/// A client for requests driven by mail (see the module's notes).
#[derive(Clone)]
pub struct SafeClient {
    client: reqwest::Client,
    rules: Rules,
    guard: Guard,
}

impl SafeClient {
    /// A client with these rules; `user_agent` when the request should say
    /// one. No cookies, no referrer, no proxy, no automatic redirects.
    pub fn new(rules: Rules, user_agent: Option<&str>) -> Result<SafeClient, FetchError> {
        SafeClient::with_guard(rules, user_agent, Guard::default())
    }

    /// Like [`SafeClient::new`], but permits loopback addresses (`127.0.0.0/8`,
    /// `::1`) for integration tests running a local mock server. Built only
    /// when testing; never compiled into the app.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn new_allowing_loopback_for_tests(
        rules: Rules,
        user_agent: Option<&str>,
    ) -> Result<SafeClient, FetchError> {
        SafeClient::with_guard(
            rules,
            user_agent,
            Guard {
                loopback: true,
                #[cfg(test)]
                names: None,
            },
        )
    }

    fn with_guard(
        rules: Rules,
        user_agent: Option<&str>,
        guard: Guard,
    ) -> Result<SafeClient, FetchError> {
        let mut builder = crate::tls::http_client()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .referer(false)
            .timeout(rules.timeout)
            .dns_resolver(Arc::new(PublicResolver(guard.clone())));
        if let Some(agent) = user_agent {
            builder = builder.user_agent(agent);
        }
        Ok(SafeClient {
            client: builder.build().map_err(FetchError::Network)?,
            rules,
            guard,
        })
    }

    /// Whether the client may send a request to `url`, coming from
    /// `previous` when it is a redirect.
    pub fn check(&self, url: &Url, previous: Option<&Url>) -> Result<(), FetchError> {
        let refuse = |why: &str| Err(FetchError::Refused(format!("{why}: {}", redact_url(url))));
        match url.scheme() {
            "https" => {}
            "http" if self.rules.https_only => return refuse("not https"),
            "http" if previous.is_some_and(|p| p.scheme() == "https") => {
                return refuse("https redirected to http")
            }
            "http" => {}
            _ => return refuse("not http(s)"),
        }
        if !url.username().is_empty() || url.password().is_some() {
            return refuse("credentials in the address");
        }
        match url.host() {
            Some(url::Host::Ipv4(ip)) if !self.guard.allowed(ip.into()) => {
                refuse("not a public address")
            }
            Some(url::Host::Ipv6(ip)) if !self.guard.allowed(ip.into()) => {
                refuse("not a public address")
            }
            Some(_) => Ok(()),
            None => refuse("no host"),
        }
    }

    /// One request to a checked address, and the address the answer came
    /// from checked too.
    async fn once(
        &self,
        method: Method,
        url: &Url,
        previous: Option<&Url>,
        headers: &HeaderMap,
        body: Option<&'static str>,
        timeout: Duration,
    ) -> Result<Response, FetchError> {
        self.check(url, previous)?;
        let mut request = self
            .client
            .request(method, url.clone())
            .headers(headers.clone())
            .timeout(timeout);
        if let Some(body) = body {
            request = request.body(body);
        }
        let response = request.send().await?;
        if let Some(peer) = response.remote_addr() {
            if !self.guard.allowed(peer.ip()) {
                return Err(FetchError::Refused(format!("answered from {peer}")));
            }
        }
        Ok(response)
    }

    /// A GET, following redirects as [`Rules`] allow, all within
    /// [`Rules::timeout`]. The answer is the last one, whatever its status.
    /// The body is read within what is left of that time too: reqwest's
    /// timeout of the last request covers it.
    pub async fn get(&self, url: Url, headers: HeaderMap) -> Result<Response, FetchError> {
        let deadline = Instant::now() + self.rules.timeout;
        let mut url = url;
        let mut headers = headers;
        let mut previous: Option<Url> = None;
        let mut hops = 0;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(FetchError::TimedOut);
            }
            let response = self
                .once(Method::GET, &url, previous.as_ref(), &headers, None, left)
                .await?;
            if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
                return Ok(response);
            }
            let Some(next) = response
                .headers()
                .get(LOCATION)
                .and_then(|l| l.to_str().ok())
                .and_then(|l| url.join(l).ok())
            else {
                return Ok(response);
            };
            if hops == self.rules.max_redirects {
                return Err(FetchError::TooManyRedirects(hops));
            }
            hops += 1;
            if next.origin() != url.origin() {
                for name in [AUTHORIZATION, COOKIE, PROXY_AUTHORIZATION] {
                    headers.remove(name);
                }
            }
            previous = Some(std::mem::replace(&mut url, next));
        }
    }

    /// A POST of `body`, never redirected: a 3xx answer is returned as it
    /// is, for the caller to decide.
    pub async fn post(
        &self,
        url: Url,
        headers: HeaderMap,
        body: &'static str,
    ) -> Result<Response, FetchError> {
        self.once(
            Method::POST,
            &url,
            None,
            &headers,
            Some(body),
            self.rules.timeout,
        )
        .await
    }
}

/// The body of `response`, up to `max` bytes; None when it is longer.
pub async fn body_up_to(mut response: Response, max: usize) -> Result<Option<Vec<u8>>, FetchError> {
    if response.content_length().is_some_and(|n| n > max as u64) {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len() + chunk.len() > max {
            return Ok(None);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Some(bytes))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::HashMap;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn v4(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn every_special_ipv4_range_is_refused() {
        for ip in [
            "0.0.0.0",
            "0.1.2.3",
            "10.0.0.1",
            "10.255.255.255",
            "100.64.0.1",
            "100.127.255.254",
            "127.0.0.1",
            "127.1.2.3",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.170",
            "192.0.2.1",
            "192.88.99.1",
            "192.168.1.1",
            "198.18.0.1",
            "198.19.255.255",
            "198.51.100.7",
            "203.0.113.9",
            "224.0.0.1",
            "239.255.255.250",
            "240.0.0.1",
            "255.255.255.255",
        ] {
            assert!(!is_public(v4(ip)), "{ip}");
        }
        for ip in [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "100.63.255.255",
            "100.128.0.1",
            "172.15.255.255",
            "172.32.0.1",
            "192.0.1.1",
            "192.169.0.1",
            "198.17.255.255",
            "198.20.0.1",
            "223.255.255.254",
        ] {
            assert!(is_public(v4(ip)), "{ip}");
        }
    }

    #[test]
    fn every_special_ipv6_range_is_refused_with_what_it_carries() {
        for ip in [
            "::",
            "::1",
            "::a00:1",          // IPv4-compatible 10.0.0.1
            "::808:808",        // IPv4-compatible, even of a public one
            "::ffff:127.0.0.1", // IPv4-mapped loopback
            "::ffff:10.0.0.1",  // IPv4-mapped private
            "::ffff:169.254.169.254",
            "::ffff:100.64.0.1",
            "64:ff9b::7f00:1",             // NAT64 of 127.0.0.1
            "64:ff9b::c0a8:101",           // NAT64 of 192.168.1.1
            "64:ff9b:1::a00:1",            // local-use NAT64 of 10.0.0.1
            "64:ff9b:1::808:808",          // local-use NAT64, refused whole
            "64:ff9b:1:a00:0:100:808:808", // 10.0.0.1 at /48, public-looking tail
            "::ffff:0:8.8.8.8",            // IPv4-translated (SIIT), outside 2000::/3
            "5f00::1",                     // SRv6 SIDs
            "2001:1ff::1",                 // the end of 2001::/23
            "2002:c0a8:101::1",            // 6to4 of 192.168.1.1
            "2002:7f00:1::",               // 6to4 of 127.0.0.1
            "100::1",                      // discard
            "2001::1",                     // Teredo
            "2001:2::1",                   // benchmarking
            "2001:10::1",                  // ORCHID
            "2001:db8::1",                 // documentation
            "3fff::1",                     // documentation
            "3fff:fff::1",                 // the end of 3fff::/20
            "fc00::1",
            "fd12:3456::1", // unique local
            "fe80::1",      // link-local
            "febf::1",
            "fec0::1", // site-local
            "ff02::1", // multicast
            "ff0e::1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "2a00:1450:4001:80b::200e",
            "2606:4700:4700::1111",
            "::ffff:8.8.8.8",
            "64:ff9b::808:808",
            "2002:808:808::1",
            "2001:200::1",
            "3fff:1000::1", // just past 3fff::/20
            "3ff0::1",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    const ANY: Rules = Rules {
        https_only: false,
        max_redirects: 5,
        timeout: Duration::from_secs(5),
    };

    /// A client for tests: loopback allowed, and these names answered
    /// instead of the system's lookup.
    pub(crate) fn test_client(rules: Rules, names: &[(&str, &str)]) -> SafeClient {
        let mut map: HashMap<String, Vec<IpAddr>> = HashMap::new();
        for (name, ip) in names {
            map.entry((*name).to_owned())
                .or_default()
                .push(ip.parse().unwrap());
        }
        SafeClient::with_guard(
            rules,
            None,
            Guard {
                loopback: true,
                names: Some(Arc::new(map)),
            },
        )
        .unwrap()
    }

    /// A server on 127.0.0.1 that answers each request with the next of
    /// `answers` (a status line and headers), and counts what it got.
    pub(crate) async fn serve(answers: Vec<String>) -> (u16, Arc<std::sync::Mutex<Vec<String>>>) {
        let (port, seen, _) = serve_logging(answers).await;
        (port, seen)
    }

    type Log = Arc<std::sync::Mutex<Vec<String>>>;

    /// [`serve`], and each request whole too.
    pub(crate) async fn serve_logging(answers: Vec<String>) -> (u16, Log, Log) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let whole = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        let full = whole.clone();
        tokio::spawn(async move {
            for answer in answers {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = vec![0u8; 4096];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).into_owned();
                log.lock()
                    .unwrap()
                    .push(request.lines().next().unwrap_or("").to_owned());
                full.lock().unwrap().push(request);
                let _ = socket.write_all(answer.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        (port, seen, whole)
    }

    pub(crate) fn redirect(to: &str, status: u16) -> String {
        format!("HTTP/1.1 {status} Moved\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
    }

    pub(crate) fn ok(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[tokio::test]
    async fn local_servers_are_refused_outside_tests() {
        let (port, seen) = serve(vec![ok("hi")]).await;
        let client = SafeClient::new(ANY, None).unwrap();
        for url in [
            format!("http://127.0.0.1:{port}/"),
            format!("http://localhost:{port}/"),
            format!("http://[::1]:{port}/"),
            format!("http://[::ffff:127.0.0.1]:{port}/"),
            format!("http://2130706433:{port}/"),
            format!("http://0x7f.1:{port}/"),
            format!("http://0177.0.0.1:{port}/"),
            format!("http://127.0.0.1.:{port}/"),
            "http://169.254.169.254/latest/meta-data/".to_owned(),
            "http://192.168.1.1/".to_owned(),
            "http://10.0.0.1/".to_owned(),
            "http://user:pw@example.com/".to_owned(),
            "ftp://example.com/".to_owned(),
        ] {
            let got = client
                .get(Url::parse(&url).unwrap(), HeaderMap::new())
                .await;
            assert!(matches!(got, Err(FetchError::Refused(_))), "{url}: {got:?}");
        }
        assert!(seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_connection_goes_to_the_checked_address() {
        // The name exists only in the client's own lookup: reaching the
        // server proves nothing else resolved it.
        let (port, seen) = serve(vec![ok("pinned")]).await;
        let client = test_client(
            ANY,
            &[("pinned.test", "10.0.0.1"), ("pinned.test", "127.0.0.1")],
        );
        let url = Url::parse(&format!("http://pinned.test:{port}/x")).unwrap();
        let response = client.get(url, HeaderMap::new()).await.unwrap();
        assert_eq!(response.text().await.unwrap(), "pinned");
        assert_eq!(seen.lock().unwrap().as_slice(), ["GET /x HTTP/1.1"]);
        // A name with only private addresses is refused before connecting.
        let client = test_client(ANY, &[("lan.test", "192.168.1.1"), ("lan.test", "fd00::1")]);
        let got = client
            .get(Url::parse("http://lan.test/").unwrap(), HeaderMap::new())
            .await;
        assert!(matches!(got, Err(FetchError::Refused(_))), "{got:?}");
    }

    #[tokio::test]
    async fn redirects_are_checked_at_every_hop() {
        // To a private address: refused, nothing sent there.
        let (port, seen) = serve(vec![redirect("http://10.0.0.1/admin", 302)]).await;
        let client = test_client(ANY, &[]);
        let start = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let got = client.get(start, HeaderMap::new()).await;
        assert!(matches!(got, Err(FetchError::Refused(_))), "{got:?}");
        assert_eq!(seen.lock().unwrap().len(), 1);

        // To a name that resolves to one.
        let (port, _) = serve(vec![redirect("http://router.test/", 301)]).await;
        let client = test_client(ANY, &[("router.test", "192.168.0.1")]);
        let start = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let got = client.get(start, HeaderMap::new()).await;
        assert!(matches!(got, Err(FetchError::Refused(_))), "{got:?}");

        // To another scheme.
        let (port, _) = serve(vec![redirect("file:///etc/passwd", 302)]).await;
        let start = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let got = test_client(ANY, &[]).get(start, HeaderMap::new()).await;
        assert!(matches!(got, Err(FetchError::Refused(_))), "{got:?}");

        // Followed while allowed, then the last answer.
        let (port, seen) = serve(vec![
            redirect("/two", 302),
            redirect("/three", 307),
            ok("there"),
        ])
        .await;
        let start = Url::parse(&format!("http://127.0.0.1:{port}/one")).unwrap();
        let response = test_client(ANY, &[])
            .get(start, HeaderMap::new())
            .await
            .unwrap();
        assert_eq!(response.text().await.unwrap(), "there");
        assert_eq!(seen.lock().unwrap().len(), 3);

        // Only so many.
        let few = Rules {
            max_redirects: 2,
            ..ANY
        };
        let (port, seen) = serve(vec![redirect("/a", 302); 5]).await;
        let start = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let got = test_client(few, &[]).get(start, HeaderMap::new()).await;
        assert!(
            matches!(got, Err(FetchError::TooManyRedirects(2))),
            "{got:?}"
        );
        assert_eq!(seen.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn redirects_to_local_or_with_credentials_are_refused() {
        // Protocol-relative: the scheme of the hop before, the host its own.
        let (port, seen) = serve(vec![redirect("//10.0.0.1/", 302)]).await;
        let start = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let got = test_client(ANY, &[]).get(start, HeaderMap::new()).await;
        assert!(matches!(got, Err(FetchError::Refused(_))), "{got:?}");
        assert_eq!(seen.lock().unwrap().len(), 1);

        // Credentials in the next address, even to an allowed host.
        let (port, seen) = serve(vec![]).await;
        let (first, _) = serve(vec![redirect(
            &format!("http://user:pw@127.0.0.1:{port}/"),
            302,
        )])
        .await;
        let start = Url::parse(&format!("http://127.0.0.1:{first}/")).unwrap();
        let got = test_client(ANY, &[]).get(start, HeaderMap::new()).await;
        assert!(matches!(got, Err(FetchError::Refused(_))), "{got:?}");
        assert!(seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn only_redirect_statuses_are_followed() {
        // A 300 or 304 with a Location is an answer, not a redirect.
        for status in [300, 304] {
            let (port, seen) = serve(vec![redirect("/elsewhere", status), ok("no")]).await;
            let start = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
            let response = test_client(ANY, &[])
                .get(start, HeaderMap::new())
                .await
                .unwrap();
            assert_eq!(response.status().as_u16(), status);
            assert_eq!(seen.lock().unwrap().len(), 1);
        }
        for status in [301, 302, 303, 307, 308] {
            let (port, seen) = serve(vec![redirect("/there", status), ok("yes")]).await;
            let start = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
            let response = test_client(ANY, &[])
                .get(start, HeaderMap::new())
                .await
                .unwrap();
            assert_eq!(response.text().await.unwrap(), "yes", "{status}");
            assert_eq!(seen.lock().unwrap().len(), 2);
        }
    }

    #[tokio::test]
    async fn credentials_stay_with_their_origin() {
        let (other, _, there) = serve_logging(vec![ok("there")]).await;
        let (port, _, here) = serve_logging(vec![
            redirect("/same", 302),
            redirect(&format!("http://127.0.0.1:{other}/other"), 302),
        ])
        .await;
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, "Bearer secret".parse().unwrap());
        headers.insert(COOKIE, "id=secret".parse().unwrap());
        headers.insert(PROXY_AUTHORIZATION, "Basic secret".parse().unwrap());
        let start = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let response = test_client(ANY, &[]).get(start, headers).await.unwrap();
        assert_eq!(response.text().await.unwrap(), "there");
        let here = here.lock().unwrap();
        assert_eq!(here.len(), 2);
        assert!(here.iter().all(|r| r.contains("secret")));
        let there = there.lock().unwrap();
        assert_eq!(there.len(), 1);
        assert!(!there[0].contains("secret"), "{}", there[0]);
    }

    #[tokio::test]
    async fn the_timeout_covers_every_hop() {
        // Each answer comes after 300 ms: three hops take longer than the
        // 700 ms the whole fetch may take, though each alone would fit.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let _ = socket.read(&mut buf).await;
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    let _ = socket.write_all(redirect("/again", 302).as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        let rules = Rules {
            timeout: Duration::from_millis(700),
            max_redirects: 10,
            ..ANY
        };
        let start = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let begun = Instant::now();
        let got = test_client(rules, &[]).get(start, HeaderMap::new()).await;
        assert!(matches!(got, Err(FetchError::TimedOut)), "{got:?}");
        assert!(begun.elapsed() < Duration::from_millis(1200));
    }

    #[test]
    fn https_never_goes_down_to_http() {
        let client = test_client(ANY, &[]);
        let from = Url::parse("https://shop.example/").unwrap();
        let to = Url::parse("http://shop.example/").unwrap();
        assert!(client.check(&to, None).is_ok());
        assert!(matches!(
            client.check(&to, Some(&from)),
            Err(FetchError::Refused(_))
        ));
        let strict = test_client(
            Rules {
                https_only: true,
                ..ANY
            },
            &[],
        );
        assert!(matches!(
            strict.check(&to, None),
            Err(FetchError::Refused(_))
        ));
        assert!(strict.check(&from, None).is_ok());
    }

    #[tokio::test]
    async fn a_post_is_never_redirected() {
        let (port, seen) = serve(vec![redirect("http://10.0.0.1/reset", 307), ok("no")]).await;
        let client = test_client(ANY, &[]);
        let url = Url::parse(&format!("http://127.0.0.1:{port}/u")).unwrap();
        let response = client.post(url, HeaderMap::new(), "x=1").await.unwrap();
        assert_eq!(response.status().as_u16(), 307);
        assert_eq!(seen.lock().unwrap().as_slice(), ["POST /u HTTP/1.1"]);
    }

    #[tokio::test]
    async fn bodies_are_cut_at_their_limit() {
        let (port, _) = serve(vec![ok("0123456789"), ok("0123")]).await;
        let client = test_client(ANY, &[]);
        let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let long = client.get(url.clone(), HeaderMap::new()).await.unwrap();
        assert_eq!(body_up_to(long, 5).await.unwrap(), None);
        let short = client.get(url, HeaderMap::new()).await.unwrap();
        assert_eq!(
            body_up_to(short, 5).await.unwrap().as_deref(),
            Some(&b"0123"[..])
        );
    }

    #[test]
    fn local_lan_excludes_public_vpn_metadata_and_nat64() {
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.50",
            "::1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "::ffff:192.168.1.1",
        ] {
            assert!(is_local_lan(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "8.8.8.8",
            "100.64.0.1",
            "169.254.169.254",
            "64:ff9b::808:808",
            "64:ff9b:1::a00:1",
            "2002:c0a8:101::1",
            "2606:4700:4700::1111",
            "::ffff:169.254.169.254",
            "::ffff:100.64.0.1",
            "::ffff:8.8.8.8",
        ] {
            assert!(!is_local_lan(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn refused_errors_redact_url_credentials() {
        let client = SafeClient::new(ANY, None).unwrap();
        let url = Url::parse("https://alice:hunter2@shop.example/u").unwrap();
        let err = client.check(&url, None).unwrap_err().to_string();
        assert!(!err.contains("alice"), "{err}");
        assert!(!err.contains("hunter2"), "{err}");
    }
}
