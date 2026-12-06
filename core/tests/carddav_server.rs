//! CardDAV against a real server: Radicale, started by
//! `tools/test-carddav-server.sh`. Skipped unless it runs:
//!
//!     PIUMA_TEST_CARDDAV=127.0.0.1:35232 cargo test -p piuma-core --test carddav_server
//!
//! Each test makes its own address books (named after the test and the
//! time), so the tests can run together and again on the same server.

use std::time::{SystemTime, UNIX_EPOCH};

use piuma_core::carddav::{Auth, CardDav, CardDavError};
use piuma_core::contacts::BookState;
use piuma_core::Store;

const PASSWORD: &str = "test";

fn server() -> Option<String> {
    let addr = std::env::var("PIUMA_TEST_CARDDAV").ok()?;
    piuma_core::jmap::allow_loopback_http_for_tests();
    Some(format!("http://{addr}"))
}

fn auth(user: &str) -> Auth {
    Auth::Basic {
        username: user.into(),
        password: PASSWORD.into(),
    }
}

fn unique(name: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("{name}-{nanos}")
}

/// Plain WebDAV calls to set the server up, as another client would.
struct Admin {
    http: reqwest::Client,
    base: String,
    user: String,
}

impl Admin {
    fn new(base: &str, user: &str) -> Self {
        Self {
            http: reqwest::Client::new(),
            base: base.into(),
            user: user.into(),
        }
    }

    async fn call(&self, method: &str, path: &str, content_type: &str, body: String) -> u16 {
        let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        self.http
            .request(method, format!("{}{path}", self.base))
            .basic_auth(&self.user, Some(PASSWORD))
            .header(reqwest::header::CONTENT_TYPE, content_type)
            .body(body)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
    }

    /// Makes an address book; gives its path.
    async fn book(&self, name: &str, display: &str) -> String {
        let path = format!("/{}/{name}/", self.user);
        let body = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><mkcol xmlns="DAV:" xmlns:C="urn:ietf:params:xml:ns:carddav"><set><prop><resourcetype><collection/><C:addressbook/></resourcetype><displayname>{display}</displayname></prop></set></mkcol>"#
        );
        let status = self
            .call("MKCOL", &path, "application/xml; charset=utf-8", body)
            .await;
        assert_eq!(status, 201, "MKCOL {path}");
        path
    }

    async fn put(&self, book: &str, uid: &str, name: &str, emails: &[&str]) {
        let emails: String = emails
            .iter()
            .map(|e| format!("EMAIL;TYPE=work:{e}\r\n"))
            .collect();
        let card = format!(
            "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:{uid}\r\nFN:{name}\r\nN:;{name};;;\r\n{emails}END:VCARD\r\n"
        );
        let status = self
            .call(
                "PUT",
                &format!("{book}{uid}.vcf"),
                "text/vcard; charset=utf-8",
                card,
            )
            .await;
        assert!(status == 201 || status == 204, "PUT {uid}: {status}");
    }

    async fn delete(&self, book: &str, uid: &str) {
        let status = self
            .call(
                "DELETE",
                &format!("{book}{uid}.vcf"),
                "text/plain",
                String::new(),
            )
            .await;
        assert!(status == 200 || status == 204, "DELETE {uid}: {status}");
    }
}

/// Syncs one address book into the store, as the app will.
async fn sync(dav: &CardDav, store: &Store, id: i64) -> piuma_core::carddav::Synced {
    let book = store
        .address_books(None)
        .unwrap()
        .into_iter()
        .find(|b| b.id == id)
        .unwrap();
    let known = store.contact_etags(id).unwrap();
    dav.sync(&book.url, &book.state, &known, |w| {
        store.write_contacts(id, &w, 1).map_err(|e| e.to_string())
    })
    .await
    .unwrap()
}

fn suggested(store: &Store, typed: &str) -> Vec<(String, String)> {
    store
        .suggest_recipients(typed, 10)
        .unwrap()
        .into_iter()
        .map(|s| (s.email, s.name))
        .collect()
}

