//! Finding a mailbox's server settings from the email address alone.
//!
//! Tried in order, stopping at the first answer:
//! 1. Providers the engine already knows (no network).
//! 2. The domain's own autoconfig file (Thunderbird format), asked of the
//!    domain itself: `autoconfig.<domain>` and `<domain>/.well-known`.
//! 3. The domain's mail servers (its MX records): a custom domain hosted
//!    by a provider the engine knows (Aruba, Google, Fastmail…) gets that
//!    provider's settings.
//! 4. The usual host names (`imap.<domain>`, `mail.<domain>`…), kept only
//!    when a connection to them actually opens.
//!
//! Providers that sign in with OAuth (Microsoft 365 and Outlook.com,
//! Gmail; see [`crate::oauth`]) are told apart by domain and by MX, and
//! [`Settings::oauth`] names them, so the app offers their sign-in page
//! rather than a password field.
//!
//! Nothing here asks a third party: the address never leaves the device
//! except towards the person's own mail domain, and the MX lookup goes to
//! the system's own DNS resolver.

use std::time::Duration;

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
    let first = reqwest::Url::parse_with_params(
        &format!("https://autoconfig.{domain}/mail/config-v1.1.xml"),
        [("emailaddress", email.trim())],
    )
    .ok()?;
    let urls = [
        first.to_string(),
        format!("https://{domain}/.well-known/autoconfig/mail/config-v1.1.xml"),
    ];
    for url in &urls {
        if let Some(s) = from_url(url, email).await {
            // HTTPS authenticates the autoconfig host, but a dangling
            // subdomain may still be controlled by someone else.
            if trusted_settings(&s, &domain) {
                return Some(s);
            }
        }
    }
    // Some hosts serve autoconfig only over plain HTTP: Aruba points
    // autoconfig.<domain> at a server whose certificate is for aruba.it.
    // Anyone on the network could rewrite that answer, so it is kept only
    // when it names the domain's own servers or a provider the engine knows.
    // Anyone could also read the request: it leaves the address out.
    let plain = format!("http://autoconfig.{domain}/mail/config-v1.1.xml");
    if let Some(s) = from_url(&plain, email).await {
        if trusted_settings(&s, &domain) {
            return Some(s);
        }
    }
    let mx = mx_hosts(&domain).await;
    if let Some((imap, smtp)) = mx.iter().find_map(|h| by_mx(h)) {
        let oauth = mx
            .iter()
            .find_map(|h| crate::oauth::for_mx(h))
            .map(|p| p.id.clone());
        return Some(Settings {
            imap,
            smtp,
            username: email.trim().to_owned(),
            source: Source::Known,
            oauth,
        });
    }
    guess(email).await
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
    let (_, domain) = split(email)?;
    let (imap, smtp) = preset(&domain)?;
    Some(Settings {
        imap,
        smtp,
        username: email.trim().to_owned(),
        source: Source::Known,
        oauth: crate::oauth::for_domain(&domain).map(|p| p.id.clone()),
    })
}

/// The IMAP and SMTP servers of a provider's own domain.
fn preset(domain: &str) -> Option<(Server, Server)> {
    use Security::{StartTls, Tls};
    // OAuth providers' own servers come with their definition.
    if let Some(p) = crate::oauth::for_domain(domain) {
        return Some((p.imap(), p.smtp()));
    }
    Some(match domain {
        "icloud.com" | "me.com" | "mac.com" => (
            server("imap.mail.me.com", 993, Tls),
            server("smtp.mail.me.com", 587, StartTls),
        ),
        "yahoo.com" | "yahoo.it" | "ymail.com" => (
            server("imap.mail.yahoo.com", 993, Tls),
            server("smtp.mail.yahoo.com", 465, Tls),
        ),
        "aol.com" => (
            server("imap.aol.com", 993, Tls),
            server("smtp.aol.com", 465, Tls),
        ),
        "fastmail.com" | "fastmail.fm" => (
            server("imap.fastmail.com", 993, Tls),
            server("smtp.fastmail.com", 465, Tls),
        ),
        "gmx.com" | "gmx.net" | "gmx.de" | "gmx.it" => (
            server("imap.gmx.net", 993, Tls),
            server("mail.gmx.net", 465, Tls),
        ),
        "zoho.com" | "zohomail.com" => (
            server("imap.zoho.com", 993, Tls),
            server("smtp.zoho.com", 465, Tls),
        ),
        "libero.it" | "inwind.it" | "iol.it" | "blu.it" => (
            server("imapmail.libero.it", 993, Tls),
            server("smtp.libero.it", 465, Tls),
        ),
        "virgilio.it" => (
            server("in.virgilio.it", 993, Tls),
            server("out.virgilio.it", 465, Tls),
        ),
        "tim.it" => (
            server("imap.tim.it", 993, Tls),
            server("smtp.tim.it", 465, Tls),
        ),
        "alice.it" | "tin.it" => (
            server("in.alice.it", 993, Tls),
            server("out.alice.it", 465, Tls),
        ),
        "fastwebnet.it" => (
            server("imap.fastwebnet.it", 993, Tls),
            server("smtp.fastwebnet.it", 465, Tls),
        ),
        "aruba.it" => (
            server("imaps.aruba.it", 993, Tls),
            server("smtps.aruba.it", 465, Tls),
        ),
        _ => return None,
    })
}

