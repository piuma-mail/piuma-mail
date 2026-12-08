//! Microsoft contacts from Graph, end to end against a server inside the
//! test standing for `graph.microsoft.com` (`graph::serve_graph_for_tests`):
//! folders, delta pages and links, removals, a delta link Graph forgot,
//! a busy Graph, and the token never leaving it. Nothing calls Microsoft.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use piuma_core::carddav::CardDavError;
use piuma_core::contacts::{BookState, ContactWrite, RemoteCard};
use piuma_core::graph::{self, Graph};

/// What the server was sent: "path authorization".
type Seen = Arc<Mutex<Vec<String>>>;

struct Server {
    base: String,
    seen: Seen,
}

/// A small PNG, as a contact's photo.
fn png() -> Vec<u8> {
    let mut out = Vec::new();
    image::RgbaImage::from_pixel(40, 40, image::Rgba([200, 120, 40, 255]))
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
    out
}

fn contact(id: &str, key: &str, name: &str, email: Option<&str>) -> String {
    let emails = email.map_or(String::new(), |e| format!(r#"{{"address":"{e}"}}"#));
    format!(
        r#"{{"id":"{id}","changeKey":"{key}","displayName":"{name}","emailAddresses":[{emails}]}}"#
    )
}

/// The server, for the whole run (Graph's origin is one per process).
fn server() -> &'static Server {
    static SERVER: OnceLock<Server> = OnceLock::new();
    SERVER.get_or_init(|| {
        piuma_core::jmap::allow_loopback_http_for_tests();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        graph::serve_graph_for_tests(&base);
        let seen: Seen = Seen::default();
        let kept = seen.clone();
        let busy = Arc::new(AtomicUsize::new(0));
        let b = base.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let (kept, busy, base) = (kept.clone(), busy.clone(), b.clone());
                std::thread::spawn(move || {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let head = loop {
                        let n = stream.read(&mut chunk).unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        let text = String::from_utf8_lossy(&buf).to_string();
                        if let Some(end) = text.find("\r\n\r\n") {
                            break text[..end].to_owned();
                        }
                    };
                    let path = head
                        .lines()
                        .next()
                        .and_then(|l| l.split(' ').nth(1))
                        .unwrap_or("")
                        .to_owned();
                    let auth = head
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("authorization")
                                .then(|| v.trim().to_owned())
                        })
                        .unwrap_or_default();
                    kept.lock().unwrap().push(format!("{path} {auth}"));
                    let (status, headers, body) = answer(&base, &path, &auth, &busy);
                    let mut out = format!(
                        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n",
                        body.len()
                    )
                    .into_bytes();
                    out.extend_from_slice(&body);
                    let _ = stream.write_all(&out);
                });
            }
        });
        Server { base, seen }
    })
}

fn json(body: String) -> (u16, String, Vec<u8>) {
    (
        200,
        "Content-Type: application/json\r\n".into(),
        body.into_bytes(),
    )
}

