//! Devices sharing one sync space in memory, for the tests of
//! `space_devices.rs` and `space_random.rs`.
#![allow(dead_code)] // Each test file uses some of it.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use piuma_core::outbox::Outgoing;
use piuma_core::smtp::{ready, Draft};
use piuma_core::space::{self, Device, Key, Note, Space};
use piuma_core::space_sync::{self, Me, Memory, Report, Round, SyncError, Transport};
use piuma_core::store::{MessageTemplate, SecretIn};
use piuma_core::{Account, AccountId, AccountKind, Security, Server, Store};

pub const HOME: &str = "matteo@posta.it";
pub const WORK: &str = "matteo@studio.it";

pub struct Dev {
    pub store: Mutex<Store>,
    pub me: Me,
    /// Per-device keychain: account email or `secret:contacts-<id>` -> password.
    pub keychain: Mutex<HashMap<String, String>>,
}

pub fn dev(name: &str) -> Dev {
    let secret = Key::generate();
    Dev {
        store: Mutex::new(Store::open_in_memory().unwrap()),
        me: Me {
            device: Device {
                id: space::new_device_id(),
                name: name.into(),
                kind: "laptop".into(),
                last_seen: 0,
                public: space::public_key(&secret),
                sign: space::sign_public(&secret),
            },
            secret,
        },
        keychain: Mutex::new(HashMap::new()),
    }
}

pub fn account(email: &str) -> Account {
    let server = |host: &str, port| Server {
        host: host.into(),
        port,
        security: Security::Tls,
    };
    Account {
        id: AccountId(0),
        name: email.split('@').next().unwrap().into(),
        email: email.into(),
        sender_name: "Matteo".into(),
        color: "#E0782F".into(),
        kind: AccountKind::Imap {
            imap: server("imap.posta.it", 993),
            smtp: server("smtp.posta.it", 465),
            username: email.into(),
        },
    }
}

impl Dev {
    pub fn add(&self, email: &str) -> AccountId {
        let id = self
            .store
            .lock()
            .unwrap()
            .add_account(&account(email))
            .unwrap();
        self.keychain
            .lock()
            .unwrap()
            .entry(email.to_owned())
            .or_insert_with(|| format!("pw-{email}"));
        id
    }

    pub fn set_password(&self, email: &str, pw: &str) {
        self.keychain
            .lock()
            .unwrap()
            .insert(email.to_owned(), pw.to_owned());
    }

    pub fn password(&self, email: &str) -> Option<String> {
        self.keychain.lock().unwrap().get(email).cloned()
    }

    pub fn set_contacts_password(&self, account: AccountId, pw: &str) {
        self.keychain
            .lock()
            .unwrap()
            .insert(format!("secret:contacts-{}", account.0), pw.to_owned());
    }

    pub fn contacts_password(&self, account: AccountId) -> Option<String> {
        self.keychain
            .lock()
            .unwrap()
            .get(&format!("secret:contacts-{}", account.0))
            .cloned()
    }

    pub fn id(&self, email: &str) -> Option<AccountId> {
        self.store
            .lock()
            .unwrap()
            .accounts()
            .unwrap()
            .into_iter()
            .find(|a| a.email == email)
            .map(|a| a.id)
    }

    pub fn set(&self, key: &str, value: &str) {
        self.store.lock().unwrap().set_setting(key, value).unwrap();
    }

    pub fn get(&self, key: &str) -> Option<String> {
        self.store.lock().unwrap().setting(key).unwrap()
    }

    /// The passwords this device has, from its per-device keychain.
    pub fn secrets(&self) -> Vec<(String, String)> {
        let kc = self.keychain.lock().unwrap();
        let accounts = self.store.lock().unwrap().accounts().unwrap();
        let mut out = Vec::new();
        for a in &accounts {
            if let Some(pw) = kc.get(&a.email) {
                out.push((a.email.clone(), pw.clone()));
            }
            let ckey = format!("secret:contacts-{}", a.id.0);
            if let Some(pw) = kc.get(&ckey) {
                out.push((ckey, pw.clone()));
            }
        }
        out
    }

    /// Writes applied secrets to this device's keychain and confirms them.
    pub fn apply_secrets(&self, secrets: &[SecretIn]) {
        let accounts = self.store.lock().unwrap().accounts().unwrap();
        let mut confirmed = Vec::new();
        let mut kc = self.keychain.lock().unwrap();
        for s in secrets {
            match s {
                SecretIn::Account {
                    gid,
                    digest,
                    account,
                    value,
                } => {
                    if let Some(a) = accounts.iter().find(|a| a.id == *account) {
                        kc.insert(a.email.clone(), value.clone());
                        confirmed.push((gid.clone(), digest.clone()));
                    }
                }
                SecretIn::Contacts {
                    gid,
                    digest,
                    account,
                    value,
                } => {
                    kc.insert(format!("secret:contacts-{}", account.0), value.clone());
                    confirmed.push((gid.clone(), digest.clone()));
                }
                SecretIn::Calendar { gid, digest, .. } => {
                    confirmed.push((gid.clone(), digest.clone()));
                }
            }
        }
        drop(kc);
        space_sync::confirm_secrets(&self.store, &confirmed).unwrap();
    }

    /// Removes an account as the app does: the calendars that share its
    /// sign-in go with it.
    pub fn remove(&self, account: AccountId) {
        let s = self.store.lock().unwrap();
        for c in s.calendar_sources().unwrap() {
            if c.account == Some(account) {
                s.delete_calendar_source(c.id).unwrap();
            }
        }
        s.remove_account(account).unwrap();
    }

    /// Stamps what changed here, as the app does a moment after a change.
    pub fn note(&self) {
        space_sync::dirty(&self.store, &self.secrets(), &self.me).unwrap();
    }