/// One address domain of each provider [`preset`] knows, for
/// [`well_known_host`].
const PRESET_DOMAINS: &[&str] = &[
    "icloud.com",
    "yahoo.com",
    "aol.com",
    "fastmail.com",
    "gmx.com",
    "zoho.com",
    "libero.it",
    "virgilio.it",
    "tim.it",
    "alice.it",
    "fastwebnet.it",
    "aruba.it",
];

/// Whether `host` is a server of a provider the engine knows (an OAuth
/// provider's, or one of the presets): their certificates are always
/// vouched for by an authority, so one that isn't means someone is in
/// the way, and it is never trusted by hand.
pub fn well_known_host(host: &str) -> bool {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    if crate::oauth::providers().iter().any(|p| p.serves(&host)) {
        return true;
    }
    PRESET_DOMAINS
        .iter()
        .filter_map(|d| preset(d))
        .any(|(imap, smtp)| {
            imap.host.eq_ignore_ascii_case(&host) || smtp.host.eq_ignore_ascii_case(&host)
        })
}

/// A custom domain whose mail a known provider receives, by the host name
/// of one of its MX records.
pub fn by_mx(host: &str) -> Option<(Server, Server)> {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let under = |suffix: &str| host == suffix || host.ends_with(&format!(".{suffix}"));
    // Aruba's certified mail (PEC) has servers of its own, not the ones of
    // its ordinary mail.
    let provider = if under("aruba.it") && !under("pec.aruba.it") {
        "aruba.it"
    } else if let Some(p) = crate::oauth::for_mx(&host) {
        return Some((p.imap(), p.smtp()));
    } else if under("messagingengine.com") {
        "fastmail.com"
    } else if under("icloud.com") {
        "icloud.com"
    } else if under("zoho.com") {
        "zoho.com"
    } else {
        return None;
    };
    preset(provider)
}

/// Whether published settings only name servers of the
/// address's own domain or of a provider the engine knows.
fn trusted_settings(s: &Settings, domain: &str) -> bool {
    let ok = |host: &str| {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        host == domain
            || host.ends_with(&format!(".{domain}"))
            || by_mx(&host).is_some()
            // Aruba's servers for certified mail, which `by_mx` leaves out.
            || host.ends_with(".pec.aruba.it")
            || crate::oauth::providers()
                .iter()
                .any(|p| p.imap().host == host || p.smtp().host == host)
    };
    ok(&s.imap.host) && ok(&s.smtp.host)
}

/// The domain's MX hosts, most preferred first; empty when DNS can't say.
async fn mx_hosts(domain: &str) -> Vec<String> {
    let Ok(builder) = hickory_resolver::Resolver::builder_tokio() else {
        return Vec::new();
    };
    let Ok(resolver) = builder.build() else {
        return Vec::new();
    };
    let lookup = resolver.mx_lookup(format!("{domain}."));
    let Ok(Ok(found)) = tokio::time::timeout(Duration::from_secs(4), lookup).await else {
        return Vec::new();
    };
    let mut mx: Vec<_> = found
        .answers()
        .iter()
        .filter_map(|r| match &r.data {
            hickory_resolver::proto::rr::RData::MX(mx) => {
                Some((mx.preference, mx.exchange.to_ascii()))
            }
            _ => None,
        })
        .collect();
    mx.sort();
    mx.into_iter().map(|(_, host)| host).collect()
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
    let client = crate::safe_http::SafeClient::new(
        AUTOCONFIG_RULES,
        Some(concat!("PiumaMail/", env!("CARGO_PKG_VERSION"))),
    )
    .ok()?;
    from_url_with(&client, url, email).await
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

/// Tries the usual host names and keeps the first that answers.
async fn guess(email: &str) -> Option<Settings> {
    let (_, domain) = split(email)?;
    let imap = first_open(&[
        (format!("imap.{domain}"), 993, Security::Tls),
        (format!("mail.{domain}"), 993, Security::Tls),
    ])
    .await?;
    let smtp = first_open(&[
        (format!("smtp.{domain}"), 465, Security::Tls),
        (format!("smtp.{domain}"), 587, Security::StartTls),
        (format!("mail.{domain}"), 465, Security::Tls),
        (format!("mail.{domain}"), 587, Security::StartTls),
    ])
    .await?;
    Some(Settings {
        imap,
        smtp,
        username: email.trim().to_owned(),
        source: Source::Guessed,
        oauth: None,
    })
}

async fn first_open(candidates: &[(String, u16, Security)]) -> Option<Server> {
    for (host, port, security) in candidates {
        let attempt = TcpStream::connect((host.as_str(), *port));
        if let Ok(Ok(_)) = tokio::time::timeout(Duration::from_secs(4), attempt).await {
            return Some(server(host, *port, *security));
        }
    }
    None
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
        // Every preset is in the list.
        for domain in PRESET_DOMAINS {
            assert!(preset(domain).is_some(), "{domain}");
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