#[tokio::test]
async fn finds_syncs_and_follows_changes_on_radicale() {
    let Some(base) = server() else {
        eprintln!("PIUMA_TEST_CARDDAV not set: skipped");
        return;
    };
    let admin = Admin::new(&base, "alice");
    let name = unique("people");
    let path = admin.book(&name, "People").await;
    admin
        .put(
            &path,
            "giulia",
            "Giulia Romano",
            &["giulia.romano@example.org"],
        )
        .await;
    admin
        .put(
            &path,
            "gianni",
            "Gianni Ferraro",
            &["gianni@example.net", "gf@example.com"],
        )
        .await;
    admin
        .put(&path, "ada", "Ada Rossi", &["ada@example.com"])
        .await;

    let dav = CardDav::new(&auth("alice"), &[]).unwrap();
    let found = dav.discover(&format!("{base}/"), None).await.unwrap();
    assert_eq!(found.home, format!("{base}/alice/"));
    let book = found
        .books
        .iter()
        .find(|b| b.url.ends_with(&format!("/{name}/")))
        .expect("the new address book is found");
    assert_eq!(book.name, "People");
    // The well-known address leads to the same place.
    let again = dav
        .discover(&format!("{base}/.well-known/carddav"), None)
        .await
        .unwrap();
    assert_eq!(again.home, found.home);

    let store = Store::open_in_memory().unwrap();
    let id = store
        .add_address_book(None, "carddav", &found.home, &book.url, &book.name, "")
        .unwrap();
    let synced = sync(&dav, &store, id).await;
    assert_eq!((synced.fetched, synced.removed), (3, 0));
    let state = store.address_books(None).unwrap()[0].state.clone();
    assert!(state.sync_token.is_some(), "Radicale offers WebDAV sync");
    assert_eq!(
        suggested(&store, "gi"),
        [
            ("gf@example.com".into(), "Gianni Ferraro".into()),
            ("gianni@example.net".into(), "Gianni Ferraro".into()),
            ("giulia.romano@example.org".into(), "Giulia Romano".into()),
        ]
    );

    // Nothing changed: nothing is read again.
    assert_eq!(sync(&dav, &store, id).await, Default::default());

    // A card changed, one removed, one added.
    admin
        .put(
            &path,
            "giulia",
            "Giulia Bianchi",
            &["giulia.romano@example.org"],
        )
        .await;
    admin.delete(&path, "ada").await;
    admin
        .put(&path, "luca", "Luca Neri", &["luca@example.com"])
        .await;
    let synced = sync(&dav, &store, id).await;
    assert_eq!((synced.fetched, synced.removed), (2, 1));
    assert_eq!(
        suggested(&store, "giulia"),
        [("giulia.romano@example.org".into(), "Giulia Bianchi".into())]
    );
    assert!(suggested(&store, "ada").is_empty());
    assert_eq!(suggested(&store, "luca").len(), 1);
    let b = &store.address_books(None).unwrap()[0];
    assert_eq!(b.cards, 3);
    assert_ne!(b.state, state);

    // A token the server never gave: everything is listed again, and
    // what is here already is not read again.
    let bogus = BookState {
        sync_token: Some(format!("{base}/sync/0123456789abcdef")),
        ctag: None,
    };
    store
        .write_contacts(id, &piuma_core::contacts::ContactWrite::Done(&bogus), 2)
        .unwrap();
    let synced = sync(&dav, &store, id).await;
    assert_eq!((synced.fetched, synced.removed), (0, 0));
    assert_eq!(store.address_books(None).unwrap()[0].cards, 3);
}

#[tokio::test]
async fn reads_many_cards_in_batches() {
    let Some(base) = server() else {
        return;
    };
    let admin = Admin::new(&base, "bob");
    let path = admin.book(&unique("many"), "Many").await;
    for i in 0..230 {
        admin
            .put(
                &path,
                &format!("p{i:03}"),
                &format!("Person {i:03}"),
                &[&format!("person{i:03}@example.com")],
            )
            .await;
    }
    let dav = CardDav::new(&auth("bob"), &[]).unwrap();
    let store = Store::open_in_memory().unwrap();
    let url = format!("{base}{path}");
    let id = store
        .add_address_book(None, "carddav", "", &url, "Many", "")
        .unwrap();
    let synced = sync(&dav, &store, id).await;
    assert_eq!(synced.fetched, 230);
    assert_eq!(store.address_books(None).unwrap()[0].cards, 230);
    assert_eq!(suggested(&store, "person12").len(), 10);
}

#[tokio::test]
async fn a_wrong_password_is_said_so() {
    let Some(base) = server() else {
        return;
    };
    let dav = CardDav::new(
        &Auth::Basic {
            username: "carol".into(),
            password: "wrong".into(),
        },
        &[],
    )
    .unwrap();
    let err = dav.discover(&format!("{base}/"), None).await.unwrap_err();
    assert!(matches!(err, CardDavError::WrongPassword), "{err:?}");
}
