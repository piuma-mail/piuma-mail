//! Finding a mailbox's server settings from the email address alone.
//!
//! Providers the engine already knows are answered without the network.
//! For any other domain these are asked side by side, and the first of this
//! list that has an answer wins:
//! 1. The domain's own autoconfig file (Thunderbird format), asked of the
//!    domain itself: `autoconfig.<domain>` and `<domain>/.well-known`.
//! 2. The domain's mail servers (its MX records): a custom domain hosted
//!    by a provider the engine knows ([`PRESETS`]) gets that provider's
//!    settings.
//! 3. The domain's SRV records (RFC 6186).
//! 4. Who is behind the domain's own server names: `imap.<domain>` may be
//!    an alias of a provider's server, and an MX named after the domain
//!    may be a provider's machine.
//! 5. The usual host names (`imap.<domain>`, `mail.<domain>`…), tried with
//!    a secure connection: a server whose certificate is right comes first,
//!    and one that shows a known provider's certificate is that provider.
//!
//! Providers that sign in with OAuth (Microsoft 365 and Outlook.com,
//! Gmail; see [`crate::oauth`]) are told apart by domain and by MX, and
//! [`Settings::oauth`] names them, so the app offers their sign-in page
//! rather than a password field.
//!
//! What is found gets the person's password, and DNS answers and a
//! website can be forged: they only ever choose between the domain's own
//! servers and those of providers the engine knows. A server elsewhere is
//! taken only when an authenticated file names it and the domain's MX
//! says that company receives its mail ([`hosted_by`]).
//!
//! Nothing here asks a third party: the address never leaves the device
//! except towards the person's own mail domain, and the DNS lookups go to
//! the system's own resolver.

use std::time::Duration;

use hickory_resolver::proto::rr::{RData, RecordType};
use hickory_resolver::TokioResolver;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

use crate::model::{Security, Server};

/// Where the settings came from, so the interface can say how sure it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A provider the engine knows.
    Known,
    /// The domain published them.
    Published,
    /// Usual host names that answered.
    Guessed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub imap: Server,
    pub smtp: Server,
    /// The login, usually the whole address.
    pub username: String,
    pub source: Source,
    /// The OAuth provider (`microsoft`, `google`) whose servers these are.
    pub oauth: Option<String>,
}

/// Finds the settings for an address, or None when only a manual setup
/// will do.
pub async fn discover(email: &str) -> Option<Settings> {
    let (_, domain) = split(email)?;
    if let Some(s) = known(email) {
        return Some(s);
    }
    let dns = Dns::new();
    let mx = dns.mx(&domain).await;
    let named = mx.iter().find_map(|h| by_mx(h));
    // Side by side: each has its own time limit, and one after the other a
    // domain with nothing published would take half a minute.
    let (published, records) = tokio::join!(published(email, &domain, &mx), async {
        if named.is_some() {
            return None;
        }
        if let Some(s) = dns.srv(&domain).await {
            return Some((s, Source::Published));
        }
        let s = dns.behind(&domain, &mx).await?;
        Some((s, Source::Known))
    });
    if published.is_some() {
        return published;
    }
    let found = match (named, records) {
        (Some(servers), _) => (servers, Source::Known),
        (None, Some(found)) => found,
        (None, None) => guess(&domain).await?,
    };
    let ((imap, smtp), source) = found;
    let oauth = crate::oauth::for_server(&imap.host).map(|p| p.id.clone());
    Some(Settings {
        imap,
        smtp,
        username: email.trim().to_owned(),
        source,
        oauth,
    })
}

/// An IMAP and an SMTP server.
type Servers = (Server, Server);

/// Servers found, and how.
type Found = (Servers, Source);

/// The domain's own autoconfig file, from the first place that has one
/// naming servers it may name.
async fn published(email: &str, domain: &str, mx: &[String]) -> Option<Settings> {
    let own = reqwest::Url::parse_with_params(
        &format!("https://autoconfig.{domain}/mail/config-v1.1.xml"),
        [("emailaddress", email.trim())],
    )
    .ok()?
    .to_string();
    let site = format!("https://{domain}/.well-known/autoconfig/mail/config-v1.1.xml");
    let (own, site, plain) = tokio::join!(
        from_url(&own, email),
        from_url(&site, email),
        from_plain(domain, email),
    );
    // HTTPS authenticates the autoconfig host, but a dangling subdomain or
    // a broken-into website may still be controlled by someone else.
    [own, site]
        .into_iter()
        .flatten()
        .find(|s| {
            trusted_settings(s, domain)
                || [&s.imap.host, &s.smtp.host]
                    .into_iter()
                    .all(|h| trusted_host(h, domain) || hosted_by(h, mx))
        })
        .or_else(|| plain.filter(|s| trusted_settings(s, domain)))
}

/// Some hosts serve autoconfig only over plain HTTP: Aruba points
/// `autoconfig.<domain>` at a server whose certificate is for aruba.it.
/// Anyone on the network could rewrite that answer, so it is kept only
/// when it names the domain's own servers or a provider the engine knows.
async fn from_plain(domain: &str, email: &str) -> Option<Settings> {
    let client = client()?;
    let url = format!("http://autoconfig.{domain}/mail/config-v1.1.xml");
    from_plain_with(&client, &url, domain, email).await
}

/// Asks a plain HTTP address. Anyone could read the request, so it never
/// carries the person's address; but Aruba's server answers only when some
/// address is given, so it carries the one every domain has (RFC 2142).
async fn from_plain_with(
    client: &crate::safe_http::SafeClient,
    url: &str,
    domain: &str,
    email: &str,
) -> Option<Settings> {
    let stand_in = format!("postmaster@{domain}");
    let url = reqwest::Url::parse_with_params(url, [("emailaddress", &stand_in)]).ok()?;
    let mut s = from_url_with(client, url.as_str(), email).await?;
    // Written into the answer as the login: the person's goes there.
    if s.username.eq_ignore_ascii_case(&stand_in) {
        s.username = email.trim().to_owned();
    } else if s.username.eq_ignore_ascii_case("postmaster") {
        s.username = split(email)?.0.to_owned();
    }
    Some(s)
}

fn split(email: &str) -> Option<(&str, String)> {
    let (local, domain) = email.trim().rsplit_once('@')?;
    let domain = domain.trim().to_ascii_lowercase();
    (!local.is_empty() && domain.contains('.')).then_some((local, domain))
}

fn server(host: &str, port: u16, security: Security) -> Server {
    Server {
        host: host.to_owned(),
        port,
        security,
    }
}

