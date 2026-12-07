//! The POP3 client against a real server: Dovecot, started by
//! `tools/test-pop3-server.sh`. Skipped unless it runs:
//!
//!     PIUMA_TEST_POP3=127.0.0.1:31995 cargo test -p piuma-core --test pop3_server
//!
//! `PIUMA_TEST_POP3` is POP3 over TLS; the STLS port (31110) and the IMAP
//! port the tests put mail in with (31144) are the script's, or
//! `PIUMA_TEST_POP3_STLS` and `PIUMA_TEST_POP3_IMAP`. Every test signs in
//! as its own user, so it has its own empty mailbox.

use std::sync::atomic::{AtomicU32, Ordering};

use piuma_core::auth::Login;
use piuma_core::pop3::{Method, Pop3Config, Pop3Error, Session, Timing};
use piuma_core::tls::Pin;
use piuma_core::Security;
use tokio::net::TcpStream;

struct Server {
    host: String,
    tls_port: u16,
    stls_port: u16,
    imap_port: u16,
}

fn port(var: &str, default: u16) -> u16 {
    std::env::var(var)
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(default)
}

fn server() -> Option<Server> {
    let addr = std::env::var("PIUMA_TEST_POP3").ok()?;
    let (host, tls_port) = addr.rsplit_once(':')?;
    Some(Server {
        host: host.to_owned(),
        tls_port: tls_port.parse().ok()?,
        stls_port: port("PIUMA_TEST_POP3_STLS", 31110),
        imap_port: port("PIUMA_TEST_POP3_IMAP", 31144),
    })
}

fn user(test: &str) -> String {
    static RUN: AtomicU32 = AtomicU32::new(0);
    let n = RUN.fetch_add(1, Ordering::Relaxed);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    format!("{test}-{stamp}-{n}")
}

/// The server's self-signed certificate, trusted the way a person trusts
/// it: the first connection refuses it and shows its fingerprint.
async fn pin(server: &Server) -> Pin {
    let cfg = Pop3Config {
        host: server.host.clone(),
        port: server.tls_port,
        security: Security::Tls,
        username: "nobody".into(),
        login: Login::password("test"),
    };
    let refused = match Session::open(&cfg).await {
        Err(Pop3Error::Certificate(refused)) => refused,
        other => panic!("the test certificate was not refused: {other:?}"),
    };
    Pin {
        host: server.host.clone(),
        sha256: piuma_core::cert::parse_fingerprint(&refused.cert.fingerprint).unwrap(),
    }
}

async fn config(server: &Server, security: Security, user: &str, password: &str) -> Pop3Config {
    let port = match security {
        Security::StartTls => server.stls_port,
        _ => server.tls_port,
    };
    Pop3Config {
        host: server.host.clone(),
        port,
        security,
        username: user.into(),
        login: Login::password(password).with_pins(vec![pin(server).await]),
    }
}

/// Puts messages in `user`'s inbox over IMAP, as mail arriving would.
async fn deliver(server: &Server, user: &str, messages: &[String]) {
    let tcp = TcpStream::connect((server.host.as_str(), server.imap_port))
        .await
        .unwrap();
    let mut client = async_imap::Client::new(tcp);
    client.read_response().await.unwrap();
    let mut session = client
        .login(user, "test")
        .await
        .map_err(|(e, _)| e)
        .unwrap();
    for raw in messages {
        session.append("INBOX", None, None, raw).await.unwrap();
    }
    session.logout().await.unwrap();
}

fn message(n: usize, body: &str) -> String {
    format!(
        "From: Alice <alice@example.org>\r\nTo: bob@example.org\r\nSubject: Message {n}\r\n\
         Message-ID: <{n}@example.org>\r\n\r\n{body}\r\n"
    )
}

async fn uidls(session: &mut Session) -> Vec<(u32, String)> {
    let mut all = Vec::new();
    session
        .uidl(|n, id| all.push((n, id.to_owned())))
        .await
        .unwrap();
    all
}

