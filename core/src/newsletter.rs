//! Newsletters: telling them from other mail by their list headers, how
//! long one takes to read, and leaving one.

use std::time::Duration;

use mail_parser::Message;

use crate::model::ListInfo;

/// The header fields [`list_info`] reads besides those of
/// [`crate::notify::HEADER_FIELDS`], for an IMAP fetch.
pub const HEADER_FIELDS: &str = "LIST-UNSUBSCRIBE-POST LIST-POST FEEDBACK-ID X-SES-OUTGOING \
     X-MAILGUN-SID X-SG-EID X-MC-USER X-MANDRILL-USER X-CSA-COMPLAINTS X-SFMC-STACK X-MSFBL \
     X-CAMPAIGN X-CAMPAIGNID";

/// Headers that mailing services (SES, Mailgun, SendGrid, Mailchimp,
/// Salesforce…) put on what they send, and people's mail never carries.
const SERVICE_MARKS: [&str; 11] = [
    "Feedback-ID",
    "X-SES-Outgoing",
    "X-Mailgun-Sid",
    "X-SG-EID",
    "X-MC-User",
    "X-Mandrill-User",
    "X-CSA-Complaints",
    "X-SFMC-Stack",
    "X-MSFBL",
    "X-Campaign",
    "X-CampaignID",
];

/// Words a minute, for the reading time.
const WORDS_A_MINUTE: u32 = 230;

/// What the list headers of `m` say. A newsletter is mail one can leave
/// (List-Unsubscribe) that takes no posts: a discussion list has a
/// List-Post address, an announcement list says "NO". Bulk is mail sent
/// to many or by a machine: Precedence, Auto-Submitted, a list nobody
/// posts to, or the marks of a mailing service.
pub fn list_info(m: &Message) -> ListInfo {
    let raw = |name: &'static str| {
        m.headers()
            .get(name)
            .and_then(|h| std::str::from_utf8(h.raw_value()).ok())
            .map(str::trim)
            .unwrap_or_default()
    };
    let submitted = raw("Auto-Submitted");
    let post = raw("List-Post");
    let discussion = !post.is_empty() && !post.eq_ignore_ascii_case("no");
    let bulk = ["bulk", "list", "junk"]
        .iter()
        .any(|p| raw("Precedence").eq_ignore_ascii_case(p))
        || !(submitted.is_empty() || submitted.eq_ignore_ascii_case("no"))
        || (!raw("List-Id").is_empty() && !discussion)
        || crate::automation::headers(m)
        || crate::automation::message(m)
        || SERVICE_MARKS.iter().any(|h| {
            m.headers()
                .get(*h)
                .and_then(|h| std::str::from_utf8(h.raw_value()).ok())
                .is_some()
        });
    let links = links(raw("List-Unsubscribe"));
    if links.is_empty() {
        return ListInfo {
            bulk,
            ..ListInfo::default()
        };
    }
    let pick = |scheme: &str| links.iter().find(|l| l.starts_with(scheme));
    let https = pick("https://");
    let one_click = https.is_some()
        && raw("List-Unsubscribe-Post")
            .to_ascii_lowercase()
            .contains("list-unsubscribe=one-click");
    ListInfo {
        newsletter: !discussion,
        unsubscribe: https
            .or_else(|| pick("http://"))
            .or_else(|| pick("mailto:"))
            .cloned()
            .unwrap_or_default(),
        one_click,
        bulk,
    }
}

/// The addresses of a List-Unsubscribe value, `<mailto:…>, <https://…>`,
/// that the app can use.
fn links(value: &str) -> Vec<String> {
    value
        .split('<')
        .skip(1)
        .filter_map(|part| part.split_once('>'))
        .map(|(link, _)| link.split_whitespace().collect::<String>())
        .filter(|l| {
            ["https://", "http://", "mailto:"]
                .iter()
                .any(|s| l.starts_with(s))
        })
        .collect()
}

/// Minutes to read `words` words, at least one; 0 when not known.
pub fn minutes(words: u32) -> u32 {
    if words == 0 {
        0
    } else {
        words.div_ceil(WORDS_A_MINUTE)
    }
}

/// How many words a message body has, as the reader shows it.
pub fn words(text: &str, html: Option<&str>) -> u32 {
    let shown = crate::reading::plain_text(&crate::reading::readable(text, html));
    shown.split_whitespace().count() as u32
}

/// A mailto unsubscribe, as the message to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsubscribeMail {
    pub to: String,
    pub subject: String,
    pub body: String,
}