/// Providers whose settings never change.
pub fn known(email: &str) -> Option<Settings> {
    let (local, domain) = split(email)?;
    // OAuth providers' own servers come with their definition.
    if let Some(p) = crate::oauth::for_domain(&domain) {
        return Some(Settings {
            imap: p.imap(),
            smtp: p.smtp(),
            username: email.trim().to_owned(),
            source: Source::Known,
            oauth: Some(p.id.clone()),
        });
    }
    let p = PRESETS
        .iter()
        .find(|p| p.domains.contains(&domain.as_str()))?;
    let (imap, smtp) = p.servers();
    Some(Settings {
        imap,
        smtp,
        username: match p.login {
            LoginName::Address => email.trim().to_owned(),
            LoginName::LocalPart => local.to_owned(),
        },
        source: Source::Known,
        oauth: None,
    })
}

/// What a provider takes as the login.
#[derive(Clone, Copy)]
enum LoginName {
    Address,
    /// Only what comes before the `@`.
    LocalPart,
}

/// A provider's servers, always the same.
struct Preset {
    /// The provider's own address domains.
    domains: &'static [&'static str],
    /// The custom domains it hosts have an MX with one of these names, or
    /// under one. Only names that belong to its mail service: many hosts
    /// also name their customers' machines under their own domain.
    mx: &'static [&'static str],
    imap: (&'static str, u16, Security),
    smtp: (&'static str, u16, Security),
    login: LoginName,
}

impl Preset {
    /// IMAP on 993 and SMTP on 465, both over TLS from the start.
    const fn tls(
        domains: &'static [&'static str],
        mx: &'static [&'static str],
        imap: &'static str,
        smtp: &'static str,
    ) -> Self {
        Preset {
            domains,
            mx,
            imap: (imap, 993, Security::Tls),
            smtp: (smtp, 465, Security::Tls),
            login: LoginName::Address,
        }
    }

    /// IMAP on 143 and SMTP on 587, both with STARTTLS.
    const fn starttls(
        domains: &'static [&'static str],
        imap: &'static str,
        smtp: &'static str,
    ) -> Self {
        Preset {
            domains,
            mx: &[],
            imap: (imap, 143, Security::StartTls),
            smtp: (smtp, 587, Security::StartTls),
            login: LoginName::Address,
        }
    }

    /// Signs in with what comes before the `@`.
    const fn local_part(mut self) -> Self {
        self.login = LoginName::LocalPart;
        self
    }

    fn servers(&self) -> Servers {
        (
            server(self.imap.0, self.imap.1, self.imap.2),
            server(self.smtp.0, self.smtp.1, self.smtp.2),
        )
    }
}

/// The providers the engine knows, besides the OAuth ones. Each server was
/// checked to answer with a valid certificate (December 2026).
const PRESETS: &[Preset] = &[
    Preset {
        domains: &["icloud.com", "me.com", "mac.com"],
        mx: &["icloud.com"],
        imap: ("imap.mail.me.com", 993, Security::Tls),
        smtp: ("smtp.mail.me.com", 587, Security::StartTls),
        login: LoginName::Address,
    },
    Preset::tls(
        &["yahoo.com", "yahoo.it", "ymail.com"],
        &[],
        "imap.mail.yahoo.com",
        "smtp.mail.yahoo.com",
    ),
    Preset::tls(&["aol.com"], &[], "imap.aol.com", "smtp.aol.com"),
    Preset::tls(
        &["fastmail.com", "fastmail.fm"],
        &["messagingengine.com"],
        "imap.fastmail.com",
        "smtp.fastmail.com",
    ),
    Preset::tls(
        &["gmx.com", "gmx.net", "gmx.de", "gmx.it"],
        &[],
        "imap.gmx.net",
        "mail.gmx.net",
    ),
    Preset::tls(
        &["zoho.com", "zohomail.com"],
        &["zoho.com"],
        "imap.zoho.com",
        "smtp.zoho.com",
    ),
    Preset::tls(
        &["zoho.eu", "zohomail.eu"],
        &["zoho.eu"],
        "imap.zoho.eu",
        "smtp.zoho.eu",
    ),
    Preset::tls(
        &["yandex.com", "yandex.ru", "ya.ru"],
        &["mx.yandex.net", "mx.yandex.ru"],
        "imap.yandex.com",
        "smtp.yandex.com",
    ),
    Preset::tls(
        &["mail.ru", "inbox.ru", "list.ru", "bk.ru"],
        &["emx.mail.ru"],
        "imap.mail.ru",
        "smtp.mail.ru",
    ),
    Preset::tls(
        &["mailbox.org"],
        &["mailbox.org"],
        "imap.mailbox.org",
        "smtp.mailbox.org",
    ),
    Preset::tls(&["posteo.de", "posteo.net"], &[], "posteo.de", "posteo.de"),
    // Italy
    Preset::tls(
        &["libero.it", "inwind.it", "iol.it", "blu.it", "giallo.it"],
        &[],
        "imapmail.libero.it",
        "smtp.libero.it",
    ),
    Preset::tls(
        &["virgilio.it"],
        &[],
        "in.virgilio.it",
        "out.virgilio.it",
    ),
    // TIM answers only on the older ports.
    Preset::starttls(&["tim.it"], "imap.tim.it", "smtp.tim.it"),
    Preset::starttls(&["alice.it", "tin.it"], "in.alice.it", "out.alice.it"),
    Preset::tls(
        &["fastwebnet.it"],
        &[],
        "imap.fastwebnet.it",
        "smtp.fastwebnet.it",
    ),
    Preset::tls(
        &["tiscali.it"],
        &[],
        "imap.tiscali.it",
        "smtp.tiscali.it",
    ),
    Preset::tls(&["email.it"], &[], "in.email.it", "out.email.it"),
    Preset::tls(
        &["aruba.it"],
        &["aruba.it"],
        "imaps.aruba.it",
        "smtps.aruba.it",
    ),
    // Germany, France, United States
    Preset::tls(&["web.de"], &[], "imap.web.de", "smtp.web.de").local_part(),
    Preset::tls(
        &["t-online.de", "magenta.de"],
        &[],
        "secureimap.t-online.de",
        "securesmtp.t-online.de",
    ),
    Preset::tls(
        &["orange.fr", "wanadoo.fr"],
        &[],
        "imap.orange.fr",
        "smtp.orange.fr",
    ),
    Preset::tls(&["free.fr"], &[], "imap.free.fr", "smtp.free.fr").local_part(),
    Preset::tls(
        &["laposte.net"],
        &[],
        "imap.laposte.net",
        "smtp.laposte.net",
    )
    .local_part(),
    Preset::tls(
        &["sfr.fr", "neuf.fr", "club-internet.fr"],
        &[],
        "imap.sfr.fr",
        "smtp.sfr.fr",
    ),
    Preset::tls(
        &["comcast.net"],
        &[],
        "imap.comcast.net",
        "smtp.comcast.net",
    ),
    // Hosts of people's own domains
    Preset::tls(
        &[],
        &["mx00.ionos.com", "mx01.ionos.com", "perfora.net"],
        "imap.ionos.com",
        "smtp.ionos.com",
    ),
    Preset::tls(
        &[],
        &["mx00.ionos.it", "mx01.ionos.it"],
        "imap.ionos.it",
        "smtp.ionos.it",
    ),
    Preset::tls(
        &[],
        &["mx00.ionos.es", "mx01.ionos.es"],
        "imap.ionos.es",
        "smtp.ionos.es",
    ),
    Preset::tls(
        &[],
        &["mx00.ionos.fr", "mx01.ionos.fr"],
        "imap.ionos.fr",
        "smtp.ionos.fr",
    ),
    Preset::tls(
        &[],
        &["mx00.ionos.co.uk", "mx01.ionos.co.uk"],
        "imap.ionos.co.uk",
        "smtp.ionos.co.uk",
    ),
    Preset::tls(
        &[],
        &[
            "mx00.ionos.de",
            "mx01.ionos.de",
            "mx00.kundenserver.de",
            "mx01.kundenserver.de",
        ],
        "imap.ionos.de",
        "smtp.ionos.de",
    ),
    Preset::tls(
        &[],
        &["mx1.hostinger.com", "mx2.hostinger.com"],
        "imap.hostinger.com",
        "smtp.hostinger.com",
    ),
    Preset::tls(
        &[],
        &["titan.email"],
        "imap.titan.email",
        "smtp.titan.email",
    ),
    // GoDaddy
    Preset::tls(
        &[],
        &["smtp.secureserver.net", "mailstore1.secureserver.net"],
        "imap.secureserver.net",
        "smtpout.secureserver.net",
    ),
    // Namecheap
    Preset::tls(
        &[],
        &["privateemail.com"],
        "mail.privateemail.com",
        "mail.privateemail.com",
    ),
    Preset::tls(
        &[],
        &["mail.gandi.net"],
        "mail.gandi.net",
        "mail.gandi.net",
    ),
    Preset::tls(
        &[],
        &["mta-gw.infomaniak.ch"],
        "mail.infomaniak.com",
        "mail.infomaniak.com",
    ),
    Preset::tls(&[], &["mail.ovh.net"], "ssl0.ovh.net", "ssl0.ovh.net"),
    Preset::tls(
        &[],
        &["smtpin.rzone.de"],
        "imap.strato.de",
        "smtp.strato.de",
    ),
    Preset::tls(&[], &["one.com"], "imap.one.com", "send.one.com"),
    // Rackspace
    Preset::tls(
        &[],
        &["emailsrvr.com"],
        "secure.emailsrvr.com",
        "secure.emailsrvr.com",
    ),
    Preset::tls(
        &[],
        &["mx1.dreamhost.com", "mx2.dreamhost.com"],
        "imap.dreamhost.com",
        "smtp.dreamhost.com",
    ),
    Preset::tls(
        &[],
        &["migadu.com"],
        "imap.migadu.com",
        "smtp.migadu.com",
    ),
    Preset::tls(
        &[],
        &["mailserver.purelymail.com"],
        "imap.purelymail.com",
        "smtp.purelymail.com",
    ),
    Preset::tls(
        &["runbox.com"],
        &["mx.runbox.com"],
        "mail.runbox.com",
        "mail.runbox.com",
    ),
];