#[tokio::test]
async fn downloads_and_deletes_only_at_quit() {
    let Some(server) = server() else { return };
    let user = user("pop3-quit");
    let messages = vec![
        message(1, "first"),
        // Lines that start with a dot travel stuffed and come back as sent.
        message(2, ".\r\n..two dots\r\n.one dot\r\nend"),
        message(3, &"long line ".repeat(2000)),
    ];
    deliver(&server, &user, &messages).await;
    let cfg = config(&server, Security::Tls, &user, "test").await;

    let mut s = Session::open(&cfg).await.unwrap();
    // Dovecot offers SCRAM-SHA-256: the strongest is used.
    assert_eq!(s.method(), Method::ScramSha256);
    let stat = s.stat().await.unwrap();
    assert_eq!(stat.count, 3);
    let ids = uidls(&mut s).await;
    assert_eq!(ids.len(), 3);
    let mut sizes = Vec::new();
    s.list(|n, size| sizes.push((n, size))).await.unwrap();
    assert_eq!(sizes.iter().map(|s| s.1).sum::<u64>(), stat.size);
    for (i, sent) in messages.iter().enumerate() {
        let n = i as u32 + 1;
        let got = s
            .retr(n, piuma_core::pop3::AUTO_DOWNLOAD_MAX)
            .await
            .unwrap();
        assert_eq!(String::from_utf8(got).unwrap(), *sent);
        assert_eq!(s.uidl_of(n).await.unwrap(), ids[i].1);
        assert_eq!(s.list_of(n).await.unwrap(), sizes[i].1);
    }
    let head = String::from_utf8(s.top_headers(3).await.unwrap()).unwrap();
    assert!(head.contains("Subject: Message 3\r\n"));
    assert!(head.ends_with("\r\n\r\n"));
    assert!(!head.contains("long line"));
    // Too small a limit: refused, and the session is over.
    assert!(matches!(s.retr(3, 1024).await, Err(Pop3Error::TooLarge)));

    // Marked, then the session dropped: nothing is deleted.
    let mut s = Session::open(&cfg).await.unwrap();
    s.dele(1).await.unwrap();
    drop(s);
    let mut s = Session::open(&cfg).await.unwrap();
    assert_eq!(s.stat().await.unwrap().count, 3);

    // Marked, unmarked: nothing either.
    s.dele(1).await.unwrap();
    s.rset().await.unwrap();
    s.quit().await.unwrap();
    let mut s = Session::open(&cfg).await.unwrap();
    assert_eq!(s.stat().await.unwrap().count, 3);

    // Marked and QUIT: gone, and the others keep their ids.
    s.dele(1).await.unwrap();
    assert!(matches!(s.retr(1, 1024).await, Err(Pop3Error::Gone)));
    s.quit().await.unwrap();
    let mut s = Session::open(&cfg).await.unwrap();
    assert_eq!(s.stat().await.unwrap().count, 2);
    assert_eq!(
        uidls(&mut s)
            .await
            .into_iter()
            .map(|i| i.1)
            .collect::<Vec<_>>(),
        [ids[1].1.clone(), ids[2].1.clone()]
    );
    s.quit().await.unwrap();
}

#[tokio::test]
async fn every_way_of_signing_in_works_over_stls() {
    let Some(server) = server() else { return };
    let user = user("pop3-stls");
    deliver(&server, &user, &[message(1, "hello")]).await;
    let cfg = config(&server, Security::StartTls, &user, "test").await;
    for method in [
        Method::ScramSha256,
        Method::Plain,
        Method::User,
        Method::Login,
    ] {
        let mut s = Session::open_with(&cfg, Timing::default(), Some(method))
            .await
            .unwrap_or_else(|e| panic!("{method:?}: {e}"));
        assert_eq!(s.method(), method);
        assert_eq!(s.stat().await.unwrap().count, 1);
        s.quit().await.unwrap();
    }
}

#[tokio::test]
async fn a_wrong_password_is_refused_for_good() {
    let Some(server) = server() else { return };
    let user = user("pop3-wrong");
    // Few tries: Dovecot slows down every sign-in from an address that
    // keeps failing.
    for (security, method) in [
        (Security::Tls, None),
        (Security::StartTls, Some(Method::User)),
    ] {
        let cfg = config(&server, security, &user, "not-the-password").await;
        let e = Session::open_with(&cfg, Timing::default(), method)
            .await
            .unwrap_err();
        assert!(
            matches!(e, Pop3Error::Auth),
            "{security:?} {method:?}: {e:?}"
        );
        assert!(!e.is_offline());
    }
}

#[tokio::test]
async fn an_empty_mailbox_lists_nothing() {
    let Some(server) = server() else { return };
    let user = user("pop3-empty");
    let cfg = config(&server, Security::Tls, &user, "test").await;
    let mut s = Session::open(&cfg).await.unwrap();
    assert_eq!(s.stat().await.unwrap().count, 0);
    assert!(uidls(&mut s).await.is_empty());
    s.quit().await.unwrap();
}