/// The message a `mailto:` address asks for; None when it is not one.
pub fn mailto(link: &str) -> Option<UnsubscribeMail> {
    let rest = link.strip_prefix("mailto:")?;
    let (to, query) = rest.split_once('?').unwrap_or((rest, ""));
    // Percent decoding; a '+' stays a '+', as in an address.
    let decode = |s: &str| {
        url::form_urlencoded::parse(format!("x={}", s.replace('+', "%2B")).as_bytes())
            .next()
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default()
    };
    let to = decode(to);
    if !to.contains('@') {
        return None;
    }
    let mut out = UnsubscribeMail {
        to,
        subject: "unsubscribe".into(),
        body: String::new(),
    };
    for (key, value) in url::form_urlencoded::parse(query.replace('+', "%2B").as_bytes()) {
        match key.to_ascii_lowercase().as_str() {
            "subject" => out.subject = value.into_owned(),
            "body" => out.body = value.into_owned(),
            _ => {}
        }
    }
    Some(out)
}

#[derive(Debug, thiserror::Error)]
pub enum UnsubscribeError {
    #[error("not an https address")]
    BadAddress,
    /// The server answered with a redirect, which RFC 8058 forbids: the
    /// app doesn't follow it, and can't tell whether the list was left.
    #[error("the unsubscribe address answered with a redirect")]
    Redirected,
    #[error("{0}")]
    Fetch(#[from] crate::safe_http::FetchError),
}

impl From<reqwest::Error> for UnsubscribeError {
    fn from(e: reqwest::Error) -> Self {
        UnsubscribeError::Fetch(e.into())
    }
}

/// Whether a list can be left with one request, nothing shown: its
/// headers ask for it, a DKIM signature of the From domain that passed
/// covers them (`signed`, as RFC 8058 section 4 requires; a DMARC pass is
/// not enough, it can rest on SPF alone), and the address is a public
/// https one ([`public_https`]). Otherwise the app opens the page, or
/// shows the message it would send.
pub fn one_click_allowed(list: &ListInfo, signed: bool) -> bool {
    list.one_click && signed && public_https(&list.unsubscribe)
}

/// An https address on a public host name: not an IP address, nor a
/// name that only means something on the local network.
pub fn public_https(link: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(link) else {
        return false;
    };
    let Some(url::Host::Domain(host)) = url.host() else {
        return false;
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && host.contains('.')
        && ![".local", ".internal", ".localhost", ".lan", ".home.arpa"]
            .iter()
            .any(|s| host.ends_with(s))
}

/// Leaves a list with one POST, as RFC 8058 says: no cookies, no page.
///
/// Through [`crate::safe_http`]: https only, and only to a public address,
/// whatever the name resolves to. A redirect is never followed: RFC 8058
/// says the sender's server must not answer with one ("redirected POST
/// actions have historically not worked reliably"), and following it would
/// let a sender bounce the POST to another host. It is reported as
/// [`UnsubscribeError::Redirected`].
pub async fn one_click(link: &str) -> Result<(), UnsubscribeError> {
    if !public_https(link) {
        return Err(UnsubscribeError::BadAddress);
    }
    let url = reqwest::Url::parse(link).map_err(|_| UnsubscribeError::BadAddress)?;
    let client = crate::safe_http::SafeClient::new(one_click_rules(), None)?;
    post_one_click(&client, url).await
}

fn one_click_rules() -> crate::safe_http::Rules {
    crate::safe_http::Rules {
        https_only: true,
        max_redirects: 0,
        timeout: Duration::from_secs(20),
    }
}

async fn post_one_click(
    client: &crate::safe_http::SafeClient,
    url: reqwest::Url,
) -> Result<(), UnsubscribeError> {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::CONTENT_TYPE,
        reqwest::header::HeaderValue::from_static("application/x-www-form-urlencoded"),
    );
    let response = client
        .post(url, headers, "List-Unsubscribe=One-Click")
        .await?;
    if response.status().is_redirection() {
        return Err(UnsubscribeError::Redirected);
    }
    response.error_for_status()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mail_parser::MessageParser;

    fn info(headers: &str) -> ListInfo {
        let raw = format!("From: a@b.it\r\n{headers}\r\nHello");
        list_info(&MessageParser::default().parse(raw.as_bytes()).unwrap())
    }

    #[test]
    fn newsletters_by_their_headers() {
        assert_eq!(info("Subject: Dinner\r\n"), ListInfo::default());
        // Bulk and automatic mail, with no list to leave.
        assert!(info("Precedence: Bulk\r\n").bulk);
        assert!(info("Auto-Submitted: auto-generated\r\n").bulk);
        assert!(!info("Auto-Submitted: no\r\n").bulk);
        // Sent by a mailing service, or to a list nobody posts to.
        assert!(info("Feedback-ID: 1:order:aliexpress\r\n").bulk);
        assert!(info("X-SFMC-Stack: 7\r\n").bulk);
        assert!(info("List-Id: <offers.shop.it>\r\n").bulk);
        assert!(!info("List-Id: <dev.b.it>\r\nList-Post: <mailto:dev@b.it>\r\n").bulk);
        let n = info(
            "List-Unsubscribe: <mailto:u@shop.it?subject=leave>,\r\n <https://shop.it/u?id=1>\r\n\
             List-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n",
        );
        assert_eq!(
            n,
            ListInfo {
                newsletter: true,
                unsubscribe: "https://shop.it/u?id=1".into(),
                one_click: true,
                bulk: false,
            }
        );
        let m = info("List-Unsubscribe: <mailto:u@shop.it>\r\nList-Post: NO\r\n");
        assert!(m.newsletter && !m.one_click);
        assert_eq!(m.unsubscribe, "mailto:u@shop.it");
        // A discussion list can be left, but it is people writing.
        let d = info(
            "List-Id: <dev.b.it>\r\nList-Post: <mailto:dev@b.it>\r\n\
             List-Unsubscribe: <https://b.it/leave>\r\n",
        );
        assert!(!d.newsletter && !d.one_click);
        assert_eq!(d.unsubscribe, "https://b.it/leave");
    }

    #[test]
    fn reading_time() {
        assert_eq!(minutes(0), 0);
        assert_eq!(minutes(1), 1);
        assert_eq!(minutes(230), 1);
        assert_eq!(minutes(1900), 9);
        assert_eq!(words("one two  three\nfour", None), 4);
    }

    #[test]
    fn mailto_unsubscribe() {
        assert_eq!(
            mailto("mailto:leave%40shop.it?subject=Unsubscribe%20me&body=id%3D7"),
            Some(UnsubscribeMail {
                to: "leave@shop.it".into(),
                subject: "Unsubscribe me".into(),
                body: "id=7".into(),
            })
        );
        assert_eq!(mailto("mailto:u@shop.it").unwrap().subject, "unsubscribe");
        assert_eq!(mailto("https://shop.it/u"), None);
        assert_eq!(mailto("mailto:?subject=x"), None);
    }

    #[test]
    fn one_click_needs_proof_and_a_public_address() {
        let list = ListInfo {
            newsletter: true,
            unsubscribe: "https://shop.example/u?id=1".into(),
            one_click: true,
            ..ListInfo::default()
        };
        assert!(one_click_allowed(&list, true));
        // Headers nothing vouches for: the page opens instead.
        assert!(!one_click_allowed(&list, false));
        for link in [
            "https://192.168.1.1/reset",
            "https://[::1]/x",
            "https://router.local/x",
            "https://intranet/x",
            "https://user:pw@shop.example/u",
            "http://shop.example/u",
        ] {
            let l = ListInfo {
                unsubscribe: link.into(),
                ..list.clone()
            };
            assert!(!one_click_allowed(&l, true), "{link}");
        }
        let no = ListInfo {
            one_click: false,
            ..list
        };
        assert!(!one_click_allowed(&no, true));
    }

    #[tokio::test]
    async fn one_click_takes_only_https() {
        assert!(matches!(
            one_click("http://shop.it/u").await,
            Err(UnsubscribeError::BadAddress)
        ));
    }

    #[tokio::test]
    async fn one_click_refuses_names_of_the_local_network() {
        // A public-looking name that resolves to a private address: the
        // POST never leaves.
        let client = crate::safe_http::tests::test_client(
            one_click_rules(),
            &[("shop.example", "192.168.1.1")],
        );
        let got = post_one_click(&client, "https://shop.example/u".parse().unwrap()).await;
        assert!(
            matches!(
                got,
                Err(UnsubscribeError::Fetch(
                    crate::safe_http::FetchError::Refused(_)
                ))
            ),
            "{got:?}"
        );
    }

    #[tokio::test]
    async fn one_click_is_never_redirected() {
        // A 307 keeps the method and body: following it would POST into
        // the local network. The server on 127.0.0.1 stands for the
        // sender's (plain http, so the rules here allow it).
        use crate::safe_http::tests::{ok, redirect, serve, test_client};
        let (port, seen) = serve(vec![redirect("http://10.0.0.1/reset", 307), ok("")]).await;
        let rules = crate::safe_http::Rules {
            https_only: false,
            ..one_click_rules()
        };
        let client = test_client(rules, &[]);
        let url = format!("http://127.0.0.1:{port}/u").parse().unwrap();
        let got = post_one_click(&client, url).await;
        assert!(matches!(got, Err(UnsubscribeError::Redirected)), "{got:?}");
        assert_eq!(seen.lock().unwrap().as_slice(), ["POST /u HTTP/1.1"]);
        // A server that does as RFC 8058 says.
        let (port, _) = serve(vec![ok("")]).await;
        let url = format!("http://127.0.0.1:{port}/u").parse().unwrap();
        post_one_click(&client, url).await.unwrap();
    }
}