/// A host name as it is compared here.
fn plain_name(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

/// Whether `host` is `name` or under it, both as [`plain_name`] gives them.
fn under(host: &str, name: &str) -> bool {
    host == name
        || host
            .strip_suffix(name)
            .is_some_and(|rest| rest.ends_with('.'))
}

/// The provider one of whose servers is exactly `host`.
fn by_server(host: &str) -> Option<Servers> {
    let host = plain_name(host);
    if let Some(p) = crate::oauth::providers()
        .iter()
        .find(|p| p.imap().host == host || p.smtp().host == host)
    {
        return Some((p.imap(), p.smtp()));
    }
    PRESETS
        .iter()
        .find(|p| p.imap.0 == host || p.smtp.0 == host)
        .map(Preset::servers)
}

/// Whether `host` is a server of a provider the engine knows (an OAuth
/// provider's, or one of the presets): their certificates are always
/// vouched for by an authority, so one that isn't means someone is in
/// the way, and it is never trusted by hand.
pub fn well_known_host(host: &str) -> bool {
    let host = plain_name(host);
    !host.is_empty()
        && (crate::oauth::providers().iter().any(|p| p.serves(&host)) || by_server(&host).is_some())
}

/// A custom domain whose mail a known provider receives, by the host name
/// of one of its MX records.
pub fn by_mx(host: &str) -> Option<Servers> {
    let host = plain_name(host);
    // Aruba's certified mail (PEC) has servers of its own, not the ones of
    // its ordinary mail.
    if under(&host, "pec.aruba.it") {
        return None;
    }
    if let Some(p) = crate::oauth::for_mx(&host) {
        return Some((p.imap(), p.smtp()));
    }
    PRESETS
        .iter()
        .find(|p| p.mx.iter().any(|m| under(&host, m)))
        .map(Preset::servers)
}

/// The provider a machine receiving mail belongs to, by the name its
/// address goes by (`mxd2.aruba.it`). Stricter than [`by_mx`]: hosts name
/// their customers' machines too, one level further down
/// (`host1.serverdedicati.aruba.it`).
fn by_machine(name: &str) -> Option<Servers> {
    let name = plain_name(name);
    let parent = name.split_once('.')?.1;
    PRESETS
        .iter()
        .find(|p| p.mx.iter().any(|m| name == *m || parent == *m))
        .map(Preset::servers)
}

/// Whether the company that receives the domain's mail, by its MX, also
/// runs `host`: `mail.hoster.net` when the MX is `mx1.hoster.net`.
fn hosted_by(host: &str, mx: &[String]) -> bool {
    let host = plain_name(host);
    mx.iter().any(|m| {
        let m = plain_name(m);
        let Some((_, parent)) = m.split_once('.') else {
            return false;
        };
        // "net", or "co.uk" and the like: not a company's name.
        let shared = match parent.split_once('.') {
            None => true,
            Some((second, top)) => !top.contains('.') && top.len() == 2 && second.len() <= 3,
        };
        host == m || (!shared && under(&host, parent))
    })
}

/// Whether published settings only name servers of the
/// address's own domain or of a provider the engine knows.
fn trusted_settings(s: &Settings, domain: &str) -> bool {
    trusted_host(&s.imap.host, domain) && trusted_host(&s.smtp.host, domain)
}

fn trusted_host(host: &str, domain: &str) -> bool {
    let host = plain_name(host);
    under(&host, domain)
        || by_server(&host).is_some()
        || by_mx(&host).is_some()
        // Aruba's servers for certified mail, which `by_mx` leaves out.
        || host.ends_with(".pec.aruba.it")
}

/// How long one DNS question may take.
const DNS_TIMEOUT: Duration = Duration::from_secs(4);

/// The system's own DNS resolver; without one, every answer is empty.
struct Dns(Option<TokioResolver>);

impl Dns {
    fn new() -> Self {
        Dns(TokioResolver::builder_tokio()
            .ok()
            .and_then(|b| b.build().ok()))
    }

    async fn ask(&self, name: &str, kind: RecordType) -> Vec<RData> {
        let Some(resolver) = &self.0 else {
            return Vec::new();
        };
        let lookup = resolver.lookup(format!("{}.", plain_name(name)), kind);
        match tokio::time::timeout(DNS_TIMEOUT, lookup).await {
            Ok(Ok(found)) => found.answers().iter().map(|r| r.data.clone()).collect(),
            _ => Vec::new(),
        }
    }

    /// The domain's MX hosts, most preferred first; empty when DNS can't
    /// say.
    async fn mx(&self, domain: &str) -> Vec<String> {
        let mut mx: Vec<_> = self
            .ask(domain, RecordType::MX)
            .await
            .into_iter()
            .filter_map(|r| match r {
                RData::MX(mx) => Some((mx.preference, mx.exchange.to_ascii())),
                _ => None,
            })
            .collect();
        mx.sort();
        mx.into_iter().map(|(_, host)| host).collect()
    }

    /// The servers the domain's SRV records name (RFC 6186).
    async fn srv(&self, domain: &str) -> Option<Servers> {
        let ask = |service: &str, security| {
            let name = format!("{service}._tcp.{domain}");
            async move {
                let mut found: Vec<_> = self
                    .ask(&name, RecordType::SRV)
                    .await
                    .into_iter()
                    .filter_map(|r| match r {
                        RData::SRV(s) => Some((
                            s.priority,
                            std::cmp::Reverse(s.weight),
                            plain_name(&s.target.to_ascii()),
                            s.port,
                        )),
                        _ => None,
                    })
                    // "." says the service isn't offered; and anyone on the
                    // network can forge the answer.
                    .filter(|(_, _, host, _)| !host.is_empty() && trusted_host(host, domain))
                    .collect();
                found.sort();
                let (_, _, host, port) = found.into_iter().next()?;
                Some(server(&host, port, security))
            }
        };
        let (imaps, imap, submissions, submission) = tokio::join!(
            ask("_imaps", Security::Tls),
            ask("_imap", Security::StartTls),
            ask("_submissions", Security::Tls),
            ask("_submission", Security::StartTls),
        );
        Some((imaps.or(imap)?, submissions.or(submission)?))
    }

    /// The known provider behind the domain's own server names: what
    /// `imap.<domain>` and the like are aliases of, or whose machine an MX
    /// named after the domain is.
    async fn behind(&self, domain: &str, mx: &[String]) -> Option<Servers> {
        let names = [
            format!("imap.{domain}"),
            format!("mail.{domain}"),
            format!("smtp.{domain}"),
        ];
        let names = names.iter().chain(mx.iter().take(2));
        let aliases = futures::future::join_all(names.map(|n| self.alias(n)));
        let machines = futures::future::join_all(mx.iter().take(2).map(|h| self.machine(h)));
        let (aliases, machines) = tokio::join!(aliases, machines);
        aliases.into_iter().chain(machines).flatten().next()
    }

    /// Follows the aliases (CNAME) of `name` to a known provider.
    async fn alias(&self, name: &str) -> Option<Servers> {
        let mut name = name.to_owned();
        for _ in 0..4 {
            name = self
                .ask(&name, RecordType::CNAME)
                .await
                .into_iter()
                .find_map(|r| match r {
                    RData::CNAME(to) => Some(to.0.to_ascii()),
                    _ => None,
                })?;
            if let Some(s) = by_server(&name).or_else(|| by_machine(&name)) {
                return Some(s);
            }
        }
        None
    }

    /// The known provider whose machine `host` is, by the name its address
    /// goes by.
    async fn machine(&self, host: &str) -> Option<Servers> {
        let ip = self
            .ask(host, RecordType::A)
            .await
            .into_iter()
            .find_map(|r| match r {
                RData::A(a) => Some(a.0),
                _ => None,
            })?;
        let [a, b, c, d] = ip.octets();
        self.ask(&format!("{d}.{c}.{b}.{a}.in-addr.arpa"), RecordType::PTR)
            .await
            .into_iter()
            .find_map(|r| match r {
                RData::PTR(name) => by_machine(&name.0.to_ascii()),
                _ => None,
            })
    }
}

/// Biggest autoconfig XML document we accept (a typical one is a few KiB).
const MAX_AUTOCONFIG_BYTES: usize = 256 * 1024;

/// Redirects an autoconfig lookup may follow.
const MAX_REDIRECTS: usize = 5;

const AUTOCONFIG_RULES: crate::safe_http::Rules = crate::safe_http::Rules {
    https_only: false,
    max_redirects: MAX_REDIRECTS,
    timeout: Duration::from_secs(6),
};

/// Reads a Thunderbird autoconfig file from `url` through [`crate::safe_http`]:
/// public hosts only, at most 5 redirects, never from https down to http,
/// capped at [`MAX_AUTOCONFIG_BYTES`].
pub async fn from_url(url: &str, email: &str) -> Option<Settings> {
    from_url_with(&client()?, url, email).await
}

fn client() -> Option<crate::safe_http::SafeClient> {
    crate::safe_http::SafeClient::new(
        AUTOCONFIG_RULES,
        Some(concat!("PiumaMail/", env!("CARGO_PKG_VERSION"))),
    )
    .ok()
}

/// Like [`from_url`], but allows loopback addresses for integration tests
/// talking to a local mock server. Built only when testing.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub async fn from_url_for_tests(url: &str, email: &str) -> Option<Settings> {
    let client = crate::safe_http::SafeClient::new_allowing_loopback_for_tests(
        AUTOCONFIG_RULES,
        Some(concat!("PiumaMail/", env!("CARGO_PKG_VERSION"))),
    )
    .ok()?;
    from_url_with(&client, url, email).await
}