    pub async fn round(&self, t: &mut Memory) -> Report {
        match space_sync::round(t, &self.store, self.secrets(), &self.me, Some(HOME))
            .await
            .unwrap()
        {
            Round::Done(r) => {
                self.apply_secrets(&r.applied.secrets);
                // Removals the merged state confirmed, as the app does.
                for id in &r.applied.remove {
                    self.remove(*id);
                }
                *r
            }
            other => panic!("expected a round, got {other:?}"),
        }
    }
}

/// A space made by `a`, joined by the others with the recovery phrase.
pub async fn space(devices: &[&Dev]) -> (Memory, Key) {
    let mut t = Memory::new();
    let a = devices[0];
    let (recovery, _) = space_sync::create(&mut t, &a.store, a.secrets(), &a.me, false)
        .await
        .unwrap();
    for d in &devices[1..] {
        let report = space_sync::recover(
            &mut t,
            &recovery.phrase(),
            &d.store,
            d.secrets(),
            &d.me,
            Some(HOME),
        )
        .await
        .unwrap();
        d.apply_secrets(&report.applied.secrets);
    }
    for d in devices {
        d.round(&mut t).await;
    }
    (t, recovery)
}

pub fn spaces(t: &Memory) -> Vec<(String, Note)> {
    t.snapshot()
        .into_iter()
        .filter(|(_, n)| matches!(n, Note::Space(_)))
        .collect()
}

pub async fn tick() {
    // Stamps are milliseconds: two writes in a row get different ones.
    tokio::time::sleep(Duration::from_millis(3)).await;
}

/// A copy of what the folder holds, as another view of it.
pub async fn fork(t: &Memory) -> Memory {
    let mut m = Memory::new();
    for (_, n) in t.snapshot() {
        m.put(&n).await.unwrap();
    }
    m
}

/// A folder that takes nothing new: the device stops between putting
/// rows in and writing.
pub struct Broken(pub Memory);

impl Transport for Broken {
    async fn notes(&mut self) -> space_sync::Result<Vec<(String, Note)>> {
        self.0.notes().await
    }

    async fn put(&mut self, _: &Note) -> space_sync::Result<()> {
        Err(SyncError::NoSpace)
    }

    async fn remove(&mut self, ids: &[String]) -> space_sync::Result<()> {
        self.0.remove(ids).await
    }
}

pub fn template(d: &Dev, name: &str) {
    d.store
        .lock()
        .unwrap()
        .save_message_template(&MessageTemplate {
            id: 0,
            name: name.into(),
            subject: String::new(),
            body: format!("{name} body"),
        })
        .unwrap();
}

pub fn templates(d: &Dev) -> Vec<String> {
    let mut out: Vec<String> = d
        .store
        .lock()
        .unwrap()
        .message_templates()
        .unwrap()
        .into_iter()
        .map(|t| t.name)
        .collect();
    out.sort();
    out
}

/// An email waiting in the outbox of `email`.
pub fn queue(d: &Dev, email: &str) -> i64 {
    let draft = Draft {
        from_email: email.into(),
        to: vec!["luca@example.org".into()],
        subject: "Offer".into(),
        body: "Here it is.".into(),
        ..Draft::default()
    };
    let account = d.id(email).unwrap();
    d.store
        .lock()
        .unwrap()
        .queue_outgoing(
            &Outgoing {
                account,
                ready: ready(&draft).unwrap(),
                draft,
                saved: None,
                send_at: None,
                undo: false,
                redirect: false,
            },
            1_000,
        )
        .unwrap()
}

/// Replaces the stored copies with `space`, signed by `d`.
pub async fn replace(t: &mut Memory, space: &Space, d: &Dev) {
    let ids: Vec<String> = spaces(t).into_iter().map(|(id, _)| id).collect();
    t.put(&Note::Space(space.seal(&d.me.device.id, &d.me.secret)))
        .await
        .unwrap();
    t.remove(&ids).await.unwrap();
}

/// A folder that takes new notes and deletes none.
pub struct KeepsAll(pub Memory);

impl Transport for KeepsAll {
    async fn notes(&mut self) -> space_sync::Result<Vec<(String, Note)>> {
        self.0.notes().await
    }

    async fn put(&mut self, n: &Note) -> space_sync::Result<()> {
        self.0.put(n).await
    }

    async fn remove(&mut self, _: &[String]) -> space_sync::Result<()> {
        Err(SyncError::NoSpace)
    }
}

/// A folder that takes a note, whose answer never comes back.
pub struct LosesAnswer(pub Memory);

impl Transport for LosesAnswer {
    async fn notes(&mut self) -> space_sync::Result<Vec<(String, Note)>> {
        self.0.notes().await
    }

    async fn put(&mut self, n: &Note) -> space_sync::Result<()> {
        self.0.put(n).await?;
        Err(SyncError::NoSpace)
    }

    async fn remove(&mut self, ids: &[String]) -> space_sync::Result<()> {
        self.0.remove(ids).await
    }
}

/// How far the fast clock runs ahead, in milliseconds.
pub const AHEAD: i64 = 20 * 86_400 * 1000;

/// A folder whose server agrees with a clock that far ahead, in seconds:
/// what a device with such a clock goes by.
pub struct Ahead(pub Memory, pub i64);

impl Transport for Ahead {
    async fn notes(&mut self) -> space_sync::Result<Vec<(String, Note)>> {
        self.0.notes().await
    }

    fn server_now(&self) -> Option<i64> {
        Some(space::now() + self.1)
    }

    async fn put(&mut self, n: &Note) -> space_sync::Result<()> {
        self.0.put(n).await
    }

    async fn remove(&mut self, ids: &[String]) -> space_sync::Result<()> {
        self.0.remove(ids).await
    }
}