fn answer(base: &str, path: &str, auth: &str, busy: &AtomicUsize) -> (u16, String, Vec<u8>) {
    if auth != "Bearer good" {
        return (401, String::new(), Vec::new());
    }
    let me = "/v1.0/me";
    let (route, query) = path.split_once('?').unwrap_or((path, ""));
    match route {
        r if r == format!("{me}/contactFolders") && !query.contains("page=2") => json(format!(
            r#"{{"value":[{{"id":"F/1","displayName":"Work"}},{{"id":"..","displayName":"Odd"}}],"@odata.nextLink":"{base}{me}/contactFolders?page=2"}}"#
        )),
        r if r == format!("{me}/contactFolders") => json(r#"{"value":[{"id":"F2"}]}"#.into()),
        r if r == format!("{me}/contacts/delta") && query.contains("deltatoken=d1") => json(format!(
            r#"{{"value":[{{"id":"c2","@removed":{{"reason":"deleted"}}}},{}],"@odata.deltaLink":"{base}{me}/contacts/delta?$deltatoken=d2"}}"#,
            contact("c1", "k1b", "Ada King", Some("ada@example.org"))
        )),
        r if r == format!("{me}/contacts/delta") && query.contains("deltatoken=forgotten") => {
            (410, String::new(), br#"{"error":{"code":"syncStateNotFound"}}"#.to_vec())
        }
        r if r == format!("{me}/contacts/delta") && query.contains("skiptoken=p2") => json(format!(
            r#"{{"value":[{}],"@odata.deltaLink":"{base}{me}/contacts/delta?$deltatoken=d1"}}"#,
            contact("c3", "k3", "Grace Hopper", Some("grace@example.org"))
        )),
        r if r == format!("{me}/contacts/delta") => json(format!(
            r#"{{"value":[{},{}],"@odata.nextLink":"{base}{me}/contacts/delta?$skiptoken=p2"}}"#,
            contact("c1", "k1", "Ada Lovelace", Some("Ada@Example.org")),
            contact("c2", "k2", "No Address", None)
        )),
        r if r == format!("{me}/contacts/c1/photo/$value") => (
            200,
            "Content-Type: image/png\r\n".into(),
            png(),
        ),
        r if r == format!("{me}/contactFolders/busy/contacts/delta") => {
            if busy.fetch_add(1, Ordering::SeqCst) == 0 {
                (429, "Retry-After: 0\r\n".into(), Vec::new())
            } else {
                json(format!(
                    r#"{{"value":[],"@odata.deltaLink":"{base}{me}/contactFolders/busy/contacts/delta?$deltatoken=b1"}}"#
                ))
            }
        }
        r if r == format!("{me}/contactFolders/elsewhere/contacts/delta") => json(
            r#"{"value":[],"@odata.nextLink":"https://evil.example/v1.0/me/contacts/delta?$skiptoken=x"}"#
                .into(),
        ),
        r if r == format!("{me}/contactFolders/moved/contacts/delta") => (
            302,
            format!("Location: {base}/stolen\r\n"),
            Vec::new(),
        ),
        r if r == format!("{me}/contactFolders/big/contacts/delta") => {
            json(format!(r#"{{"value":[],"pad":"{}"}}"#, "x".repeat(graph::MAX_PAGE)))
        }
        _ => (404, String::new(), Vec::new()),
    }
}

/// What a sync asked the store to do.
#[derive(Default, Debug)]
struct Written {
    cards: Vec<RemoteCard>,
    removed: Vec<String>,
    done: Option<BookState>,
}

async fn sync(
    graph: &Graph,
    book: &str,
    state: &BookState,
    known: &HashMap<String, String>,
) -> (Result<piuma_core::carddav::Synced, CardDavError>, Written) {
    let mut w = Written::default();
    let r = graph
        .sync(book, state, known, |write| {
            match write {
                ContactWrite::Cards(c) => w.cards.extend_from_slice(c),
                ContactWrite::Removed(r) => w.removed.extend_from_slice(r),
                ContactWrite::Done(s) => w.done = Some(s.clone()),
                ContactWrite::Planned(_) => {}
            }
            Ok(())
        })
        .await;
    (r, w)
}

fn book(name: &str) -> String {
    format!("{}/v1.0/me/contactFolders/{name}/contacts", server().base)
}

#[tokio::test]
async fn the_folders_are_the_default_one_and_those_in_it() {
    let s = server();
    let g = Graph::new("good").unwrap();
    let books = g.books().await.unwrap();
    let urls: Vec<_> = books.books.iter().map(|b| b.url.as_str()).collect();
    assert_eq!(
        urls,
        [
            format!("{}/v1.0/me/contacts", s.base),
            // The id stays one segment.
            format!("{}/v1.0/me/contactFolders/F%2F1/contacts", s.base),
            format!("{}/v1.0/me/contactFolders/F2/contacts", s.base),
        ]
    );
    assert_eq!(books.books[1].name, "Work");
    assert_eq!(books.books[2].name, "Contacts");
    // A token refused: the sign-in, for the caller to renew once.
    let refused = Graph::new("stale").unwrap().books().await;
    assert!(matches!(refused, Err(CardDavError::WrongPassword)));
}

#[tokio::test]
async fn a_delta_reads_everything_then_what_changed() {
    let s = server();
    let g = Graph::new("good").unwrap();
    let default = graph::default_book();
    let (r, w) = sync(&g, &default, &BookState::default(), &HashMap::new()).await;
    let synced = r.unwrap();
    assert_eq!(synced.fetched, 3);
    let by_id: HashMap<_, _> = w.cards.iter().map(|c| (c.href.as_str(), c)).collect();
    assert_eq!(by_id["c1"].card.name, "Ada Lovelace");
    assert_eq!(by_id["c1"].card.emails[0].email, "ada@example.org");
    assert_eq!(by_id["c1"].etag, "k1");
    // The photo is kept as a thumbnail; one without an address isn't
    // asked for; one Graph has none of is simply without.
    assert!(by_id["c1"].card.photo.is_some());
    assert!(by_id["c3"].card.photo.is_none());
    let seen = s.seen.lock().unwrap().clone();
    assert!(!seen.iter().any(|r| r.contains("/c2/photo")));
    let state = w.done.unwrap();
    assert_eq!(
        state.sync_token.as_deref(),
        Some(format!("{}/v1.0/me/contacts/delta?$deltatoken=d1", s.base).as_str())
    );
    // Then what changed: one removed, one changed, one as it was.
    let known: HashMap<String, String> = [("c1", "k1"), ("c2", "k2"), ("c3", "k3")]
        .into_iter()
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
        .collect();
    let (r, w) = sync(&g, &default, &state, &known).await;
    assert_eq!(r.unwrap().removed, 1);
    assert_eq!(w.removed, ["c2"]);
    assert_eq!(
        w.cards.iter().map(|c| c.href.as_str()).collect::<Vec<_>>(),
        ["c1"]
    );
    assert_eq!(w.cards[0].card.name, "Ada King");
    assert!(w
        .done
        .unwrap()
        .sync_token
        .unwrap()
        .ends_with("deltatoken=d2"));
}

#[tokio::test]
async fn a_delta_link_graph_forgot_starts_again_from_nothing() {
    let s = server();
    let g = Graph::new("good").unwrap();
    let state = BookState {
        sync_token: Some(format!(
            "{}/v1.0/me/contacts/delta?$deltatoken=forgotten",
            s.base
        )),
        ctag: None,
    };
    // A contact this device has that Graph no longer lists goes.
    let known: HashMap<String, String> = [("gone".to_owned(), "k".to_owned())].into();
    let (r, w) = sync(&g, &graph::default_book(), &state, &known).await;
    r.unwrap();
    assert_eq!(w.cards.len(), 3);
    assert_eq!(w.removed, ["gone"]);
    // A delta link kept that isn't Graph's is never followed: from
    // nothing again.
    let state = BookState {
        sync_token: Some("https://evil.example/v1.0/me/contacts/delta".into()),
        ctag: None,
    };
    let (r, _) = sync(&g, &graph::default_book(), &state, &HashMap::new()).await;
    r.unwrap();
}

#[tokio::test]
async fn a_busy_graph_is_waited_for() {
    let g = Graph::new("good").unwrap();
    let (r, w) = sync(&g, &book("busy"), &BookState::default(), &HashMap::new()).await;
    r.unwrap();
    assert!(w
        .done
        .unwrap()
        .sync_token
        .unwrap()
        .ends_with("deltatoken=b1"));
}

#[tokio::test]
async fn the_token_never_leaves_graph() {
    let s = server();
    let g = Graph::new("good").unwrap();
    // A book that isn't Graph's: refused before any request.
    let before = s.seen.lock().unwrap().len();
    for elsewhere in [
        "https://evil.example/v1.0/me/contacts",
        "https://graph.microsoft.com.example.org/v1.0/me/contacts",
    ] {
        let (r, _) = sync(&g, elsewhere, &BookState::default(), &HashMap::new()).await;
        assert!(matches!(r, Err(CardDavError::Untrusted(_))), "{elsewhere}");
    }
    let other_user = format!("{}/v1.0/users/someone/contacts", s.base);
    let (r, _) = sync(&g, &other_user, &BookState::default(), &HashMap::new()).await;
    assert!(matches!(r, Err(CardDavError::Untrusted(_))));
    assert_eq!(s.seen.lock().unwrap().len(), before);
    // A next link off Graph: refused, not followed.
    let (r, w) = sync(
        &g,
        &book("elsewhere"),
        &BookState::default(),
        &HashMap::new(),
    )
    .await;
    assert!(matches!(r, Err(CardDavError::Untrusted(u)) if u.contains("evil.example")));
    assert!(w.done.is_none());
    // A redirect, even back to Graph: never followed.
    let (r, _) = sync(&g, &book("moved"), &BookState::default(), &HashMap::new()).await;
    assert!(matches!(r, Err(CardDavError::Untrusted(_))));
    assert!(!s
        .seen
        .lock()
        .unwrap()
        .iter()
        .any(|r| r.starts_with("/stolen")));
}

#[tokio::test]
async fn an_answer_too_large_is_refused() {
    let g = Graph::new("good").unwrap();
    let (r, w) = sync(&g, &book("big"), &BookState::default(), &HashMap::new()).await;
    assert!(matches!(r, Err(CardDavError::Protocol(m)) if m.contains("larger than")));
    assert!(w.done.is_none());
}