async fn from_url_with(
    client: &crate::safe_http::SafeClient,
    url: &str,
    email: &str,
) -> Option<Settings> {
    let parsed = reqwest::Url::parse(url).ok()?;
    let response = client
        .get(parsed, reqwest::header::HeaderMap::new())
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let bytes = crate::safe_http::body_up_to(response, MAX_AUTOCONFIG_BYTES)
        .await
        .ok()??;
    let xml = String::from_utf8_lossy(&bytes);
    parse(&xml, email, Source::Published)
}

/// Parses a Thunderbird autoconfig document (config-v1.1). Picks the most
/// secure IMAP and SMTP entries; plain-text servers are ignored.
pub fn parse(xml: &str, email: &str, source: Source) -> Option<Settings> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let provider = doc
        .descendants()
        .find(|n| n.has_tag_name("emailProvider"))?;
    let pick = |tag: &str, kind: &str| {
        provider
            .children()
            .filter(|n| n.has_tag_name(tag) && n.attribute("type") == Some(kind))
            .filter_map(|n| entry(n, email))
            .min_by_key(|(s, _)| match s.security {
                Security::Tls => 0,
                Security::StartTls => 1,
                Security::None => 2,
            })
    };
    let (imap, imap_user) = pick("incomingServer", "imap")?;
    let (smtp, _) = pick("outgoingServer", "smtp")?;
    let oauth = crate::oauth::for_server(&imap.host).map(|p| p.id.clone());
    Some(Settings {
        imap,
        smtp,
        username: imap_user,
        source,
        oauth,
    })
}

fn entry(node: roxmltree::Node, email: &str) -> Option<(Server, String)> {
    let text = |tag: &str| {
        node.children()
            .find(|c| c.has_tag_name(tag))
            .and_then(|c| c.text())
            .map(str::trim)
    };
    let security = match text("socketType")? {
        "SSL" => Security::Tls,
        "STARTTLS" => Security::StartTls,
        _ => return None,
    };
    let (local, domain) = split(email)?;
    let fill = |s: &str| {
        s.replace("%EMAILADDRESS%", email.trim())
            .replace("%EMAILLOCALPART%", local)
            .replace("%EMAILDOMAIN%", &domain)
    };
    let host = fill(text("hostname")?);
    let port = text("port")?.parse().ok()?;
    let username = fill(text("username").unwrap_or("%EMAILADDRESS%"));
    Some((server(&host, port, security), username))
}

/// What answered at a server name, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Answer {
    /// A mail server with a right certificate.
    Right,
    /// One nobody vouches for: a server at home, say. The person is asked
    /// about it when connecting.
    Unvouched,
    /// One made for another name, as shared hosting often shows.
    OtherName,
}

/// A server that answered, and the known provider its certificate names.
struct Probed {
    server: Server,
    answer: Answer,
    provider: Option<Servers>,
}

/// How long one server may take to answer and finish the handshake.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Tries the usual host names and keeps the ones that answer best.
async fn guess(domain: &str) -> Option<Found> {
    let names = |first: &str| {
        [
            format!("{first}.{domain}"),
            format!("mail.{domain}"),
            domain.to_owned(),
        ]
    };
    let (imap, smtp) = tokio::join!(
        probe_all(&names("imap"), 993, 143, Protocol::Imap),
        probe_all(&names("smtp"), 465, 587, Protocol::Smtp),
    );
    choose(imap, smtp)
}

/// The best server of each kind; a provider's own ones when a certificate
/// says it is behind them.
fn choose(imap: Vec<Probed>, smtp: Vec<Probed>) -> Option<Found> {
    let right = |found: &[Probed]| found.iter().any(|p| p.answer == Answer::Right);
    if !(right(&imap) && right(&smtp)) {
        if let Some(s) = imap.iter().chain(&smtp).find_map(|p| p.provider.clone()) {
            return Some((s, Source::Known));
        }
    }
    // The first of the best: the order they were tried in is the order
    // they are preferred in.
    let best = |found: Vec<Probed>| found.into_iter().min_by_key(|p| p.answer);
    Some(((best(imap)?.server, best(smtp)?.server), Source::Guessed))
}

#[derive(Debug, Clone, Copy)]
enum Protocol {
    Imap,
    Smtp,
}

/// Tries `hosts` side by side, on the port with TLS from the start and on
/// the one with STARTTLS; those that answered, the first ones first.
async fn probe_all(hosts: &[String], tls: u16, starttls: u16, protocol: Protocol) -> Vec<Probed> {
    let tries = hosts.iter().flat_map(|h| {
        [
            server(h, tls, Security::Tls),
            server(h, starttls, Security::StartTls),
        ]
    });
    futures::future::join_all(tries.map(|s| async move {
        tokio::time::timeout(PROBE_TIMEOUT, probe(s, protocol))
            .await
            .ok()
            .flatten()
    }))
    .await
    .into_iter()
    .flatten()
    .collect()
}

/// Opens a secure connection to `server`, sending no login.
async fn probe(server: Server, protocol: Protocol) -> Option<Probed> {
    let mut tcp = TcpStream::connect((server.host.as_str(), server.port))
        .await
        .ok()?;
    if server.security == Security::StartTls {
        ask_starttls(&mut tcp, protocol).await?;
    }
    let (answer, provider) = match crate::tls::connect(&server.host, &[], tcp).await {
        Ok(_) => (Answer::Right, None),
        Err(crate::tls::Failure::Certificate(refused)) => {
            let provider = common_name(&refused.cert.subject).and_then(by_server);
            let answer = match refused.problem {
                crate::tls::Problem::NameMismatch => Answer::OtherName,
                p if p.can_trust() => Answer::Unvouched,
                _ => return None,
            };
            (answer, provider)
        }
        Err(_) => return None,
    };
    Some(Probed {
        server,
        answer,
        provider,
    })
}

/// The name a certificate's subject is for: "imaps.aruba.it" in
/// "CN=imaps.aruba.it, O=Aruba S.p.A.".
fn common_name(subject: &str) -> Option<&str> {
    subject
        .split(',')
        .find_map(|part| part.trim().strip_prefix("CN="))
}

/// Longest greeting read from a server being tried.
const GREETING_MAX: u64 = 16 * 1024;

/// Asks a server to go on with TLS; None when it won't.
async fn ask_starttls<T>(stream: &mut T, protocol: Protocol) -> Option<()>
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    use tokio::io::AsyncReadExt;
    let mut io = BufReader::new(stream.take(GREETING_MAX));
    let mut line = String::new();
    match protocol {
        Protocol::Imap => {
            io.read_line(&mut line).await.ok()?;
            line.starts_with("* OK").then_some(())?;
            io.get_mut()
                .get_mut()
                .write_all(b"a1 STARTTLS\r\n")
                .await
                .ok()?;
            loop {
                line.clear();
                if io.read_line(&mut line).await.ok()? == 0 {
                    return None;
                }
                if let Some(answer) = line.strip_prefix("a1 ") {
                    return answer.starts_with("OK").then_some(());
                }
            }
        }
        Protocol::Smtp => {
            for (say, code) in [
                (None, "220"),
                (Some("EHLO [127.0.0.1]\r\n"), "250"),
                (Some("STARTTLS\r\n"), "220"),
            ] {
                if let Some(say) = say {
                    io.get_mut()
                        .get_mut()
                        .write_all(say.as_bytes())
                        .await
                        .ok()?;
                }
                // An answer's last line has a space after its code.
                loop {
                    line.clear();
                    if io.read_line(&mut line).await.ok()? == 0 || !line.starts_with(code) {
                        return None;
                    }
                    if line.as_bytes().get(3) != Some(&b'-') {
                        break;
                    }
                }
            }
            Some(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0"?>
<clientConfig version="1.1">
  <emailProvider id="studio.it">
    <domain>studio.it</domain>
    <incomingServer type="pop3">
      <hostname>pop.studio.it</hostname><port>995</port>
      <socketType>SSL</socketType><username>%EMAILADDRESS%</username>
    </incomingServer>
    <incomingServer type="imap">
      <hostname>imap.studio.it</hostname><port>143</port>
      <socketType>STARTTLS</socketType><username>%EMAILLOCALPART%</username>
    </incomingServer>
    <incomingServer type="imap">
      <hostname>imap.studio.it</hostname><port>993</port>
      <socketType>SSL</socketType><username>%EMAILLOCALPART%</username>
    </incomingServer>
    <outgoingServer type="smtp">
      <hostname>smtp.studio.it</hostname><port>25</port>
      <socketType>plain</socketType>
    </outgoingServer>
    <outgoingServer type="smtp">
      <hostname>smtp.%EMAILDOMAIN%</hostname><port>587</port>
      <socketType>STARTTLS</socketType><username>%EMAILADDRESS%</username>
    </outgoingServer>
  </emailProvider>
</clientConfig>"#;

    #[test]
    fn big_providers_servers_are_well_known() {
        for host in [
            "outlook.office365.com",
            "smtp.office365.com",
            "IMAP.GMAIL.COM.",
            "smtp.gmail.com",
            "imap.mail.me.com",
            "imapmail.libero.it",
            "smtps.aruba.it",
        ] {
            assert!(well_known_host(host), "{host}");
        }
        for host in [
            "mail.studio.it",
            "imap.gmail.com.studio.it",
            "",
            "localhost",
        ] {
            assert!(!well_known_host(host), "{host}");
        }
        for p in PRESETS {
            assert!(well_known_host(p.imap.0), "{}", p.imap.0);
            assert!(well_known_host(p.smtp.0), "{}", p.smtp.0);
        }
    }

    #[test]
    fn parses_the_most_secure_servers() {
        let s = parse(XML, "matteo@studio.it", Source::Published).unwrap();
        assert_eq!(s.imap, server("imap.studio.it", 993, Security::Tls));
        assert_eq!(s.smtp, server("smtp.studio.it", 587, Security::StartTls));
        assert_eq!(s.username, "matteo");
    }

    #[test]
    fn plain_text_only_is_not_enough() {
        let xml = XML.replace(
            "<socketType>STARTTLS</socketType><username>%EMAILADDRESS%",
            "<socketType>plain</socketType><username>%EMAILADDRESS%",
        );
        assert_eq!(parse(&xml, "matteo@studio.it", Source::Published), None);
        assert_eq!(
            parse("not xml", "matteo@studio.it", Source::Published),
            None
        );
    }

    #[test]
    fn knows_common_providers() {
        let s = known("Someone@GMAIL.com ").unwrap();
        assert_eq!(s.imap.host, "imap.gmail.com");
        assert_eq!(s.username, "Someone@GMAIL.com");
        assert_eq!(
            known("matteo@libero.it").unwrap().smtp.host,
            "smtp.libero.it"
        );
        assert_eq!(
            known("matteo@aruba.it").unwrap().imap.host,
            "imaps.aruba.it"
        );
        assert_eq!(known("matteo@studio.it"), None);
        assert_eq!(known("not an address"), None);
    }

    #[test]
    fn oauth_providers_are_named() {
        let outlook = known("someone@hotmail.it").unwrap();
        assert_eq!(outlook.oauth.as_deref(), Some("microsoft"));
        assert_eq!(outlook.imap.host, "outlook.office365.com");
        assert_eq!(
            outlook.smtp,
            server("smtp.office365.com", 587, Security::StartTls)
        );
        assert_eq!(
            known("a@gmail.com").unwrap().oauth.as_deref(),
            Some("google")
        );
        assert_eq!(known("a@libero.it").unwrap().oauth, None);
        // A custom domain on Microsoft 365, by its MX.
        let (imap, smtp) = by_mx("studio-it.mail.protection.outlook.com").unwrap();
        assert_eq!(imap.host, "outlook.office365.com");
        assert_eq!(smtp.host, "smtp.office365.com");
        // Published settings naming Microsoft's servers.
        let xml = XML
            .replace("imap.studio.it", "outlook.office365.com")
            .replace("smtp.%EMAILDOMAIN%", "smtp.office365.com");
        let s = parse(&xml, "a@studio.it", Source::Published).unwrap();
        assert_eq!(s.oauth.as_deref(), Some("microsoft"));
    }

    #[test]
    fn published_settings_must_name_known_servers() {
        let aruba = parse(
            &XML.replace("imap.studio.it", "imaps.aruba.it")
                .replace("smtp.%EMAILDOMAIN%", "smtps.aruba.it"),
            "info@bottegalume.example",
            Source::Published,
        )
        .unwrap();
        assert!(trusted_settings(&aruba, "bottegalume.example"));
        let mut certified = aruba.clone();
        certified.imap.host = "imaps.pec.aruba.it".into();
        certified.smtp.host = "smtps.pec.aruba.it".into();
        assert!(trusted_settings(&certified, "bottegalume.example"));
        let own = parse(XML, "matteo@studio.it", Source::Published).unwrap();
        assert!(trusted_settings(&own, "studio.it"));
        for host in ["studio.it", "IMAP.STUDIO.IT.", "imap.eu.studio.it"] {
            let mut settings = own.clone();
            settings.imap.host = host.into();
            assert!(trusted_settings(&settings, "studio.it"), "{host}");
        }
        for host in [
            "imap.attacker.example",
            "notstudio.it",
            "studio.it.attacker.example",
            "notaruba.it",
        ] {
            // Both incoming and outgoing servers must pass, even when
            // the XML was published by an HTTPS autoconfig endpoint.
            let mut settings = own.clone();
            settings.imap.host = host.into();
            assert!(!trusted_settings(&settings, "studio.it"), "{host}");
            settings.imap = own.imap.clone();
            settings.smtp.host = host.into();
            assert!(!trusted_settings(&settings, "studio.it"), "{host}");
        }
    }

    #[test]
    fn custom_domains_of_known_providers() {
        // An Aruba-hosted domain, e.g. bottegalume.example.
        let (imap, smtp) = by_mx("mx.aruba.it.").unwrap();
        assert_eq!(imap, server("imaps.aruba.it", 993, Security::Tls));
        assert_eq!(smtp, server("smtps.aruba.it", 465, Security::Tls));
        assert_eq!(
            by_mx("ASPMX.L.GOOGLE.COM").unwrap().0.host,
            "imap.gmail.com"
        );
        assert_eq!(
            by_mx("in1-smtp.messagingengine.com").unwrap().0.host,
            "imap.fastmail.com"
        );
        // A PEC domain at Aruba doesn't get the servers of ordinary mail.
        assert_eq!(by_mx("mx.pec.aruba.it"), None);
        assert_eq!(by_mx("mx.notaruba.it"), None);
        assert_eq!(by_mx("mail.studio.it"), None);
        for (mx, imap) in [
            ("mx00.ionos.it", "imap.ionos.it"),
            ("mx01.kundenserver.de", "imap.ionos.de"),
            ("mx1.hostinger.com", "imap.hostinger.com"),
            ("smtp.secureserver.net", "imap.secureserver.net"),
            ("mx1.privateemail.com", "mail.privateemail.com"),
            ("spool.mail.gandi.net", "mail.gandi.net"),
            ("mx1.mail.ovh.net", "ssl0.ovh.net"),
            ("mx1.pub.mailpod12-cph3.one.com", "imap.one.com"),
            ("mx.zoho.eu", "imap.zoho.eu"),
        ] {
            assert_eq!(by_mx(mx).expect(mx).0.host, imap);
        }
        // A customer's own machine at a host isn't the host's mail.
        assert_eq!(by_mx("vps-1a2b.vps.ovh.net"), None);
        assert_eq!(by_mx("1.2.3.4.ip.secureserver.net"), None);
    }

    #[test]
    fn a_machine_is_a_providers_only_right_under_its_name() {
        assert_eq!(
            by_machine("mxd2.aruba.it.").unwrap().0.host,
            "imaps.aruba.it"
        );
        assert_eq!(by_machine("host1.serverdedicati.aruba.it"), None);
        assert_eq!(by_machine("mx.pec.aruba.it"), None);
        assert_eq!(by_machine("mail.studio.it"), None);
    }

    #[test]
    fn a_server_elsewhere_must_be_of_who_receives_the_mail() {
        let mx = ["mx1.hoster.example.".to_owned()];
        assert!(hosted_by("mail.hoster.example", &mx));
        assert!(!hosted_by("mail.attacker.example", &mx));
        assert!(!hosted_by("mail.nothoster.example", &mx));
        assert!(!hosted_by("mail.hoster.example", &[]));
        // The MX has no company's name above it.
        for mx in ["hoster.net", "hoster.co.uk"] {
            let mx = [mx.to_owned()];
            assert!(hosted_by(&mx[0], &mx));
            assert!(!hosted_by("attacker.net", &mx));
            assert!(!hosted_by("attacker.co.uk", &mx));
        }
    }

    #[test]
    fn some_providers_take_only_the_name_as_login() {
        assert_eq!(known("giulia@free.fr").unwrap().username, "giulia");
        assert_eq!(known("giulia@orange.fr").unwrap().username, "giulia@orange.fr");
        // TIM doesn't answer on 993 and 465.
        let tim = known("giulia@alice.it").unwrap();
        assert_eq!(tim.imap, server("in.alice.it", 143, Security::StartTls));
        assert_eq!(tim.smtp, server("out.alice.it", 587, Security::StartTls));
    }

    fn probed(host: &str, port: u16, answer: Answer, certificate: &str) -> Probed {
        Probed {
            server: server(host, port, Security::Tls),
            answer,
            provider: common_name(certificate).and_then(by_server),
        }
    }

    #[test]
    fn a_right_certificate_comes_first_and_a_providers_names_the_provider() {
        use Answer::{OtherName, Right, Unvouched};
        // imap.<domain> answers with Aruba's certificate.
        let ((imap, smtp), source) = choose(
            vec![probed(
                "imap.studio.it",
                993,
                OtherName,
                "C=IT, O=Aruba S.p.A., CN=imaps.aruba.it",
            )],
            vec![],
        )
        .unwrap();
        assert_eq!(imap.host, "imaps.aruba.it");
        assert_eq!(smtp.host, "smtps.aruba.it");
        assert_eq!(source, Source::Known);
        // mail.<domain> has the right one, imap.<domain> doesn't.
        let ((imap, smtp), source) = choose(
            vec![
                probed("imap.studio.it", 993, OtherName, "CN=srv1.hoster.example"),
                probed("mail.studio.it", 993, Right, ""),
            ],
            vec![
                probed("smtp.studio.it", 465, Unvouched, "CN=nas"),
                probed("mail.studio.it", 465, Right, ""),
            ],
        )
        .unwrap();
        assert_eq!(imap.host, "mail.studio.it");
        assert_eq!(smtp.host, "mail.studio.it");
        assert_eq!(source, Source::Guessed);
        // Nothing answers for sending: by hand.
        assert!(choose(vec![probed("imap.studio.it", 993, Right, "")], vec![]).is_none());
    }

    #[tokio::test]
    async fn starttls_is_asked_for_and_a_refusal_is_no_server() {
        use tokio::io::AsyncReadExt;
        async fn talk(protocol: Protocol, steps: &[(&str, &str)]) -> Option<()> {
            let (mut here, mut there) = tokio::io::duplex(1024);
            let steps: Vec<(String, String)> = steps
                .iter()
                .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
                .collect();
            tokio::spawn(async move {
                for (heard, say) in steps {
                    let mut buf = vec![0u8; heard.len()];
                    there.read_exact(&mut buf).await.unwrap();
                    assert_eq!(String::from_utf8(buf).unwrap(), heard);
                    there.write_all(say.as_bytes()).await.unwrap();
                }
            });
            ask_starttls(&mut here, protocol).await
        }
        let imap = [("", "* OK ready\r\n"), ("a1 STARTTLS\r\n", "a1 OK go\r\n")];
        assert!(talk(Protocol::Imap, &imap).await.is_some());
        let refused = [("", "* OK ready\r\n"), ("a1 STARTTLS\r\n", "a1 NO\r\n")];
        assert!(talk(Protocol::Imap, &refused).await.is_none());
        let smtp = [
            ("", "220-mail\r\n220 ready\r\n"),
            ("EHLO [127.0.0.1]\r\n", "250-mail\r\n250 STARTTLS\r\n"),
            ("STARTTLS\r\n", "220 go\r\n"),
        ];
        assert!(talk(Protocol::Smtp, &smtp).await.is_some());
        let refused = [("", "554 no\r\n")];
        assert!(talk(Protocol::Smtp, &refused).await.is_none());
    }

    #[tokio::test]
    async fn plain_http_never_carries_the_address_and_the_login_is_put_back() {
        use crate::safe_http::tests::{ok, serve, test_client};
        // As Aruba answers: the address it was asked for is the login.
        let xml = XML
            .replace("%EMAILLOCALPART%", "postmaster@studio.it")
            .replace("imap.studio.it", "imaps.aruba.it")
            .replace("smtp.%EMAILDOMAIN%", "smtps.aruba.it");
        let (port, seen) = serve(vec![ok(&xml)]).await;
        let client = test_client(AUTOCONFIG_RULES, &[]);
        let url = format!("http://127.0.0.1:{port}/mail/config-v1.1.xml");
        let s = from_plain_with(&client, &url, "studio.it", "Giulia@studio.it")
            .await
            .unwrap();
        assert_eq!(s.username, "Giulia@studio.it");
        assert_eq!(s.imap.host, "imaps.aruba.it");
        assert!(trusted_settings(&s, "studio.it"));
        let asked = format!("{:?}", seen.lock().unwrap());
        assert!(asked.contains("postmaster%40studio.it"), "{asked}");
        assert!(!asked.to_lowercase().contains("giulia"), "{asked}");
    }

    /// Against the real network, by hand:
    /// `PIUMA_TEST_DOMAINS=studio.it,... cargo test -p piuma-core --lib
    /// finds_real_domains -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "asks real servers"]
    async fn finds_real_domains() {
        for domain in std::env::var("PIUMA_TEST_DOMAINS")
            .unwrap_or_default()
            .split(',')
            .filter(|d| !d.is_empty())
        {
            let found = discover(&format!("postmaster@{domain}")).await;
            println!("{domain}: {found:?}");
            assert!(found.is_some(), "{domain}");
        }
    }

    #[tokio::test]
    async fn from_url_reads_xml_and_follows_bounded_redirects() {
        use crate::safe_http::tests::{ok, redirect, serve, test_client};
        let (port, seen) = serve(vec![redirect("/config.xml", 302), ok(XML)]).await;
        let client = test_client(AUTOCONFIG_RULES, &[]);
        let url = format!("http://127.0.0.1:{port}/mail/config-v1.1.xml");
        let s = from_url_with(&client, &url, "matteo@studio.it")
            .await
            .unwrap();
        assert_eq!(s.imap, server("imap.studio.it", 993, Security::Tls));
        assert_eq!(s.smtp, server("smtp.studio.it", 587, Security::StartTls));
        assert_eq!(s.source, Source::Published);
        assert_eq!(seen.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn from_url_refuses_private_addresses_and_private_redirects() {
        use crate::safe_http::tests::{ok, redirect, serve, test_client};
        // Direct literal private / loopback / metadata addresses are refused
        // before any request is sent.
        assert_eq!(
            from_url("http://127.0.0.1/mail/config-v1.1.xml", "a@studio.it").await,
            None
        );
        assert_eq!(
            from_url("https://169.254.169.254/latest/meta-data/", "a@studio.it").await,
            None
        );
        // A domain resolving to a private IP is refused by PublicResolver.
        let client = test_client(AUTOCONFIG_RULES, &[("autoconfig.studio.it", "192.168.1.1")]);
        assert_eq!(
            from_url_with(
                &client,
                "http://autoconfig.studio.it/mail/config-v1.1.xml",
                "a@studio.it",
            )
            .await,
            None
        );
        // A redirect to a private address stops before reaching it.
        let (port, seen) = serve(vec![
            redirect("http://10.0.0.1/mail/config-v1.1.xml", 302),
            ok(XML),
        ])
        .await;
        let url = format!("http://127.0.0.1:{port}/mail/config-v1.1.xml");
        assert_eq!(from_url_with(&client, &url, "a@studio.it").await, None);
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn from_url_refuses_excess_redirects_and_oversized_bodies() {
        use crate::safe_http::tests::{ok, redirect, serve, test_client};
        let mut hops = vec![redirect("/next", 302); MAX_REDIRECTS + 1];
        hops.push(ok(XML));
        let (port, _) = serve(hops).await;
        let client = test_client(AUTOCONFIG_RULES, &[]);
        let url = format!("http://127.0.0.1:{port}/mail/config-v1.1.xml");
        assert_eq!(from_url_with(&client, &url, "a@studio.it").await, None);

        let huge = "x".repeat(MAX_AUTOCONFIG_BYTES + 1);
        let (port, _) = serve(vec![ok(&huge)]).await;
        let url = format!("http://127.0.0.1:{port}/mail/config-v1.1.xml");
        assert_eq!(from_url_with(&client, &url, "a@studio.it").await, None);
    }

    #[tokio::test]
    async fn from_url_decodes_iso_8859_1_lossily() {
        use crate::safe_http::tests::test_client;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let mut body = XML
                .replace(
                    "<domain>studio.it</domain>",
                    "<domain>studio.it</domain><displayName>Caf\0</displayName>",
                )
                .into_bytes();
            // Replace placeholder NUL with ISO-8859-1 0xE9 ('é').
            for b in &mut body {
                if *b == 0 {
                    *b = 0xE9;
                }
            }
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/xml; charset=iso-8859-1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = socket.write_all(head.as_bytes()).await;
            let _ = socket.write_all(&body).await;
            let _ = socket.shutdown().await;
        });
        let client = test_client(AUTOCONFIG_RULES, &[]);
        let url = format!("http://127.0.0.1:{port}/mail/config-v1.1.xml");
        let s = from_url_with(&client, &url, "matteo@studio.it")
            .await
            .unwrap();
        assert_eq!(s.imap, server("imap.studio.it", 993, Security::Tls));
    }
}
