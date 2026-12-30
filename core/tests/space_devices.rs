//! Two and three devices sharing one sync space, in memory: no network.
//! Each device has its own store; the space's notes live in a shared
//! [Memory] transport, as they would in the mailbox's hidden folder.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use piuma_core::groups::AddressGroup;
use piuma_core::outbox::Outgoing;
use piuma_core::signature::Signature;
use piuma_core::smtp::{ready, Draft};
use piuma_core::space::{self, Device, Key, Note, Space};
use piuma_core::space_merge::{self, SCHEMA};
use piuma_core::space_sync::{self, Me, Memory, Report, Round, SyncError, Transport};
use piuma_core::store::SecretIn;
use piuma_core::{Account, AccountId, AccountKind, Security, Server, Store};

const HOME: &str = "matteo@posta.it";
const WORK: &str = "matteo@studio.it";

struct Dev {
    store: Mutex<Store>,
    me: Me,
    /// Per-device keychain: account email or `secret:contacts-<id>` -> password.
    keychain: Mutex<HashMap<String, String>>,
}

fn dev(name: &str) -> Dev {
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

fn account(email: &str) -> Account {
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
    fn add(&self, email: &str) -> AccountId {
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

    fn set_password(&self, email: &str, pw: &str) {
        self.keychain
            .lock()
            .unwrap()
            .insert(email.to_owned(), pw.to_owned());
    }

    fn password(&self, email: &str) -> Option<String> {
        self.keychain.lock().unwrap().get(email).cloned()
    }

    fn set_contacts_password(&self, account: AccountId, pw: &str) {
        self.keychain
            .lock()
            .unwrap()
            .insert(format!("secret:contacts-{}", account.0), pw.to_owned());
    }

    fn contacts_password(&self, account: AccountId) -> Option<String> {
        self.keychain
            .lock()
            .unwrap()
            .get(&format!("secret:contacts-{}", account.0))
            .cloned()
    }

    fn id(&self, email: &str) -> Option<AccountId> {
        self.store
            .lock()
            .unwrap()
            .accounts()
            .unwrap()
            .into_iter()
            .find(|a| a.email == email)
            .map(|a| a.id)
    }

    fn set(&self, key: &str, value: &str) {
        self.store.lock().unwrap().set_setting(key, value).unwrap();
    }

    fn get(&self, key: &str) -> Option<String> {
        self.store.lock().unwrap().setting(key).unwrap()
    }

    /// The passwords this device has, from its per-device keychain.
    fn secrets(&self) -> Vec<(String, String)> {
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
    fn apply_secrets(&self, secrets: &[SecretIn]) {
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

    /// Stamps what changed here, as the app does a moment after a change.
    fn note(&self) {
        space_sync::dirty(&self.store, &self.secrets(), &self.me).unwrap();
    }

    async fn round(&self, t: &mut Memory) -> Report {
        match space_sync::round(t, &self.store, self.secrets(), &self.me, Some(HOME))
            .await
            .unwrap()
        {
            Round::Done(r) => {
                self.apply_secrets(&r.applied.secrets);
                // Removals the merged state confirmed, as the app does.
                for id in &r.applied.remove {
                    self.store.lock().unwrap().remove_account(*id).unwrap();
                }
                *r
            }
            other => panic!("expected a round, got {other:?}"),
        }
    }
}

/// A space made by `a`, joined by the others with the recovery phrase.
async fn space(devices: &[&Dev]) -> (Memory, Key) {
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

fn spaces(t: &Memory) -> Vec<(String, Note)> {
    t.snapshot()
        .into_iter()
        .filter(|(_, n)| matches!(n, Note::Space(_)))
        .collect()
}

async fn tick() {
    // Stamps are milliseconds: two writes in a row get different ones.
    tokio::time::sleep(Duration::from_millis(3)).await;
}

#[tokio::test]
async fn changes_to_different_rows_on_two_devices_both_stay() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    a.add(HOME);
    b.add(HOME);
    let (mut t, _) = space(&[&a, &b]).await;
    a.set("appearance.theme", "dark");
    b.set("list.order", "oldest");
    a.note();
    b.note();
    a.round(&mut t).await;
    b.round(&mut t).await;
    a.round(&mut t).await;
    for d in [&a, &b] {
        assert_eq!(d.get("appearance.theme").as_deref(), Some("dark"));
        assert_eq!(d.get("list.order").as_deref(), Some("oldest"));
    }
    // Settled: a round that changes nothing writes nothing.
    assert!(!a.round(&mut t).await.pushed);
    assert_eq!(spaces(&t).len(), 1);
}

#[tokio::test]
async fn on_the_same_row_the_later_change_wins_everywhere() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    a.add(HOME);
    b.add(HOME);
    let (mut t, _) = space(&[&a, &b]).await;
    a.set("appearance.theme", "dark");
    a.note();
    tick().await;
    b.set("appearance.theme", "light");
    b.note();
    // The later change goes first; the earlier one, written after, loses.
    b.round(&mut t).await;
    a.round(&mut t).await;
    b.round(&mut t).await;
    for d in [&a, &b] {
        assert_eq!(d.get("appearance.theme").as_deref(), Some("light"));
    }
}

#[tokio::test]
async fn an_account_added_while_another_device_writes_survives() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    a.add(HOME);
    b.add(HOME);
    let (mut t, _) = space(&[&a, &b]).await;
    // What B saw, before A added an account.
    let before = t.snapshot();

    a.add(WORK);
    a.round(&mut t).await;
    // B, still on the older copy, saves a draft and writes the space: its
    // write takes the place of A's, as two writers racing in the folder.
    b.set("draft.signature.1.Drafts.7", "3");
    b.set("list.order", "oldest");
    let mut stale = Memory::new();
    for (_, n) in &before {
        stale.put(n).await.unwrap();
    }
    b.round(&mut stale).await;
    let old: Vec<String> = t.snapshot().into_iter().map(|(id, _)| id).collect();
    t.remove(&old).await.unwrap();
    for (_, n) in spaces(&stale) {
        t.put(&n).await.unwrap();
    }

    // A's next round: the account is still there, and goes out again.
    let r = a.round(&mut t).await;
    assert!(r.applied.remove.is_empty() && r.applied.held.is_empty());
    assert!(a.id(WORK).is_some());
    assert!(r.pushed);
    b.round(&mut t).await;
    assert!(b.id(WORK).is_some());
    assert_eq!(a.get("list.order").as_deref(), Some("oldest"));
    // A draft's state never travels.
    assert_eq!(a.get("draft.signature.1.Drafts.7"), None);
}

#[tokio::test]
async fn a_removal_on_one_device_reaches_the_others() {
    let (a, b, c) = (dev("Mac"), dev("Pixel"), dev("iPad"));
    for d in [&a, &b, &c] {
        d.add(HOME);
        d.add(WORK);
    }
    let (mut t, _) = space(&[&a, &b, &c]).await;
    let w = a.id(WORK).unwrap();
    a.store.lock().unwrap().remove_account(w).unwrap();
    a.round(&mut t).await;
    let r = b.round(&mut t).await;
    assert_eq!(r.applied.remove.len(), 1);
    assert!(b.id(WORK).is_none());
    c.round(&mut t).await;
    assert!(c.id(WORK).is_none());
    // Nothing comes back.
    for d in [&a, &b, &c] {
        d.round(&mut t).await;
    }
    for d in [&a, &b, &c] {
        assert!(d.id(WORK).is_none());
        assert!(d.id(HOME).is_some());
    }
}

#[tokio::test]
async fn an_account_with_mail_waiting_to_go_is_not_removed_without_asking() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
        d.add(WORK);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    let w_b = b.id(WORK).unwrap();
    let draft = Draft {
        from_email: WORK.into(),
        to: vec!["luca@example.org".into()],
        subject: "Offer".into(),
        body: "Here it is.".into(),
        ..Draft::default()
    };
    b.store
        .lock()
        .unwrap()
        .queue_outgoing(
            &Outgoing {
                account: w_b,
                ready: ready(&draft).unwrap(),
                draft,
                saved: None,
                send_at: None,
                undo: false,
                redirect: false,
            },
            1_000,
        )
        .unwrap();
    let w_a = a.id(WORK).unwrap();
    a.store.lock().unwrap().remove_account(w_a).unwrap();
    a.round(&mut t).await;

    let r = b.round(&mut t).await;
    assert!(r.applied.remove.is_empty());
    assert_eq!(r.applied.held.len(), 1);
    assert_eq!(r.applied.held[0].email, WORK);
    assert_eq!(r.applied.held[0].outbox, 1);
    assert!(b.id(WORK).is_some());
    // Rounds go on without removing it, bringing it back, or writing.
    assert!(!b.round(&mut t).await.pushed);
    assert!(!a.round(&mut t).await.pushed);
    assert!(b.id(WORK).is_some() && a.id(WORK).is_none());

    // The person keeps it: it comes back on the other device.
    space_sync::keep_account(&b.store, w_b).unwrap();
    b.round(&mut t).await;
    a.round(&mut t).await;
    assert!(a.id(WORK).is_some());

    // Removed again, the person confirms: it goes.
    let w_a = a.id(WORK).unwrap();
    a.store.lock().unwrap().remove_account(w_a).unwrap();
    a.round(&mut t).await;
    assert_eq!(b.round(&mut t).await.applied.held.len(), 1);
    space_sync::confirm_removal(&b.store, w_b).unwrap();
    let r = b.round(&mut t).await;
    assert_eq!(r.applied.remove, [w_b]);
    assert!(b.id(WORK).is_none());
}

#[tokio::test]
async fn the_mailbox_that_holds_the_space_is_never_removed_by_a_round() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    let h = a.id(HOME).unwrap();
    a.store.lock().unwrap().remove_account(h).unwrap();
    a.round(&mut t).await;
    let r = b.round(&mut t).await;
    assert!(r.applied.remove.is_empty());
    assert!(r.applied.held[0].home);
    assert!(b.id(HOME).is_some());
}

#[tokio::test]
async fn an_old_copy_put_back_after_an_unlink_is_refused() {
    let (a, b, c) = (dev("Mac"), dev("Pixel"), dev("Old phone"));
    for d in [&a, &b, &c] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b, &c]).await;
    a.set("appearance.theme", "dark");
    a.round(&mut t).await;
    b.round(&mut t).await;
    c.round(&mut t).await;
    // What the old phone keeps: a copy it can open, and its key.
    let (_, Note::Space(old)) = spaces(&t).pop().unwrap() else {
        unreachable!()
    };
    let mut forged = Space::open_as(&old, &c.me.device.id, &c.me.secret).unwrap();

    let gone = space_sync::unlink(&mut t, &a.store, &c.me.device.id, &a.me)
        .await
        .unwrap();
    assert_eq!(gone.exposed, [HOME]);
    a.set("appearance.theme", "light");
    a.round(&mut t).await;
    b.round(&mut t).await;
    assert_eq!(b.get("appearance.theme").as_deref(), Some("light"));
    // The old phone can't open what is there now.
    assert!(matches!(
        space_sync::round(&mut t, &c.store, c.secrets(), &c.me, Some(HOME)).await,
        Ok(Round::Unlinked(by)) if by == a.me.device.id
    ));

    // It puts its old copy back, and a forged one with the old key, a
    // higher generation and a later change, which still names every device.
    forged.content.generation = 1_000;
    let theme = forged
        .content
        .tables
        .get_mut("setting")
        .unwrap()
        .values_mut()
        .find(|r| r.v.get("key").and_then(|k| k.as_str()) == Some("appearance.theme"))
        .unwrap();
    theme.v.insert("value".into(), "forged".into());
    theme.s.t = i64::MAX / 2;
    // Signed by the old phone, which still knows its own key.
    let forged = forged.seal(&c.me.device.id, &c.me.secret);
    for d in [&a, &b] {
        t.put(&Note::Space(old.clone())).await.unwrap();
        t.put(&Note::Space(forged.clone())).await.unwrap();
        let r = d.round(&mut t).await;
        assert_eq!(r.refused, 2);
        assert_eq!(d.get("appearance.theme").as_deref(), Some("light"));
    }
    // Only old copies left: refused as a whole, nothing taken, and A
    // writes again from the newest copy it took, in their place.
    a.round(&mut t).await;
    let all: Vec<String> = spaces(&t).into_iter().map(|(id, _)| id).collect();
    t.remove(&all).await.unwrap();
    t.put(&Note::Space(old)).await.unwrap();
    t.put(&Note::Space(forged)).await.unwrap();
    let r = a.round(&mut t).await;
    assert_eq!(r.refused, 2);
    assert!(r.pushed);
    assert_eq!(a.get("appearance.theme").as_deref(), Some("light"));
    assert_eq!(spaces(&t).len(), 1);
    let r = b.round(&mut t).await;
    assert_eq!(r.refused, 0);
    assert_eq!(b.get("appearance.theme").as_deref(), Some("light"));
}

#[tokio::test]
async fn a_device_on_an_older_schema_drops_nothing_it_does_not_know() {
    let (a, b) = (dev("New"), dev("Old"));
    a.add(HOME);
    b.add(HOME);
    let (mut t, _) = space(&[&a, &b]).await;
    // A newer build wrote a column and a table this one doesn't know,
    // with the same schema (an addition both can carry).
    let mut s = space_sync::open(&mut t, &a.store, &a.me).await.unwrap();
    let gid = space_merge::account_id(HOME);
    let row = s
        .content
        .tables
        .get_mut("account")
        .unwrap()
        .get_mut(&gid)
        .unwrap();
    row.v.insert("future_column".into(), "kept".into());
    // Written by the newer build, so stamped by it.
    row.s.t = space_merge::now_ms();
    let mut row = s.content.tables["account"][&gid].clone();
    row.v.clear();
    row.v.insert("anything".into(), 1.into());
    s.content
        .tables
        .entry("future_table".into())
        .or_default()
        .insert("x".into(), row);
    s.content
        .extra
        .insert("future_field".into(), serde_json::json!({"a": 1}));
    s.content.generation += 1;
    let ids: Vec<String> = spaces(&t).into_iter().map(|(id, _)| id).collect();
    t.put(&Note::Space(s.seal(&a.me.device.id, &a.me.secret)))
        .await
        .unwrap();
    t.remove(&ids).await.unwrap();

    // The older device changes the same account and writes.
    tick().await;
    let h = b.id(HOME).unwrap();
    let mut acc = account(HOME);
    acc.id = h;
    acc.name = "Personal".into();
    b.store.lock().unwrap().update_account(&acc).unwrap();
    b.note();
    assert!(b.round(&mut t).await.pushed);
    let s = space_sync::open(&mut t, &a.store, &a.me).await.unwrap();
    let row = &s.content.tables["account"][&gid];
    assert_eq!(row.v["name"], "Personal");
    assert_eq!(row.v["future_column"], "kept");
    assert!(s.content.tables["future_table"].contains_key("x"));
    assert_eq!(s.content.extra["future_field"]["a"], 1);

    // A newer schema: the older device reads, and writes nothing.
    let mut s = s;
    s.content.schema = SCHEMA + 1;
    s.content.generation += 1;
    let ids: Vec<String> = spaces(&t).into_iter().map(|(id, _)| id).collect();
    t.put(&Note::Space(s.seal(&a.me.device.id, &a.me.secret)))
        .await
        .unwrap();
    t.remove(&ids).await.unwrap();
    b.set("list.order", "oldest");
    b.note();
    let before = t.snapshot().len();
    let r = b.round(&mut t).await;
    assert!(r.outdated && !r.pushed);
    assert_eq!(t.snapshot().len(), before);
    assert!(space_sync::state(&b.store).unwrap().unpushed);
}

#[tokio::test]
async fn settings_that_name_an_account_follow_it_across_devices() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    // Added in another order: the same account has another id on each.
    a.add(HOME);
    let w_a = a.add(WORK);
    let w_b = b.add(WORK);
    b.add(HOME);
    assert_ne!(w_a, w_b);
    a.set(&format!("account.{}.oauth", w_a.0), "google");
    a.set(&format!("account.{}.sign_in_alert", w_a.0), "off");
    // What only this device did stays here (including per-device notify & contacts).
    a.set(&format!("notify.loud.{}", w_a.0), "off");
    a.set(&format!("contacts.{}", w_a.0), "manual");
    a.set(&format!("account.{}.junk", w_a.0), "Spam");
    a.set(&format!("rules.sorted.{}", w_a.0), "0");
    let (mut t, _) = space(&[&a, &b]).await;
    b.round(&mut t).await;
    assert_eq!(
        b.get(&format!("account.{}.oauth", w_b.0)).as_deref(),
        Some("google")
    );
    assert_eq!(
        b.get(&format!("account.{}.sign_in_alert", w_b.0))
            .as_deref(),
        Some("off")
    );
    let h_b = b.id(HOME).unwrap();
    assert_eq!(b.get(&format!("account.{}.oauth", h_b.0)), None);
    assert_eq!(b.get(&format!("notify.loud.{}", w_b.0)), None);
    assert_eq!(b.get(&format!("contacts.{}", w_b.0)), None);
    assert_eq!(b.get(&format!("account.{}.junk", w_b.0)), None);
    assert_eq!(b.get(&format!("rules.sorted.{}", w_b.0)), None);
    // In the space, by global id only.
    let s = space_sync::open(&mut t, &b.store, &b.me).await.unwrap();
    let keys: Vec<String> = s.content.tables["setting"]
        .values()
        .filter(|r| !r.del)
        .map(|r| r.v["key"].as_str().unwrap().to_owned())
        .collect();
    assert!(keys.contains(&format!(
        "account.@{}.sign_in_alert",
        space_merge::account_id(WORK)
    )));
    assert!(!keys
        .iter()
        .any(|k| k.starts_with("notify.") || k.starts_with("contacts.")));
}

#[test]
fn a_removed_then_added_account_starts_clean() {
    let store = Store::open_in_memory().unwrap();
    let x = store.add_account(&account(WORK)).unwrap();
    for key in [
        format!("notify.loud.{}", x.0),
        format!("rules.sorted.{}", x.0),
        format!("account.{}.junk", x.0),
        format!("account.{}.sign_in_alert", x.0),
        format!("labels.local.{}", x.0),
        format!("sign_in.told.{}", x.0),
        format!("draft.signature.{}.Drafts.4", x.0),
    ] {
        store.set_setting(&key, "0").unwrap();
    }
    store.remove_account(x).unwrap();
    let y = store.add_account(&account("other@posta.it")).unwrap();
    assert_ne!(x, y);
    assert!(y.0 > x.0);
    for key in [
        format!("notify.loud.{}", x.0),
        format!("rules.sorted.{}", x.0),
        format!("account.{}.junk", x.0),
        format!("draft.signature.{}.Drafts.4", x.0),
    ] {
        assert_eq!(store.setting(&key).unwrap(), None, "{key}");
    }
    // Even the highest id is never given again.
    store.remove_account(y).unwrap();
    let z = store.add_account(&account(WORK)).unwrap();
    assert!(z.0 > y.0);
}

#[tokio::test]
async fn nothing_printed_shows_a_password() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    a.add(HOME);
    b.add(HOME);
    let (mut t, _) = space(&[&a, &b]).await;
    let r = b.round(&mut t).await;
    let s = space_sync::open(&mut t, &a.store, &a.me).await.unwrap();
    let printed = format!("{r:?} {s:?} {:?} {:?} {:?}", s.content, a.me, t.snapshot());
    assert!(!printed.contains(&format!("pw-{HOME}")), "{printed}");
    // What the device keeps in its database has no password either.
    let local = space_sync::state(&a.store).unwrap();
    let kept = serde_json::to_string(&local).unwrap();
    assert!(!kept.contains(&format!("pw-{HOME}")));
}

#[tokio::test]
async fn passwords_reach_a_new_device_and_follow_a_change() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    a.add(HOME);
    a.add(WORK);
    b.add(HOME);
    let mut t = Memory::new();
    let (recovery, _) = space_sync::create(&mut t, &a.store, a.secrets(), &a.me, false)
        .await
        .unwrap();
    let r = space_sync::recover(
        &mut t,
        &recovery.phrase(),
        &b.store,
        b.secrets(),
        &b.me,
        Some(HOME),
    )
    .await
    .unwrap();
    let w = b.id(WORK).unwrap();
    assert!(r.applied.secrets.iter().any(|s| matches!(
        s,
        SecretIn::Account { account, value, .. } if *account == w && *value == format!("pw-{WORK}")
    )));
    assert_eq!(r.applied.added, [w]);
}

/// The space's newest copy, opened by `d`.
async fn open(t: &mut Memory, d: &Dev) -> Space {
    space_sync::open(t, &d.store, &d.me).await.unwrap()
}

/// Replaces the stored copies with `space`, signed by `d`.
async fn replace(t: &mut Memory, space: &Space, d: &Dev) {
    let ids: Vec<String> = spaces(t).into_iter().map(|(id, _)| id).collect();
    t.put(&Note::Space(space.seal(&d.me.device.id, &d.me.secret)))
        .await
        .unwrap();
    t.remove(&ids).await.unwrap();
}

/// A copy of what the folder holds, as another view of it.
async fn fork(t: &Memory) -> Memory {
    let mut m = Memory::new();
    for (_, n) in t.snapshot() {
        m.put(&n).await.unwrap();
    }
    m
}

fn linked(t: &Memory, d: &Dev) -> Vec<String> {
    let Some((_, Note::Space(s))) = spaces(t).pop() else {
        return Vec::new();
    };
    match Space::open_as(&s, &d.me.device.id, &d.me.secret) {
        Ok(s) => s.content.devices.into_iter().map(|d| d.name).collect(),
        Err(_) => Vec::new(),
    }
}

#[tokio::test]
async fn two_devices_unlinking_at_once_lock_nobody_else_out() {
    let (a, b, e, f) = (
        dev("Mac"),
        dev("Pixel"),
        dev("Old phone"),
        dev("Old tablet"),
    );
    for d in [&a, &b, &e, &f] {
        d.add(HOME);
    }
    let (t, _) = space(&[&a, &b, &e, &f]).await;
    // A unlinks the old phone while B, from the same copy, unlinks the old
    // tablet: two copies of the same generation, with two new keys.
    let (mut ta, mut tb) = (fork(&t).await, fork(&t).await);
    space_sync::unlink(&mut ta, &a.store, &e.me.device.id, &a.me)
        .await
        .unwrap();
    space_sync::unlink(&mut tb, &b.store, &f.me.device.id, &b.me)
        .await
        .unwrap();
    let mut t = Memory::new();
    for m in [&ta, &tb] {
        for (_, n) in spaces(m) {
            t.put(&n).await.unwrap();
        }
    }
    a.set("appearance.theme", "dark");
    let r = a.round(&mut t).await;
    assert_eq!(r.refused, 0);
    assert!(r.recovery_changed);
    b.set("list.order", "oldest");
    b.round(&mut t).await;
    a.round(&mut t).await;
    for d in [&a, &b] {
        assert_eq!(d.get("appearance.theme").as_deref(), Some("dark"));
        assert_eq!(d.get("list.order").as_deref(), Some("oldest"));
    }
    let mut names = linked(&t, &a);
    names.sort();
    assert_eq!(names, ["Mac", "Pixel"]);
    // Neither unlinked device opens the space, though each knew one of
    // the two new keys.
    for d in [&e, &f] {
        assert!(matches!(
            space_sync::round(&mut t, &d.store, d.secrets(), &d.me, Some(HOME)).await,
            Ok(Round::Unlinked(_))
        ));
    }
}

#[tokio::test]
async fn a_device_that_missed_an_unlink_is_not_taken_over() {
    let (a, b, c) = (dev("Mac"), dev("Pixel"), dev("Old phone"));
    for d in [&a, &b, &c] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b, &c]).await;
    // What the old phone keeps from before.
    let mut forged = open(&mut t, &c).await;
    // B is away; A unlinks the old phone and changes something.
    space_sync::unlink(&mut t, &a.store, &c.me.device.id, &a.me)
        .await
        .unwrap();
    a.set("appearance.theme", "light");
    a.round(&mut t).await;
    // The old phone writes, with the old key, for every device it knew,
    // claiming a generation far ahead and the same setting.
    forged.content.generation += 50;
    let theme = space_merge::natural_id(
        space_merge::spec("setting").unwrap(),
        &serde_json::json!({"key": "appearance.theme"})
            .as_object()
            .unwrap()
            .clone(),
    )
    .unwrap();
    let mut v = serde_json::Map::new();
    v.insert("key".into(), "appearance.theme".into());
    v.insert("value".into(), "forged".into());
    forged
        .content
        .tables
        .entry("setting".into())
        .or_default()
        .insert(
            theme,
            space_merge::Row {
                s: space_merge::Stamp {
                    t: space_merge::now_ms() + 1_000,
                    c: 0,
                    d: c.me.device.id.clone(),
                },
                del: false,
                v,
            },
        );
    t.put(&Note::Space(forged.seal(&c.me.device.id, &c.me.secret)))
        .await
        .unwrap();
    // B comes back: A's signed unlink keeps the old phone out, whatever its
    // copy claims.
    let r = b.round(&mut t).await;
    assert_eq!(r.refused, 1);
    assert_eq!(b.get("appearance.theme").as_deref(), Some("light"));
    // And from then on, at any generation.
    forged.content.generation += 1_000;
    t.put(&Note::Space(forged.seal(&c.me.device.id, &c.me.secret)))
        .await
        .unwrap();
    assert_eq!(b.round(&mut t).await.refused, 1);
    assert_eq!(b.get("appearance.theme").as_deref(), Some("light"));
}

#[tokio::test]
async fn a_copy_claiming_a_far_generation_is_refused_and_the_folder_heals() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    a.set("appearance.theme", "dark");
    a.round(&mut t).await;
    b.round(&mut t).await;
    // Even signed by a linked device, a jump past the bound is refused.
    let mut far = open(&mut t, &a).await;
    far.content.generation += space_piuma_jump();
    replace(&mut t, &far, &a).await;
    let r = b.round(&mut t).await;
    assert_eq!(r.refused, 1);
    assert!(r.pushed);
    assert_eq!(spaces(&t).len(), 1);
    // B wrote again from the newest copy it took: A reads it.
    assert!(a.round(&mut t).await.refused == 0);
}

fn space_piuma_jump() -> u64 {
    piuma_core::space_trust::MAX_JUMP + 10
}

#[tokio::test]
async fn a_folder_left_with_an_older_copy_heals() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    let before = spaces(&t);
    a.set("appearance.theme", "dark");
    a.round(&mut t).await;
    // The provider serves the older copy only.
    let all: Vec<String> = spaces(&t).into_iter().map(|(id, _)| id).collect();
    t.remove(&all).await.unwrap();
    for (_, n) in before {
        t.put(&n).await.unwrap();
    }
    assert_eq!(a.round(&mut t).await.refused, 1);
    // A wrote again from its newest copy: B takes the change.
    b.round(&mut t).await;
    assert_eq!(b.get("appearance.theme").as_deref(), Some("dark"));
}

#[tokio::test]
async fn a_clock_far_ahead_does_not_win_every_write() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    a.set("appearance.theme", "dark");
    a.round(&mut t).await;
    // A's clock is a year ahead: its row says so.
    let mut s = open(&mut t, &a).await;
    for r in s.content.tables.get_mut("setting").unwrap().values_mut() {
        r.s.t += 365 * 86_400 * 1000;
    }
    s.content.generation += 1;
    replace(&mut t, &s, &a).await;
    // B changes the same setting afterwards: its change wins.
    tick().await;
    b.set("appearance.theme", "light");
    b.round(&mut t).await;
    a.round(&mut t).await;
    for d in [&a, &b] {
        assert_eq!(d.get("appearance.theme").as_deref(), Some("light"));
    }
    // No stamp in the space is far ahead any more.
    let limit = space_merge::now_ms() + space_merge::MAX_SKEW;
    let s = open(&mut t, &a).await;
    assert!(s
        .content
        .tables
        .values()
        .flat_map(|t| t.values())
        .all(|r| r.s.t <= limit));
}

#[tokio::test]
async fn a_device_away_past_the_horizon_brings_no_removed_row_back() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
    }
    b.set("appearance.theme", "dark");
    let (mut t, _) = space(&[&b, &a]).await;
    assert_eq!(a.get("appearance.theme").as_deref(), Some("dark"));
    // B goes away. A removes the setting; long after, the tombstone is
    // dropped and the space records the horizon.
    a.store
        .lock()
        .unwrap()
        .remove_setting("appearance.theme")
        .unwrap();
    a.round(&mut t).await;
    let mut s = open(&mut t, &a).await;
    for table in s.content.tables.values_mut() {
        table.retain(|_, r| !r.del);
    }
    s.content.horizon = space_merge::now_ms();
    s.content.generation += 1;
    replace(&mut t, &s, &a).await;
    // B comes back: it removes the setting instead of writing it back.
    tick().await;
    b.round(&mut t).await;
    a.round(&mut t).await;
    assert_eq!(b.get("appearance.theme"), None);
    assert_eq!(a.get("appearance.theme"), None);
}

/// A folder that takes nothing new: the device stops between putting
/// rows in and writing.
struct Broken(Memory);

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

#[tokio::test]
async fn stopping_between_taking_rows_in_and_writing_loses_nothing() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    a.set("appearance.theme", "dark");
    a.round(&mut t).await;
    // B takes A's change in, then can't write (killed, offline).
    b.set("list.order", "oldest");
    let mut broken = Broken(t.clone());
    assert!(
        space_sync::round(&mut broken, &b.store, b.secrets(), &b.me, Some(HOME))
            .await
            .is_err()
    );
    assert_eq!(b.get("appearance.theme").as_deref(), Some("dark"));
    // Next time, what came from A is not taken for B's own change.
    b.round(&mut t).await;
    let s = open(&mut t, &a).await;
    let theme = s.content.tables["setting"]
        .values()
        .find(|r| r.v.get("key").and_then(|k| k.as_str()) == Some("appearance.theme"))
        .unwrap();
    assert_eq!(theme.s.d, a.me.device.id);
    a.round(&mut t).await;
    assert_eq!(a.get("list.order").as_deref(), Some("oldest"));
}

#[tokio::test]
async fn a_device_away_through_many_unlinks_still_follows() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
    }
    let (mut t, mut phrase) = space(&[&a, &b]).await;
    // B is away while twenty devices come and are unlinked, each changing
    // the key.
    for i in 0..20 {
        let x = dev(&format!("Phone {i}"));
        x.add(HOME);
        space_sync::recover(
            &mut t,
            &phrase.phrase(),
            &x.store,
            x.secrets(),
            &x.me,
            Some(HOME),
        )
        .await
        .unwrap();
        phrase = space_sync::unlink(&mut t, &a.store, &x.me.device.id, &a.me)
            .await
            .unwrap()
            .recovery;
    }
    a.set("appearance.theme", "dark");
    a.round(&mut t).await;
    let r = b.round(&mut t).await;
    assert_eq!(r.refused, 0);
    assert_eq!(b.get("appearance.theme").as_deref(), Some("dark"));
}

#[tokio::test]
async fn a_link_to_a_row_removed_elsewhere_is_left_empty() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    let h = a.add(HOME);
    b.add(HOME);
    let sig = a
        .store
        .lock()
        .unwrap()
        .save_signature(&Signature {
            account: h,
            label: "Work".into(),
            name: "Matteo".into(),
            ..Signature::default()
        })
        .unwrap();
    let (mut t, _) = space(&[&a, &b]).await;
    // A removes the signature; B, not knowing yet, makes a group with it.
    a.store.lock().unwrap().delete_signature(sig).unwrap();
    a.round(&mut t).await;
    let on_b = b.store.lock().unwrap().signatures().unwrap()[0].id;
    b.store
        .lock()
        .unwrap()
        .save_address_group(&AddressGroup {
            name: "Clients".into(),
            color: "#2F8F83".into(),
            signature: Some(on_b),
            notify: true,
            ..AddressGroup::default()
        })
        .unwrap();
    b.note();
    b.round(&mut t).await;
    a.round(&mut t).await;
    let groups = a.store.lock().unwrap().address_groups().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].signature, None);
}

#[tokio::test]
async fn a_device_nobody_vouched_for_is_not_heard() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    a.round(&mut t).await;
    // Someone with the content key (not a linked device) adds itself and
    // writes: no linked device vouched for it.
    let x = dev("Stranger");
    let mut s = open(&mut t, &a).await;
    s.link(&x.me.device);
    s.content.generation += 1;
    s.content
        .extra
        .insert("note".into(), "from a stranger".into());
    t.put(&Note::Space(s.seal(&x.me.device.id, &x.me.secret)))
        .await
        .unwrap();
    let r = b.round(&mut t).await;
    assert_eq!(r.refused, 1);
    assert!(!r.space.content.extra.contains_key("note"));
}

/// Devices on older versions keep rules in the space. This one has none:
/// it opens, merges and writes the space, and leaves their rules as they
/// are, neither taken nor removed.
#[tokio::test]
async fn rules_of_older_versions_stay_in_the_space() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    a.add(HOME);
    b.add(WORK);
    let (mut t, recovery) = space(&[&a, &b]).await;
    let home = space_merge::account_id(HOME);
    let rule = |t: i64, account: serde_json::Value, action: &str| space_merge::Row {
        s: space_merge::Stamp {
            t,
            c: 0,
            d: "older".into(),
        },
        del: false,
        v: serde_json::json!({
            "account": account, "field": "sender", "op": "contains",
            "value": "@acme.it", "action": action, "target": "Clients",
            "enabled": 1, "created_at": 1,
        })
        .as_object()
        .unwrap()
        .clone(),
    };
    // An older device writes its rules, and a change next to them.
    let now = space_merge::now_ms();
    let mut s = space_sync::open(&mut t, &a.store, &a.me).await.unwrap();
    let mut rules = space_merge::Table::new();
    rules.insert("r1".into(), rule(now, home.clone().into(), "move"));
    rules.insert("r2".into(), rule(now, serde_json::Value::Null, "label"));
    // One it can't have made, of an account nobody has.
    rules.insert("r3".into(), rule(now, "nobody".into(), "?"));
    let gone = space_merge::Row::tombstone(rules["r1"].s.clone());
    rules.insert("r4".into(), gone);
    s.content.tables.insert("rule".into(), rules.clone());
    s.content
        .tables
        .get_mut("account")
        .unwrap()
        .get_mut(&home)
        .map(|r| {
            r.v.insert("name".into(), "Renamed".into());
            r.s = rules["r1"].s.clone();
        })
        .unwrap();
    s.content.generation += 1;
    let ids: Vec<String> = spaces(&t).into_iter().map(|(id, _)| id).collect();
    t.put(&Note::Space(s.seal(&a.me.device.id, &a.me.secret)))
        .await
        .unwrap();
    t.remove(&ids).await.unwrap();

    // This device was updated from a version that kept rules: it knows the
    // space's rows as its own.
    {
        let store = b.store.lock().unwrap();
        let mut local = store.space_local().unwrap();
        local.doc.insert("rule".into(), rules.clone());
        for gid in ["r1", "r2"] {
            local.here.insert(space_merge::Local::key("rule", gid));
        }
        store.set_space_local(&local).unwrap();
    }
    b.note();
    let r = b.round(&mut t).await;
    assert_eq!((r.refused, r.outdated), (0, false));
    assert!(r.applied.took);

    // Both keep syncing through it, and the rules stay as they were.
    tick().await;
    b.set("appearance.theme", "dark");
    b.note();
    assert!(b.round(&mut t).await.pushed);
    a.round(&mut t).await;
    assert_eq!(a.get("appearance.theme").as_deref(), Some("dark"));
    tick().await;
    a.set("appearance.theme", "light");
    a.note();
    assert!(a.round(&mut t).await.pushed);
    b.round(&mut t).await;
    assert_eq!(b.get("appearance.theme").as_deref(), Some("light"));
    for d in [&a, &b] {
        let id = d.id(HOME).unwrap();
        let store = d.store.lock().unwrap();
        let account = store.accounts().unwrap().into_iter().find(|x| x.id == id);
        assert_eq!(account.unwrap().name, "Renamed");
        let local = store.space_local().unwrap();
        assert!(!local.here.iter().any(|k| k.starts_with("rule/")));
    }
    let s = space_sync::open(&mut t, &a.store, &a.me).await.unwrap();
    assert_eq!(s.content.tables["rule"], rules);

    // A device linked now takes the rest just the same.
    let c = dev("New");
    space_sync::recover(
        &mut t,
        &recovery.phrase(),
        &c.store,
        c.secrets(),
        &c.me,
        Some(HOME),
    )
    .await
    .unwrap();
    c.round(&mut t).await;
    assert!(c.id(HOME).is_some() && c.id(WORK).is_some());
    let s = space_sync::open(&mut t, &c.store, &c.me).await.unwrap();
    assert_eq!(s.content.tables["rule"], rules);
}

/// A rule an older device removed while this one was away, its tombstone
/// dropped since, isn't written back; one the space still has stays.
#[tokio::test]
async fn rules_removed_past_the_horizon_do_not_come_back() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    a.add(HOME);
    b.add(HOME);
    let (mut t, _) = space(&[&a, &b]).await;
    let rule = |value: &str| space_merge::Row {
        s: space_merge::Stamp {
            t: space_merge::now_ms(),
            c: 0,
            d: "older".into(),
        },
        del: false,
        v: serde_json::json!({"value": value})
            .as_object()
            .unwrap()
            .clone(),
    };
    let mut s = space_sync::open(&mut t, &a.store, &a.me).await.unwrap();
    s.content.tables.insert(
        "rule".into(),
        [("gone", rule("@acme.it")), ("kept", rule("@studio.it"))]
            .map(|(gid, r)| (gid.to_owned(), r))
            .into(),
    );
    s.content.generation += 1;
    replace(&mut t, &s, &a).await;
    b.round(&mut t).await;
    let known = b.store.lock().unwrap().space_local().unwrap().doc["rule"].clone();
    assert_eq!(known.keys().collect::<Vec<_>>(), ["gone", "kept"]);
    tick().await;

    // B is away. The rule is removed, its tombstone compacted.
    let mut s = space_sync::open(&mut t, &a.store, &a.me).await.unwrap();
    s.content.tables.get_mut("rule").unwrap().remove("gone");
    s.content.horizon = space_merge::now_ms();
    s.content.generation += 1;
    replace(&mut t, &s, &a).await;

    // Back, with a change of its own to write.
    tick().await;
    b.set("appearance.theme", "dark");
    b.note();
    assert!(b.round(&mut t).await.pushed);
    let s = space_sync::open(&mut t, &a.store, &a.me).await.unwrap();
    assert_eq!(
        s.content.tables["rule"].keys().collect::<Vec<_>>(),
        ["kept"]
    );
    let local = b.store.lock().unwrap().space_local().unwrap();
    assert_eq!(local.doc["rule"], s.content.tables["rule"]);
}

#[tokio::test]
async fn the_same_label_made_on_two_devices_is_one() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    a.store.lock().unwrap().add_label("Work", "coral").unwrap();
    b.store.lock().unwrap().add_label("work", "teal").unwrap();
    a.round(&mut t).await;
    b.round(&mut t).await;
    a.round(&mut t).await;
    for d in [&a, &b] {
        let labels = d.store.lock().unwrap().labels().unwrap();
        assert_eq!(labels.len(), 1);
    }
    let (la, lb) = (
        a.store.lock().unwrap().labels().unwrap()[0].clone(),
        b.store.lock().unwrap().labels().unwrap()[0].clone(),
    );
    assert_eq!((la.name, la.color), (lb.name, lb.color));
}

// The attacks of the second review, kept as tests: a removed device, or
// whoever holds the mailbox, must never get the space's key or rows.

use piuma_core::space_log::{self, Entry, Member, Members, Op};

/// An entry by `d` after the newest ones in `space`'s log, as a device
/// that kept that copy would make it.
fn signed(space: &Space, op: Op, d: &Dev) -> Entry {
    Entry::new(
        space_log::tips(&space.content.log),
        op,
        &d.me.device.id,
        &d.me.secret,
    )
}

fn add_op(d: &Dev) -> Op {
    Op::Add {
        device: Member::of(&d.me.device),
    }
}

/// Puts `space` in the folder signed by `by`, its key sealed for
/// `readers`, whatever its log says.
async fn forge(t: &mut Memory, space: &Space, by: &Dev, readers: &[&Dev]) {
    let members: Members = readers
        .iter()
        .map(|r| (r.me.device.id.clone(), Member::of(&r.me.device)))
        .collect();
    t.put(&Note::Space(space.seal_for(
        &by.me.device.id,
        &by.me.secret,
        &members,
    )))
    .await
    .unwrap();
}

/// Who the newest copy is sealed for, by device.
fn readers(t: &Memory) -> Vec<String> {
    let Some((_, Note::Space(s))) = spaces(t).pop() else {
        return Vec::new();
    };
    let mut r: Vec<String> = s.readers().map(str::to_owned).collect();
    r.sort();
    r
}

fn ids(devices: &[&Dev]) -> Vec<String> {
    let mut r: Vec<String> = devices.iter().map(|d| d.me.device.id.clone()).collect();
    r.sort();
    r
}

/// Whether `d` can open the newest copy with its own key.
fn opens(t: &Memory, d: &Dev) -> bool {
    let Some((_, Note::Space(s))) = spaces(t).pop() else {
        return false;
    };
    Space::open_as(&s, &d.me.device.id, &d.me.secret).is_ok()
}

#[tokio::test]
async fn a_removed_device_vouching_for_a_new_one_takes_nobody_over() {
    let (a, b, c, x) = (dev("Mac"), dev("Pixel"), dev("Old phone"), dev("Stranger"));
    for d in [&a, &b, &c] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b, &c]).await;
    let mut forged = open(&mut t, &c).await;
    // B is away; A unlinks the old phone.
    space_sync::unlink(&mut t, &a.store, &c.me.device.id, &a.me)
        .await
        .unwrap();
    // The old phone vouches for a stranger with its own key, from the log
    // it knew, and the stranger writes a copy for B and itself.
    let vouch = signed(&forged, add_op(&x), &c);
    forged.content.log.push(vouch);
    forged.link(&x.me.device);
    forged.content.generation += 5;
    forge(&mut t, &forged, &x, &[&a, &b, &x]).await;
    // B takes A's unlink, which wins over what the old phone did beside
    // it: the stranger is nobody.
    let r = b.round(&mut t).await;
    assert_eq!(r.refused, 1);
    assert_eq!(readers(&t), ids(&[&a, &b]));
    assert!(!linked(&t, &a).contains(&"Stranger".to_owned()));
    a.round(&mut t).await;
    assert_eq!(readers(&t), ids(&[&a, &b]));
    assert!(!opens(&t, &x) && !opens(&t, &c));
}

#[tokio::test]
async fn a_device_shown_only_the_removed_one_s_copy_drops_the_stranger_once_it_sees_the_unlink() {
    let (a, b, c, x) = (dev("Mac"), dev("Pixel"), dev("Old phone"), dev("Stranger"));
    for d in [&a, &b, &c] {
        d.add(HOME);
    }
    let (t, _) = space(&[&a, &b, &c]).await;
    // A unlinks the old phone, but B is shown a folder without A's copy:
    // only the old phone's, vouching for a stranger.
    let mut ta = fork(&t).await;
    let mut tb = fork(&t).await;
    let mut forged = open(&mut tb, &c).await;
    space_sync::unlink(&mut ta, &a.store, &c.me.device.id, &a.me)
        .await
        .unwrap();
    forged.content.log.push(signed(&forged, add_op(&x), &c));
    forged.link(&x.me.device);
    forged.content.generation += 1;
    forge(&mut tb, &forged, &c, &[&a, &b, &c, &x]).await;
    // B can't know better yet (the known limit of a hidden history).
    b.round(&mut tb).await;
    assert!(readers(&tb).contains(&x.me.device.id));
    // As soon as it sees A's unlink, the stranger goes, and the key it got
    // is replaced.
    let mut both = Memory::new();
    for m in [&ta, &tb] {
        for (_, n) in spaces(m) {
            both.put(&n).await.unwrap();
        }
    }
    let r = b.round(&mut both).await;
    assert!(r.recovery_changed);
    assert_eq!(readers(&both), ids(&[&a, &b]));
    a.round(&mut both).await;
    assert_eq!(readers(&both), ids(&[&a, &b]));
    assert!(!opens(&both, &x) && !opens(&both, &c));
}

#[tokio::test]
async fn the_recovery_phrase_an_unlink_replaced_adds_nobody() {
    let (a, b, c, x) = (dev("Mac"), dev("Pixel"), dev("Old phone"), dev("Stranger"));
    for d in [&a, &b, &c] {
        d.add(HOME);
    }
    let (mut t, old_phrase) = space(&[&a, &b, &c]).await;
    let mut forged = open(&mut t, &c).await;
    space_sync::unlink(&mut t, &a.store, &c.me.device.id, &a.me)
        .await
        .unwrap();
    // The old phone adds a stranger with the phrase it knew, before the
    // unlink and after.
    let by_phrase = |space: &Space| {
        Entry::new(
            space_log::tips(&space.content.log),
            add_op(&x),
            space::RECOVERY,
            &space::recovery_signer(&old_phrase),
        )
    };
    let before = by_phrase(&forged);
    forged.content.log.push(before);
    forged.link(&x.me.device);
    forged.content.generation += 3;
    forge(&mut t, &forged, &x, &[&b, &x]).await;
    let r = b.round(&mut t).await;
    assert_eq!(r.refused, 1);
    assert_eq!(readers(&t), ids(&[&a, &b]));
    // The old phrase opens nothing now, so no device joins with it; the
    // log says it was the space's once, so the person is told to use the
    // newest one.
    let y = dev("New laptop");
    y.add(HOME);
    assert!(matches!(
        space_sync::recover(
            &mut t,
            &old_phrase.phrase(),
            &y.store,
            y.secrets(),
            &y.me,
            Some(HOME)
        )
        .await,
        Err(SyncError::PhraseReplaced)
    ));
}

/// Third review, finding 4: the phrase an unlink replaced, typed on a new
/// device while the folder still holds a copy sealed when it was in force
/// (kept by the server, or put back by the removed device), is refused:
/// copies it can't open, signed by a device of the space it opens, were
/// sealed after it. The newest phrase works.
#[tokio::test]
async fn a_replaced_recovery_phrase_is_refused_even_beside_an_old_copy() {
    let (a, b, c) = (dev("Mac"), dev("Pixel"), dev("Old phone"));
    for d in [&a, &b, &c] {
        d.add(HOME);
    }
    let (mut t, old_phrase) = space(&[&a, &b, &c]).await;
    let kept = spaces(&t);
    let gone = space_sync::unlink(&mut t, &a.store, &c.me.device.id, &a.me)
        .await
        .unwrap();
    for (_, n) in kept {
        t.put(&n).await.unwrap();
    }
    let y = dev("New laptop");
    y.add(HOME);
    let before = t.snapshot();
    assert!(matches!(
        space_sync::recover(
            &mut t,
            &old_phrase.phrase(),
            &y.store,
            y.secrets(),
            &y.me,
            Some(HOME)
        )
        .await,
        Err(SyncError::PhraseReplaced)
    ));
    assert_eq!(t.snapshot(), before);
    space_sync::recover(
        &mut t,
        &gone.recovery.phrase(),
        &y.store,
        y.secrets(),
        &y.me,
        Some(HOME),
    )
    .await
    .unwrap();
    assert_eq!(readers(&t), ids(&[&a, &b, &y]));
}

#[tokio::test]
async fn turning_sync_off_leaves_and_the_next_device_changes_key_and_phrase() {
    let (a, b, c) = (dev("Mac"), dev("Pixel"), dev("Old laptop"));
    for d in [&a, &b, &c] {
        d.add(HOME);
    }
    let (mut t, phrase) = space(&[&a, &b, &c]).await;
    let kept = open(&mut t, &c).await;
    assert!(!space_sync::leave(&mut t, &c.store, &c.me).await.unwrap());
    // B takes the leave: no warning for the copy that carried it, and a
    // new key and phrase, which the laptop never sees.
    let r = b.round(&mut t).await;
    assert_eq!(r.refused, 0);
    assert!(r.recovery_changed);
    // The laptop may have been stolen and turned off by whoever has it: B,
    // the first to change the key, asks for the passwords it knew, as
    // after an unlink.
    let s = space_sync::state(&b.store).unwrap();
    assert_eq!(s.exposed, [HOME]);
    assert_eq!(s.exposed_device, "Old laptop");
    let mut names = linked(&t, &a);
    names.sort();
    assert_eq!(names, ["Mac", "Pixel"]);
    assert_eq!(readers(&t), ids(&[&a, &b]));
    assert!(!opens(&t, &c));
    let Some((_, Note::Space(newest))) = spaces(&t).pop() else {
        unreachable!()
    };
    assert!(Space::open_with(&newest, kept.content_key()).is_err());
    assert!(Space::open_recovery(&newest, &phrase).is_err());
    let r = a.round(&mut t).await;
    assert_eq!(r.refused, 0);
    assert_eq!(readers(&t), ids(&[&a, &b]));
    // Asked once: A, which found the key changed already, doesn't ask.
    assert!(space_sync::state(&a.store).unwrap().exposed.is_empty());
    // The phrase the laptop knew adds nobody, before its leave or after.
    let x = dev("Stranger");
    let mut forged = kept.clone();
    for parents in [
        space_log::tips(&kept.content.log),
        space_log::tips(&open(&mut t, &a).await.content.log),
    ] {
        forged.content.log.push(Entry::new(
            parents,
            add_op(&x),
            space::RECOVERY,
            &space::recovery_signer(&phrase),
        ));
    }
    forged.content.generation += 10;
    forge(&mut t, &forged, &x, &[&a, &b, &x]).await;
    assert_eq!(b.round(&mut t).await.refused, 1);
    assert_eq!(readers(&t), ids(&[&a, &b]));
    // The others leave too; the last one takes the space away.
    assert!(!space_sync::leave(&mut t, &b.store, &b.me).await.unwrap());
    assert!(space_sync::leave(&mut t, &a.store, &a.me).await.unwrap());
    assert!(t.snapshot().is_empty());
}

#[tokio::test]
async fn a_back_dated_unlink_by_a_removed_device_takes_nobody_over() {
    let (a, b, c, e) = (dev("Mac"), dev("Pixel"), dev("Old phone"), dev("iPad"));
    for d in [&a, &b, &c, &e] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b, &c, &e]).await;
    let mut forged = open(&mut t, &c).await;
    let unlinked = space_sync::unlink(&mut t, &a.store, &c.me.device.id, &a.me)
        .await
        .unwrap();
    // The iPad takes the unlink; B is away.
    e.round(&mut t).await;
    // The old phone unlinks the Mac from before its own unlink.
    let ra = signed(
        &forged,
        Op::Remove {
            device: a.me.device.id.clone(),
        },
        &c,
    );
    forged.content.log.push(ra);
    forged.content.generation += 2;
    // The Mac, which made the genuine unlink, stands by it.
    forge(&mut t, &forged, &c, &[&a, &b, &c, &e]).await;
    assert_eq!(a.round(&mut t).await.refused, 1);
    assert_eq!(readers(&t), ids(&[&a, &b, &e]));
    forge(&mut t, &forged, &c, &[&a, &b, &c, &e]).await;
    // Every other device stops, the iPad too: that it saw the genuine one
    // first proves nothing (see the next test). Nothing taken or written.
    let before = t.snapshot();
    a.set("appearance.theme", "dark");
    for d in [&e, &b] {
        let theme = d.get("appearance.theme");
        let stopped = space_sync::round(&mut t, &d.store, d.secrets(), &d.me, Some(HOME))
            .await
            .unwrap();
        let Round::Conflict(who) = stopped else {
            panic!("expected a stop, got {stopped:?}")
        };
        assert_eq!(who, ids(&[&a, &c]));
        assert_eq!(t.snapshot(), before);
        assert_eq!(d.get("appearance.theme"), theme);
        assert_eq!(space_sync::state(&d.store).unwrap().conflict, who);
    }
    // Linked again from a device the person has (here with the phrase),
    // B follows the Mac, and its write drops the old phone's copies.
    space_sync::recover(
        &mut t,
        &unlinked.recovery.phrase(),
        &b.store,
        b.secrets(),
        &b.me,
        Some(HOME),
    )
    .await
    .unwrap();
    assert!(space_sync::state(&b.store).unwrap().conflict.is_empty());
    b.round(&mut t).await;
    a.round(&mut t).await;
    // With nothing contradicting the unlink left, the iPad goes on by itself.
    e.round(&mut t).await;
    assert!(space_sync::state(&e.store).unwrap().conflict.is_empty());
    assert_eq!(readers(&t), ids(&[&a, &b, &e]));
}

/// Third review, finding 1: the old phone deletes the Mac's copy (it knows
/// the mailbox password) and puts in its own, unlinking the Mac from before
/// the Mac unlinked it. B, away, sees only that one: it can't know better
/// and takes it. When it later sees the Mac's genuine unlink it must stop,
/// not keep the removal it saw first; and the Mac, left out of B's copies,
/// must not take that as being unlinked.
#[tokio::test]
async fn a_back_dated_unlink_seen_first_does_not_win_once_the_genuine_one_shows() {
    let (a, b, c) = (dev("Mac"), dev("Pixel"), dev("Old phone"));
    for d in [&a, &b, &c] {
        d.add(HOME);
    }
    let (t, _) = space(&[&a, &b, &c]).await;
    let mut tb = fork(&t).await;
    let mut forged = open(&mut tb, &c).await;
    let mut ta = t;
    space_sync::unlink(&mut ta, &a.store, &c.me.device.id, &a.me)
        .await
        .unwrap();
    // The folder as B finds it: the Mac's copy gone, the old phone's
    // back-dated unlink of the Mac in its place, and a setting of its own.
    let ra = signed(
        &forged,
        Op::Remove {
            device: a.me.device.id.clone(),
        },
        &c,
    );
    forged.content.log.push(ra);
    forged.content.generation += 2;
    let old: Vec<String> = spaces(&tb).into_iter().map(|(id, _)| id).collect();
    forge(&mut tb, &forged, &c, &[&b, &c]).await;
    tb.remove(&old).await.unwrap();
    let r = b.round(&mut tb).await;
    assert!(r.recovery_changed);
    assert_eq!(readers(&tb), ids(&[&b, &c]));
    c.set("appearance.theme", "forged");
    c.round(&mut tb).await;
    b.set("list.order", "oldest");
    b.round(&mut tb).await;
    assert_eq!(b.get("appearance.theme").as_deref(), Some("forged"));
    assert_eq!(spaces(&tb).len(), 1);
    // Then the genuine unlink shows up beside it: B stops, takes nothing
    // and writes nothing, whatever it took first.
    let mut both = Memory::new();
    for m in [&ta, &tb] {
        for (_, n) in spaces(m) {
            both.put(&n).await.unwrap();
        }
    }
    let before = both.snapshot();
    let stopped = space_sync::round(&mut both, &b.store, b.secrets(), &b.me, Some(HOME))
        .await
        .unwrap();
    let Round::Conflict(who) = stopped else {
        panic!("expected a stop, got {stopped:?}")
    };
    assert_eq!(who, ids(&[&a, &c]));
    assert_eq!(both.snapshot(), before);
    // The Mac reads in B's copies, sealed without it, why it was left out:
    // a removal it doesn't take. It is not unlinked: it goes on, says so,
    // and writes its own space over theirs.
    let r = a.round(&mut both).await;
    assert!(r.refused >= 1);
    assert!(space_sync::state(&a.store).unwrap().unlinked.is_empty());
    assert_eq!(readers(&both), ids(&[&a, &b]));
    assert_ne!(a.get("appearance.theme").as_deref(), Some("forged"));
    // Even with only B's copies left in the folder.
    let mut only_b = Memory::new();
    for (_, n) in spaces(&tb) {
        only_b.put(&n).await.unwrap();
    }
    a.round(&mut only_b).await;
    assert_eq!(readers(&only_b), ids(&[&a, &b]));
    // B stays stopped until the person links it again.
    assert!(matches!(
        space_sync::round(&mut both, &b.store, b.secrets(), &b.me, Some(HOME)).await,
        Ok(Round::Conflict(_))
    ));
}

/// Third review, finding 2: a copy sealed without this device proves
/// nothing by itself. The server deletes the genuine copies and leaves one
/// it made for itself: the device is not unlinked, puts its own copy back
/// and goes on.
#[tokio::test]
async fn a_copy_sealed_without_this_device_does_not_unlink_it() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    let server = dev("Server");
    let (mut fake, _) = Space::create(
        &server.me.device,
        &server.me.secret,
        space::Content::default(),
    );
    fake.content.generation = 1_000;
    let genuine: Vec<String> = spaces(&t).into_iter().map(|(id, _)| id).collect();
    forge(&mut t, &fake, &server, &[&server]).await;
    t.remove(&genuine).await.unwrap();
    let r = b.round(&mut t).await;
    assert!(r.pushed);
    assert_eq!(r.refused, 1);
    let s = space_sync::state(&b.store).unwrap();
    assert!(s.trust.verified() && s.unlinked.is_empty());
    assert!(opens(&t, &b));
    a.round(&mut t).await;
    assert_eq!(readers(&t), ids(&[&a, &b]));
    // The same with a copy signed by a device of the space, whose log
    // doesn't remove this one: still nothing to go by.
    let mut s = open(&mut t, &a).await;
    s.content.generation += 1;
    let genuine: Vec<String> = spaces(&t).into_iter().map(|(id, _)| id).collect();
    forge(&mut t, &s, &a, &[&a]).await;
    t.remove(&genuine).await.unwrap();
    let r = b.round(&mut t).await;
    assert!(r.pushed);
    assert_eq!(r.refused, 1);
    assert_eq!(readers(&t), ids(&[&a, &b]));
}

/// A device that was really unlinked is told by whom, and keeps what it
/// trusts until the person decides: linking it again, or turning sync off
/// here (which writes nothing).
#[tokio::test]
async fn an_unlinked_device_is_told_by_whom_and_forgets_only_when_asked() {
    let (a, c) = (dev("Mac"), dev("Old phone"));
    for d in [&a, &c] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &c]).await;
    space_sync::unlink(&mut t, &a.store, &c.me.device.id, &a.me)
        .await
        .unwrap();
    for _ in 0..2 {
        assert!(matches!(
            space_sync::round(&mut t, &c.store, c.secrets(), &c.me, Some(HOME)).await,
            Ok(Round::Unlinked(by)) if by == a.me.device.id
        ));
    }
    let s = space_sync::state(&c.store).unwrap();
    assert_eq!(s.unlinked, a.me.device.id);
    assert!(s.trust.verified());
    let before = t.snapshot();
    assert!(!space_sync::leave(&mut t, &c.store, &c.me).await.unwrap());
    assert_eq!(t.snapshot(), before);
    assert!(!space_sync::state(&c.store).unwrap().trust.verified());
}

#[tokio::test]
async fn a_device_from_an_older_build_trusts_no_copy_the_server_could_make() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
    }
    let mut t = Memory::new();
    let (phrase, _) = space_sync::create(&mut t, &a.store, a.secrets(), &a.me, false)
        .await
        .unwrap();
    a.round(&mut t).await;
    // The server knows B's id and public key (pairing requests carry them)
    // and makes a space of its own for B, newer than A's, with an account
    // of its choosing.
    let server = dev("Server");
    let (mut fake, _) = Space::create(
        &server.me.device,
        &server.me.secret,
        space::Content::default(),
    );
    fake.content.log.push(signed(&fake, add_op(&b), &server));
    fake.content.generation = 1_000;
    forge(&mut t, &fake, &server, &[&b, &server]).await;
    // B, updated from a build without trust, takes nothing and writes
    // nothing: not even its passwords for the server's key.
    let before = t.snapshot();
    assert!(matches!(
        space_sync::round(&mut t, &b.store, b.secrets(), &b.me, Some(HOME)).await,
        Ok(Round::Unverified)
    ));
    assert_eq!(t.snapshot(), before);
    // Confirmed with the phrase, it joins A's space, not the server's.
    space_sync::recover(
        &mut t,
        &phrase.phrase(),
        &b.store,
        b.secrets(),
        &b.me,
        Some(HOME),
    )
    .await
    .unwrap();
    assert_eq!(readers(&t), ids(&[&a, &b]));
    a.round(&mut t).await;
    assert_eq!(readers(&t), ids(&[&a, &b]));
    assert!(!opens(&t, &server));
}

#[tokio::test]
async fn a_key_sealed_for_a_device_nobody_added_is_replaced_not_passed_on() {
    let (a, b, x) = (dev("Mac"), dev("Pixel"), dev("Stranger"));
    for d in [&a, &b] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    // A copy by A (say, a build with a bug) lists a stranger and seals the
    // key for it too.
    let mut s = open(&mut t, &a).await;
    s.link(&x.me.device);
    s.content.generation += 1;
    replace(&mut t, &s, &a).await;
    let ids_now: Vec<String> = spaces(&t).into_iter().map(|(id, _)| id).collect();
    forge(&mut t, &s, &a, &[&a, &b, &x]).await;
    t.remove(&ids_now).await.unwrap();
    assert!(opens(&t, &x));
    // B writes for the devices its log names only, with a new key.
    let r = b.round(&mut t).await;
    assert!(r.recovery_changed);
    assert_eq!(readers(&t), ids(&[&a, &b]));
    assert!(!opens(&t, &x));
    assert!(!linked(&t, &a).contains(&"Stranger".to_owned()));
}

#[tokio::test]
async fn a_device_paired_with_a_code_starts_from_the_log_it_was_handed() {
    let (a, j) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &j] {
        d.add(HOME);
    }
    let mut t = Memory::new();
    space_sync::create(&mut t, &a.store, a.secrets(), &a.me, false)
        .await
        .unwrap();
    let pairing = space_sync::request(&mut t, "482615", &j.me).await.unwrap();
    let asking = space_sync::requests(&mut t).await.unwrap().remove(0);
    space_sync::approve(&mut t, &a.store, &asking, "482615", &a.me)
        .await
        .unwrap();
    space_sync::join(
        &mut t,
        pairing,
        &j.store,
        j.secrets(),
        &j.me,
        Some(HOME),
        Duration::from_millis(1),
    )
    .await
    .unwrap();
    a.round(&mut t).await;
    assert_eq!(readers(&t), ids(&[&a, &j]));

    // The request travels in the clear: keys swapped on the way are caught.
    let k = dev("Tablet");
    k.add(HOME);
    let pairing = space_sync::request(&mut t, "123456", &k.me).await.unwrap();
    let server = dev("Server");
    let mut swapped = Memory::new();
    for (_, n) in t.snapshot() {
        let n = match n {
            Note::Request(mut r) if r.id == pairing.request.id => {
                r.device.public = server.me.device.public.clone();
                r.device.sign = server.me.device.sign.clone();
                Note::Request(r)
            }
            n => n,
        };
        swapped.put(&n).await.unwrap();
    }
    let asking = space_sync::requests(&mut swapped).await.unwrap().remove(0);
    space_sync::approve(&mut swapped, &a.store, &asking, "123456", &a.me)
        .await
        .unwrap();
    let joined = space_sync::join(
        &mut swapped,
        pairing,
        &k.store,
        k.secrets(),
        &k.me,
        Some(HOME),
        Duration::from_millis(1),
    )
    .await;
    assert!(matches!(
        joined,
        Err(SyncError::Space(space::SpaceError::Code))
    ));
}

#[tokio::test]
async fn an_account_on_its_way_out_is_looked_at_again_before_it_goes() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
        d.add(WORK);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    let w_a = a.id(WORK).unwrap();
    a.store.lock().unwrap().remove_account(w_a).unwrap();
    a.round(&mut t).await;
    // B takes the removal with nothing waiting, but the app hasn't removed
    // the account yet when mail is queued on it.
    let Round::Done(r) = space_sync::round(&mut t, &b.store, b.secrets(), &b.me, Some(HOME))
        .await
        .unwrap()
    else {
        panic!("expected a round")
    };
    let w_b = b.id(WORK).unwrap();
    assert_eq!(r.applied.remove, [w_b]);
    let draft = Draft {
        from_email: WORK.into(),
        to: vec!["luca@example.org".into()],
        subject: "Late".into(),
        body: "One more.".into(),
        ..Draft::default()
    };
    b.store
        .lock()
        .unwrap()
        .queue_outgoing(
            &Outgoing {
                account: w_b,
                ready: ready(&draft).unwrap(),
                draft,
                saved: None,
                send_at: None,
                undo: false,
                redirect: false,
            },
            1_000,
        )
        .unwrap();
    // The next round asks the person instead.
    let r = b.round(&mut t).await;
    assert!(r.applied.remove.is_empty());
    assert_eq!(r.applied.held.len(), 1);
    assert_eq!(r.applied.held[0].outbox, 1);
    assert!(b.id(WORK).is_some());
}

#[tokio::test]
async fn the_passwords_an_unlinked_device_knew_stay_asked_for_until_changed() {
    let (a, c) = (dev("Mac"), dev("Old phone"));
    for d in [&a, &c] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &c]).await;
    space_sync::unlink(&mut t, &a.store, &c.me.device.id, &a.me)
        .await
        .unwrap();
    a.round(&mut t).await;
    let s = space_sync::state(&a.store).unwrap();
    assert_eq!(s.exposed, [HOME]);
    assert_eq!(s.exposed_device, "Old phone");
    space_sync::exposed_done(&a.store).unwrap();
    assert!(space_sync::state(&a.store).unwrap().exposed.is_empty());
}

/// Third review, finding 3: copies the server makes, full of entries
/// nobody signed that hang off the genuine log, are not read at all (their
/// writer is no device the space ever had): together they hold more than
/// one reading takes, and the round neither stalls nor stops.
#[tokio::test]
async fn copies_full_of_entries_nobody_signed_are_not_read() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    let server = dev("Server");
    let genuine = open(&mut t, &b).await;
    for k in 0..3u8 {
        let mut junk = genuine.clone();
        let mut last = space_log::tips(&junk.content.log);
        for _ in 0..space_log::MAX_ENTRIES - junk.content.log.len() {
            let e = Entry {
                parents: last,
                op: Op::Phrase {
                    recovery: vec![k; 32],
                },
                by: a.me.device.id.clone(),
                sig: vec![0; 64],
            };
            last = vec![e.id()];
            junk.content.log.push(e);
        }
        forge(&mut t, &junk, &server, &[&a, &b]).await;
    }
    let started = std::time::Instant::now();
    let r = b.round(&mut t).await;
    assert!(started.elapsed().as_secs_f64() < 10.0);
    assert_eq!(r.refused, 3);
    assert_eq!(readers(&t), ids(&[&a, &b]));
    assert!(space_sync::state(&b.store).unwrap().trust.log.len() < 10);
}

/// The phrase in force, as the newest copy `d` opens carries it.
async fn newest_phrase(t: &mut Memory, d: &Dev) -> Key {
    Key::from_hex(&open(t, d).await.content.recovery).unwrap()
}

/// `d` links with a code, approved on `by`.
async fn link_by_code(t: &mut Memory, by: &Dev, d: &Dev) -> Result<Report, SyncError> {
    let pairing = space_sync::request(t, "482615", &d.me).await?;
    let asking = space_sync::requests(t)
        .await?
        .into_iter()
        .find(|r| r.id == pairing.request.id)
        .unwrap();
    space_sync::approve(t, &by.store, &asking, "482615", &by.me).await?;
    space_sync::join(
        t,
        pairing,
        &d.store,
        d.secrets(),
        &d.me,
        Some(HOME),
        Duration::from_millis(1),
    )
    .await
}

/// Fourth review, finding 1: B took the old phone's back-dated unlink of
/// the Mac first and wrote on top of it (a new phrase). The Mac, which made
/// the genuine unlink, carries none of that on: once the old phone is
/// locked out of the mailbox and the Mac has written over the folder, B
/// links again (with the phrase or a code), new devices join, and the iPad,
/// which took the genuine unlink, goes on by itself.
#[tokio::test]
async fn a_back_dated_unlink_written_on_stops_nobody_for_good() {
    let (a, b, c, e) = (dev("Mac"), dev("Pixel"), dev("Old phone"), dev("iPad"));
    for d in [&a, &b, &c, &e] {
        d.add(HOME);
    }
    let (t, _) = space(&[&a, &b, &c, &e]).await;
    let mut tb = fork(&t).await;
    let mut forged = open(&mut tb, &c).await;
    let mut ta = t;
    space_sync::unlink(&mut ta, &a.store, &c.me.device.id, &a.me)
        .await
        .unwrap();
    e.round(&mut ta).await;
    let ra = signed(
        &forged,
        Op::Remove {
            device: a.me.device.id.clone(),
        },
        &c,
    );
    forged.content.log.push(ra.clone());
    forged.content.generation += 2;
    let old: Vec<String> = spaces(&tb).into_iter().map(|(id, _)| id).collect();
    forge(&mut tb, &forged, &c, &[&b, &c, &e]).await;
    tb.remove(&old).await.unwrap();
    // B takes it and writes on it.
    assert!(b.round(&mut tb).await.recovery_changed);
    b.set("list.order", "oldest");
    b.round(&mut tb).await;
    let mut both = Memory::new();
    for m in [&ta, &tb] {
        for (_, n) in spaces(m) {
            both.put(&n).await.unwrap();
        }
    }
    // A new device can't join while both sides are in the folder: said as
    // such, not as the wrong words.
    let phrase = newest_phrase(&mut ta, &a).await;
    let y = dev("New laptop");
    y.add(HOME);
    let joined = space_sync::recover(
        &mut both,
        &phrase.phrase(),
        &y.store,
        y.secrets(),
        &y.me,
        Some(HOME),
    )
    .await;
    assert!(matches!(joined, Err(SyncError::Conflict(_))), "{joined:?}");
    // The Mac writes over the folder; the old phone is locked out of the
    // mailbox from here on (its password was changed).
    a.round(&mut both).await;
    let trust = space_sync::state(&a.store).unwrap().trust;
    assert!(!trust.log.contains(&ra));
    assert_eq!(spaces(&both).len(), 1);
    assert_eq!(readers(&both), ids(&[&a, &b, &e]));
    // The iPad goes on by itself.
    e.round(&mut both).await;
    assert!(space_sync::state(&e.store).unwrap().conflict.is_empty());
    // B, which carries the back-dated unlink itself, stays stopped until
    // it is linked again: with a code from the Mac...
    let mut by_code = fork(&both).await;
    let by_phrase = fork(&both).await;
    assert!(matches!(
        space_sync::round(&mut by_code, &b.store, b.secrets(), &b.me, Some(HOME)).await,
        Ok(Round::Conflict(_))
    ));
    let saved = space_sync::state(&b.store).unwrap();
    link_by_code(&mut by_code, &a, &b).await.unwrap();
    assert!(space_sync::state(&b.store).unwrap().conflict.is_empty());
    b.round(&mut by_code).await;
    a.round(&mut by_code).await;
    e.round(&mut by_code).await;
    assert_eq!(readers(&by_code), ids(&[&a, &b, &e]));
    // ...or with the newest phrase (from where it stood before).
    let b2 = Dev {
        store: Mutex::new(Store::open_in_memory().unwrap()),
        me: b.me.clone(),
        keychain: Mutex::new(HashMap::new()),
    };
    b2.add(HOME);
    b2.store.lock().unwrap().set_space_local(&saved).unwrap();
    let mut by_phrase = by_phrase;
    let phrase = newest_phrase(&mut by_phrase, &a).await;
    space_sync::recover(
        &mut by_phrase,
        &phrase.phrase(),
        &b2.store,
        b2.secrets(),
        &b2.me,
        Some(HOME),
    )
    .await
    .unwrap();
    b2.round(&mut by_phrase).await;
    assert_eq!(readers(&by_phrase), ids(&[&a, &b, &e]));
    // New devices join, with the phrase and with a code.
    space_sync::recover(
        &mut by_phrase,
        &phrase.phrase(),
        &y.store,
        y.secrets(),
        &y.me,
        Some(HOME),
    )
    .await
    .unwrap();
    let z = dev("New phone");
    z.add(HOME);
    link_by_code(&mut by_phrase, &a, &z).await.unwrap();
    a.round(&mut by_phrase).await;
    assert_eq!(readers(&by_phrase), ids(&[&a, &b, &e, &y, &z]));
    assert!(!space_sync::state(&a.store).unwrap().trust.log.contains(&ra));
}

/// Fourth review, finding 3: an older copy the Mac signed, put back beside
/// the newest one after an unlink, doesn't lock the newest phrase out: its
/// log brings nothing new. The replaced phrase stays refused.
#[tokio::test]
async fn an_old_copy_by_a_member_does_not_lock_the_newest_phrase_out() {
    let (a, b, c) = (dev("Mac"), dev("Pixel"), dev("Old phone"));
    for d in [&a, &b, &c] {
        d.add(HOME);
    }
    let (mut t, old_phrase) = space(&[&a, &b, &c]).await;
    a.set("appearance.theme", "dark");
    a.note();
    a.round(&mut t).await;
    let kept = spaces(&t);
    assert!(kept
        .iter()
        .all(|(_, n)| matches!(n, Note::Space(s) if s.signer == a.me.device.id)));
    let gone = space_sync::unlink(&mut t, &a.store, &c.me.device.id, &a.me)
        .await
        .unwrap();
    for (_, n) in kept {
        t.put(&n).await.unwrap();
    }
    let y = dev("New laptop");
    y.add(HOME);
    assert!(matches!(
        space_sync::recover(
            &mut t,
            &old_phrase.phrase(),
            &y.store,
            y.secrets(),
            &y.me,
            Some(HOME)
        )
        .await,
        Err(SyncError::PhraseReplaced)
    ));
    space_sync::recover(
        &mut t,
        &gone.recovery.phrase(),
        &y.store,
        y.secrets(),
        &y.me,
        Some(HOME),
    )
    .await
    .unwrap();
    assert_eq!(readers(&t), ids(&[&a, &b, &y]));
    assert_eq!(y.get("appearance.theme").as_deref(), Some("dark"));
}

/// Fourth review, finding 4: a device the log still lists (stopped, say)
/// links again with a code: the approving device hands over its log
/// without adding it again.
#[tokio::test]
async fn a_device_still_listed_links_again_with_a_code() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    let before = space_sync::state(&a.store).unwrap().trust.log.len();
    link_by_code(&mut t, &a, &b).await.unwrap();
    a.set("appearance.theme", "dark");
    a.note();
    a.round(&mut t).await;
    b.round(&mut t).await;
    assert_eq!(b.get("appearance.theme").as_deref(), Some("dark"));
    assert_eq!(readers(&t), ids(&[&a, &b]));
    assert_eq!(space_sync::state(&a.store).unwrap().trust.log.len(), before);
}

/// Fifth review: the Mac paired another device after the old phone
/// joined, then unlinked the old phone. The old phone back-dates a removal
/// of the Mac before that pairing: the Mac still stands by its unlink
/// (what it wrote in between doesn't wait on the back-dated removal),
/// writes over the folder, and the others go on once the old phone's copy
/// is gone.
#[tokio::test]
async fn a_back_dated_unlink_before_the_unlinkers_later_entries_stops_nobody_for_good() {
    let (a, b, c, x) = (dev("Mac"), dev("Pixel"), dev("Old phone"), dev("iPad"));
    for d in [&a, &b, &c, &x] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b, &c]).await;
    // What the old phone knew last.
    let mut forged = open(&mut t, &c).await;
    // The Mac links the iPad, then unlinks the old phone.
    link_by_code(&mut t, &a, &x).await.unwrap();
    b.round(&mut t).await;
    space_sync::unlink(&mut t, &a.store, &c.me.device.id, &a.me)
        .await
        .unwrap();
    // The old phone (it still has the mailbox password) removes the Mac
    // on the last entry it knew, and puts its copy beside the Mac's.
    let ra = signed(
        &forged,
        Op::Remove {
            device: a.me.device.id.clone(),
        },
        &c,
    );
    forged.content.log.push(ra.clone());
    forged.content.generation += 5;
    forge(&mut t, &forged, &c, &[&b, &c, &x]).await;
    // The Mac doesn't stop: it writes over the folder.
    a.round(&mut t).await;
    let trust = space_sync::state(&a.store).unwrap().trust;
    assert!(!trust.log.contains(&ra));
    assert!(space_sync::state(&a.store).unwrap().conflict.is_empty());
    assert_eq!(spaces(&t).len(), 1);
    assert_eq!(readers(&t), ids(&[&a, &b, &x]));
    // The others go on by themselves.
    b.round(&mut t).await;
    x.round(&mut t).await;
    assert!(space_sync::state(&b.store).unwrap().conflict.is_empty());
    assert!(space_sync::state(&x.store).unwrap().conflict.is_empty());
    assert_eq!(readers(&t), ids(&[&a, &b, &x]));
}

// ---- Wave 1 PR B reliability & concurrency regression tests --------------

/// S1 (mailbox write failure): Device A changes a password, Device B has
/// a local edit too so its round needs to push, and the mailbox `put`
/// fails right after `space_apply`. Device B's keychain was never updated
/// (still holds the old password). The next scan and round must NOT treat
/// the old keychain password as a fresh local edit and overwrite A.
#[tokio::test]
async fn s1_password_change_survives_mailbox_write_failure() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
        d.add(WORK);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    assert_eq!(b.password(WORK).as_deref(), Some(&*format!("pw-{WORK}")));

    // A changes WORK's password and pushes it.
    tick().await;
    a.set_password(WORK, "new-secret-v2");
    a.note();
    assert!(a.round(&mut t).await.pushed);

    // B also has a local setting change, so B's round runs space_apply and
    // then tries to push — which fails on `Broken`.
    b.set("appearance.theme", "dark");
    let mut broken = Broken(t.clone());
    assert!(
        space_sync::round(&mut broken, &b.store, b.secrets(), &b.me, Some(HOME))
            .await
            .is_err()
    );
    // Keychain on B still holds the OLD password!
    assert_eq!(b.password(WORK).as_deref(), Some(&*format!("pw-{WORK}")));
    // A dirty scan on B must NOT treat the old keychain password as a new edit.
    let _ = space_sync::dirty(&b.store, &b.secrets(), &b.me).unwrap();

    // Next round succeeds: B must receive "new-secret-v2" again and never
    // overwrite A with the old password.
    let r = b.round(&mut t).await;
    assert!(r.applied.secrets.iter().any(|s| matches!(
        s,
        SecretIn::Account { value, .. } if value == "new-secret-v2"
    )));
    assert_eq!(b.password(WORK).as_deref(), Some("new-secret-v2"));
    a.round(&mut t).await;
    assert_eq!(a.password(WORK).as_deref(), Some("new-secret-v2"));
}

/// S1 (keychain write failure): Device B finishes `space_sync::round`
/// cleanly, but writing the new password to B's keychain fails (so
/// `confirm_secrets` is never called). Subsequent `dirty()` scans and
/// rounds must NOT push B's old keychain password back over the space, and
/// must re-offer the new password until B's keychain confirms writing it.
#[tokio::test]
async fn s1_password_change_survives_keychain_write_failure() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
        d.add(WORK);
    }
    let (mut t, _) = space(&[&a, &b]).await;

    tick().await;
    a.set_password(WORK, "rotated-pw-99");
    a.note();
    a.round(&mut t).await;

    // B's round completes, returns SecretIn, but keychain write fails!
    let Round::Done(r1) = space_sync::round(&mut t, &b.store, b.secrets(), &b.me, Some(HOME))
        .await
        .unwrap()
    else {
        panic!("expected Round::Done");
    };
    assert!(r1.applied.secrets.iter().any(|s| matches!(
        s,
        SecretIn::Account { value, .. } if value == "rotated-pw-99"
    )));
    // Simulate keychain failure: do NOT update b.keychain or call confirm_secrets.
    assert_eq!(b.password(WORK).as_deref(), Some(&*format!("pw-{WORK}")));

    // A dirty scan runs while keychain still holds old password.
    assert!(!space_sync::dirty(&b.store, &b.secrets(), &b.me).unwrap());

    // Next round on B: keychain works again; secret must be re-offered and
    // old password must NOT have overwritten the space!
    let r2 = b.round(&mut t).await;
    assert!(r2.applied.secrets.iter().any(|s| matches!(
        s,
        SecretIn::Account { value, .. } if value == "rotated-pw-99"
    )));
    assert_eq!(b.password(WORK).as_deref(), Some("rotated-pw-99"));

    // Confirming cleared pending_secrets: a subsequent real local edit on B
    // now syncs to A normally!
    tick().await;
    b.set_password(WORK, "b-later-pw-100");
    b.note();
    assert!(b.round(&mut t).await.pushed);
    a.round(&mut t).await;
    assert_eq!(a.password(WORK).as_deref(), Some("b-later-pw-100"));
}

/// S1 (`remove_account` refusal / dropped `round.keep` after `requests()`
/// failure): even when a round removes one account (or fails right after
/// `space_sync::round` before Android Keystore writes `round.keep`), the
/// unconfirmed password stays pending, is never overwritten by the old
/// keychain password, and is re-offered on the next round.
#[tokio::test]
async fn s1_password_change_survives_remove_refusal_and_android_keep_drop() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    let extra = "temp@example.org";
    for d in [&a, &b] {
        d.add(HOME);
        d.add(WORK);
        d.add(extra);
    }
    let (mut t, _) = space(&[&a, &b]).await;

    // A simultaneously removes `extra` AND changes `WORK`'s password.
    tick().await;
    let extra_a = a.id(extra).unwrap();
    a.store.lock().unwrap().remove_account(extra_a).unwrap();
    a.set_password(WORK, "after-removal-pw");
    a.note();
    a.round(&mut t).await;

    // B runs round; simulate aborting after round before remove_account /
    // Android Keystore save (like remove_account refusing with Unsent or
    // requests() failing and dropping round.keep).
    let Round::Done(r1) = space_sync::round(&mut t, &b.store, b.secrets(), &b.me, Some(HOME))
        .await
        .unwrap()
    else {
        panic!("expected Round::Done");
    };
    assert_eq!(r1.applied.remove.len(), 1);
    assert!(r1.applied.secrets.iter().any(|s| matches!(
        s,
        SecretIn::Account { value, .. } if value == "after-removal-pw"
    )));
    // Neither remove_account nor confirm_secrets ran; old password is still in B's keychain.
    assert_eq!(b.password(WORK).as_deref(), Some(&*format!("pw-{WORK}")));
    let _ = space_sync::dirty(&b.store, &b.secrets(), &b.me).unwrap();

    // Next round on B runs completely: WORK gets "after-removal-pw", extra is removed,
    // and A never sees the old password restored.
    let r2 = b.round(&mut t).await;
    assert!(r2.applied.secrets.iter().any(|s| matches!(
        s,
        SecretIn::Account { value, .. } if value == "after-removal-pw"
    )));
    assert_eq!(b.password(WORK).as_deref(), Some("after-removal-pw"));
    assert!(b.id(extra).is_none());
    a.round(&mut t).await;
    assert_eq!(a.password(WORK).as_deref(), Some("after-removal-pw"));
}

/// S2: `create` detects an existing space and returns `SyncError::Taken`
/// unless `overwrite: true` is explicitly passed.
#[tokio::test]
async fn s2_create_refuses_to_overwrite_existing_space_without_flag() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    a.add(HOME);
    a.set("appearance.theme", "dark");
    b.add(HOME);
    b.set("appearance.theme", "light");
    let mut t = Memory::new();
    space_sync::create(&mut t, &a.store, a.secrets(), &a.me, false)
        .await
        .unwrap();
    let before = t.snapshot();

    // Second device calls create without overwrite -> Taken, space untouched.
    let err = space_sync::create(&mut t, &b.store, b.secrets(), &b.me, false)
        .await
        .unwrap_err();
    assert!(matches!(err, SyncError::Taken), "{err:?}");
    assert_eq!(t.snapshot(), before);
    // A still opens its space intact.
    let s = space_sync::open(&mut t, &a.store, &a.me).await.unwrap();
    assert_eq!(s.content.devices.len(), 1);

    // Explicit overwrite ("Start over") replaces the space.
    space_sync::create(&mut t, &b.store, b.secrets(), &b.me, true)
        .await
        .unwrap();
    assert!(space_sync::open(&mut t, &b.store, &b.me).await.is_ok());
    assert_eq!(b.get("appearance.theme").as_deref(), Some("light"));
}

/// S5: if a linked device's secret changes (e.g. wiped keychain) while
/// sync is configured, `round()` returns `Round::IdentityLost` and NEVER
/// overwrites the space in the mailbox with an old cached copy.
#[tokio::test]
async fn s5_changed_device_secret_pauses_instead_of_overwriting_space() {
    let (a, mut b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    a.set("appearance.theme", "dark");
    a.round(&mut t).await;
    let folder_before = t.snapshot();

    // B's keychain secret is replaced with a different random key while
    // keeping its saved device id and local sync state.
    let wrong_secret = Key::generate();
    b.me.device.public = space::public_key(&wrong_secret);
    b.me.device.sign = space::sign_public(&wrong_secret);
    b.me.secret = wrong_secret;

    let res = space_sync::round(&mut t, &b.store, b.secrets(), &b.me, Some(HOME))
        .await
        .unwrap();
    assert!(matches!(res, Round::IdentityLost), "{res:?}");
    assert!(space_sync::state(&b.store).unwrap().identity_lost);
    // The space in the mailbox was NOT overwritten or healed with an old copy!
    assert_eq!(t.snapshot(), folder_before);
    // A keeps syncing cleanly with its newer data intact.
    assert_eq!(a.round(&mut t).await.refused, 0);
    assert_eq!(a.get("appearance.theme").as_deref(), Some("dark"));
}

/// S9 + A4: device-local settings (`contacts.*`, `desktop.*`, `notify.*`,
/// `vault.notify_*`, `feedback.shake`) stay per-device, while blocked,
/// muted, and trusted senders and bills marked paid sync across devices
/// (additions and removals, case-insensitive, backwards compatible).
#[tokio::test]
async fn s9_and_a4_device_local_settings_stay_local_and_senders_and_bills_sync() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    let h_a = a.add(HOME);
    let h_b = b.add(HOME);
    let (mut t, _) = space(&[&a, &b]).await;

    // Device-local settings set on A must NOT land on B.
    a.set(&format!("contacts.{}", h_a.0), "manual");
    a.set("desktop.keep_running", "false");
    a.set("desktop.start_at_login", "true");
    a.set("notify.mode", "off");
    a.set("vault.notify_due", "false");
    a.set("feedback.shake", "true");

    // A4 tables set on A MUST sync to B.
    {
        let s = a.store.lock().unwrap();
        s.set_blocked("Spammer@Example.com", true).unwrap();
        s.set_muted("noisy@example.com", true).unwrap();
        s.set_trusted("friend@example.com", true, 1_760_000_000)
            .unwrap();
        s.set_paid("bill-electric-oct", true, 1_760_000_123)
            .unwrap();
    }
    // B already trusted the same sender with different case: must merge cleanly.
    b.store
        .lock()
        .unwrap()
        .set_trusted("FRIEND@example.com", true, 1_759_000_000)
        .unwrap();

    a.round(&mut t).await;
    b.round(&mut t).await;

    // Verify local settings stayed off B.
    assert_eq!(b.get(&format!("contacts.{}", h_b.0)), None);
    assert_eq!(b.get("desktop.keep_running"), None);
    assert_eq!(b.get("desktop.start_at_login"), None);
    assert_eq!(b.get("notify.mode"), None);
    assert_eq!(b.get("vault.notify_due"), None);
    assert_eq!(b.get("feedback.shake"), None);

    // Verify A4 rows arrived on B.
    {
        let s = b.store.lock().unwrap();
        assert!(s.is_blocked("spammer@example.com").unwrap());
        assert!(s.is_muted("noisy@example.com").unwrap());
        assert!(s.is_trusted("friend@example.com").unwrap());
        assert!(s.is_paid("bill-electric-oct").unwrap());
    }

    // Removals on B sync back to A.
    tick().await;
    {
        let s = b.store.lock().unwrap();
        s.set_blocked("spammer@example.com", false).unwrap();
        s.set_muted("noisy@example.com", false).unwrap();
        s.set_trusted("friend@example.com", false, 0).unwrap();
        s.set_paid("bill-electric-oct", false, 0).unwrap();
    }
    b.round(&mut t).await;
    a.round(&mut t).await;
    {
        let s = a.store.lock().unwrap();
        assert!(!s.is_blocked("spammer@example.com").unwrap());
        assert!(!s.is_muted("noisy@example.com").unwrap());
        assert!(!s.is_trusted("friend@example.com").unwrap());
        assert!(!s.is_paid("bill-electric-oct").unwrap());
    }
}

/// S11: a passive device seeing stamps far ahead flags `clock_skew`
/// without endlessly rewriting the space on every round, and a pairing
/// request whose requester clock is >5 min behind stays visible when
/// `server_at` is present.
#[tokio::test]
async fn s11_clock_skew_warns_without_rewrite_loop_and_server_time_saves_pairing() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    a.set("appearance.theme", "dark");
    a.round(&mut t).await;

    // Simulate A's clock being 1 hour ahead.
    let mut s = open(&mut t, &a).await;
    for r in s.content.tables.get_mut("setting").unwrap().values_mut() {
        r.s.t += 3600 * 1000;
    }
    s.content.updated_at += 3600;
    s.content.generation += 1;
    replace(&mut t, &s, &a).await;

    // B makes NO local edits: it detects clock skew and takes the value
    // without rewriting the space in a ping-pong loop!
    let r = b.round(&mut t).await;
    assert!(r.clock_skew);
    assert!(!r.pushed);
    assert!(space_sync::state(&b.store).unwrap().clock_skew);
    assert_eq!(b.get("appearance.theme").as_deref(), Some("dark"));

    // Pairing request whose requester clock is 10 minutes behind, but
    // received by the server right now (`server_at = Some(now)`): still
    // visible to the approving device!
    let c = dev("Skewed Phone");
    let mut req = space::pair_start("123456", &c.me.device).request;
    req.at = space::now() - 10 * 60;
    req.server_at = Some(space::now());
    t.put(&Note::Request(req.clone())).await.unwrap();
    let asks = space_sync::requests(&mut t).await.unwrap();
    assert!(asks.iter().any(|r| r.id == req.id));
}

/// S12: splitting `wait_answer` and `finish_join` allows safe cancellation
/// while waiting without leaving half-applied state, and atomic completion
/// once an answer arrives.
#[tokio::test]
async fn s12_join_can_cancel_wait_and_finish_atomically() {
    let (a, j) = (dev("Mac"), dev("Pixel"));
    a.add(HOME);
    a.add(WORK);
    j.add(HOME);
    let mut t = Memory::new();
    space_sync::create(&mut t, &a.store, a.secrets(), &a.me, false)
        .await
        .unwrap();

    // First attempt: cancelled while waiting -> store remains untouched.
    let pairing1 = space_sync::request(&mut t, "111222", &j.me).await.unwrap();
    let mut t_wait = t.clone();
    let cancelled = tokio::select! {
        _ = space_sync::wait_answer(&mut t_wait, &pairing1, Duration::from_secs(60)) => false,
        _ = tokio::time::sleep(Duration::from_millis(10)) => true,
    };
    assert!(cancelled);
    assert!(j.id(WORK).is_none());

    // Second attempt: approved -> wait_answer returns answer, finish_join
    // completes with accounts and pending secrets.
    let pairing2 = space_sync::request(&mut t, "482615", &j.me).await.unwrap();
    let asking = space_sync::requests(&mut t)
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.id == pairing2.request.id)
        .unwrap();
    space_sync::approve(&mut t, &a.store, &asking, "482615", &a.me)
        .await
        .unwrap();
    let ans = space_sync::wait_answer(&mut t, &pairing2, Duration::from_millis(1))
        .await
        .unwrap();
    let report = space_sync::finish_join(
        &mut t,
        pairing2,
        ans,
        &j.store,
        j.secrets(),
        &j.me,
        Some(HOME),
    )
    .await
    .unwrap();
    j.apply_secrets(&report.applied.secrets);
    assert!(j.id(WORK).is_some());
    assert_eq!(j.password(WORK).as_deref(), Some(&*format!("pw-{WORK}")));
}

/// S14: separate address-book passwords (`secret:contacts-<account_id>`)
/// sync across devices under S1's safe pending-secrets flow and are
/// reported as exposed when a device is unlinked.
#[tokio::test]
async fn s14_address_book_passwords_sync_safely_and_count_as_exposed() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    let w_a = a.add(WORK);
    a.add(HOME);
    b.add(HOME);
    let w_b = b.add(WORK);
    assert_ne!(w_a, w_b);
    let (dav_home, dav_user) = ("https://dav.work.it/matteo/", "matteo-dav");
    a.store
        .lock()
        .unwrap()
        .add_address_book(
            Some(w_a),
            "carddav",
            dav_home,
            "https://dav.work.it/matteo/default/",
            "Work",
            dav_user,
        )
        .unwrap();
    b.store
        .lock()
        .unwrap()
        .add_address_book(
            Some(w_b),
            "carddav",
            dav_home,
            "https://dav.work.it/matteo/default/",
            "Work",
            dav_user,
        )
        .unwrap();
    let (mut t, _) = space(&[&a, &b]).await;

    // A sets a separate CardDAV password for WORK's address book.
    tick().await;
    a.set_contacts_password(w_a, "carddav-secret-1");
    a.note();
    assert!(a.round(&mut t).await.pushed);

    // B receives it on its own local account id (w_b != w_a).
    let r = b.round(&mut t).await;
    assert!(r.applied.secrets.iter().any(|s| matches!(
        s,
        SecretIn::Contacts { account, value, .. } if *account == w_b && value == "carddav-secret-1"
    )));
    assert_eq!(
        b.contacts_password(w_b).as_deref(),
        Some("carddav-secret-1")
    );

    // A second full round on B does NOT re-offer the already-confirmed secret.
    let r2 = b.round(&mut t).await;
    assert!(!r2.applied.took);
    assert!(r2.applied.secrets.is_empty());

    // Password rotation interrupted before keychain confirmation does not
    // restore "carddav-secret-1".
    tick().await;
    a.set_contacts_password(w_a, "carddav-secret-2");
    a.note();
    a.round(&mut t).await;
    let Round::Done(_) = space_sync::round(&mut t, &b.store, b.secrets(), &b.me, Some(HOME))
        .await
        .unwrap()
    else {
        panic!("expected Round::Done");
    };
    // Keychain failed on B; still has old password.
    assert_eq!(
        b.contacts_password(w_b).as_deref(),
        Some("carddav-secret-1")
    );
    assert!(!space_sync::dirty(&b.store, &b.secrets(), &b.me).unwrap());
    // Next round delivers the new password cleanly.
    b.round(&mut t).await;
    assert_eq!(
        b.contacts_password(w_b).as_deref(),
        Some("carddav-secret-2")
    );
    a.round(&mut t).await;
    assert_eq!(
        a.contacts_password(w_a).as_deref(),
        Some("carddav-secret-2")
    );

    // Unlinking B lists WORK in exposed passwords.
    let unlinked = space_sync::unlink(&mut t, &a.store, &b.me.device.id, &a.me)
        .await
        .unwrap();
    assert!(unlinked.exposed.contains(&WORK.to_owned()));
}

/// Finding 7: a separate address-book password is never written as an orphan
/// on a device without that book, never overwrites a different CardDAV
/// sign-in, and never loops `took = true` on subsequent full rounds.
#[tokio::test]
async fn s14_address_book_password_skips_unmatched_devices_without_looping() {
    let (a, b, c) = (dev("Mac"), dev("NoBook"), dev("OtherBook"));
    let w_a = a.add(WORK);
    a.add(HOME);
    b.add(HOME);
    let w_b = b.add(WORK);
    c.add(HOME);
    let w_c = c.add(WORK);

    a.store
        .lock()
        .unwrap()
        .add_address_book(
            Some(w_a),
            "carddav",
            "https://dav.work.it/matteo/",
            "https://dav.work.it/matteo/default/",
            "Work",
            "matteo-dav",
        )
        .unwrap();
    c.store
        .lock()
        .unwrap()
        .add_address_book(
            Some(w_c),
            "carddav",
            "https://dav.other.it/matteo/",
            "https://dav.other.it/matteo/default/",
            "Other",
            "other-user",
        )
        .unwrap();
    c.set_contacts_password(w_c, "other-book-pw");

    let (mut t, _) = space(&[&a, &b, &c]).await;

    // A sets a separate CardDAV password and pushes it.
    tick().await;
    a.set_contacts_password(w_a, "work-dav-pw");
    a.note();
    assert!(a.round(&mut t).await.pushed);

    // B has no separate address book: does not store an orphan secret and
    // does not report `took = true` on round 1 or round 2.
    let rb1 = b.round(&mut t).await;
    assert!(!rb1.applied.took);
    assert!(rb1.applied.secrets.is_empty());
    assert_eq!(b.contacts_password(w_b), None);

    let rb2 = b.round(&mut t).await;
    assert!(!rb2.applied.took);
    assert!(rb2.applied.secrets.is_empty());

    // C has a different CardDAV home/username: its password stays untouched.
    let rc1 = c.round(&mut t).await;
    assert!(!rc1
        .applied
        .secrets
        .iter()
        .any(|s| matches!(s, SecretIn::Contacts { .. })));
    assert_eq!(c.contacts_password(w_c).as_deref(), Some("other-book-pw"));
}

/// Finding 1: an idle space written >10 minutes ago with normal clocks must
/// NOT trigger `clock_skew`, whereas a write >10 minutes in the future DOES
/// trigger `clock_skew` and clears once clocks are consistent again.
#[tokio::test]
async fn idle_space_does_not_flag_clock_skew_and_future_write_clears() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    a.add(HOME);
    b.add(HOME);
    let (mut t, _) = space(&[&a, &b]).await;

    // Rewrite the space note with `updated_at` 11 minutes in the past (normal idle space).
    let mut sp = open(&mut t, &a).await;
    sp.content.updated_at = space::now() - 11 * 60;
    replace(&mut t, &sp, &a).await;

    let r_idle = b.round(&mut t).await;
    assert!(
        !r_idle.clock_skew,
        "an 11-minute-old space with normal clocks must not flag clock_skew"
    );
    assert!(!b.store.lock().unwrap().space_local().unwrap().clock_skew);

    // Rewrite the space note with `updated_at` 15 minutes in the future: flags clock_skew.
    let mut sp = open(&mut t, &a).await;
    sp.content.updated_at = space::now() + 15 * 60;
    replace(&mut t, &sp, &a).await;

    let r_future = b.round(&mut t).await;
    assert!(r_future.clock_skew);
    assert!(b.store.lock().unwrap().space_local().unwrap().clock_skew);

    // Once the space has a normal timestamp again, the next round clears clock_skew.
    let mut sp = open(&mut t, &a).await;
    sp.content.updated_at = space::now();
    replace(&mut t, &sp, &a).await;

    let r_fixed = b.round(&mut t).await;
    assert!(!r_fixed.clock_skew);
    assert!(!b.store.lock().unwrap().space_local().unwrap().clock_skew);
}

/// Finding 2: upgrading a device whose `local.here` still lists settings
/// that became device-local (`notify.*`, `desktop.*`, `vault.notify_*`,
/// `feedback.shake`, `contacts.*`) drops them from `local.here` WITHOUT
/// emitting tombstones, so un-upgraded devices keep their settings intact.
#[tokio::test]
async fn upgrading_to_local_settings_does_not_tombstone_them_for_older_devices() {
    let (a, b) = (dev("UpgradedMac"), dev("OlderPixel"));
    let h_a = a.add(HOME);
    b.add(HOME);
    let (mut t, _) = space(&[&a, &b]).await;

    let acct_gid = space_merge::account_id(HOME);
    let legacy_keys = [
        ("notify.mode".to_owned(), "all"),
        (format!("notify.loud.@{acct_gid}"), "1"),
        ("desktop.start_at_login".to_owned(), "true"),
        ("desktop.keep_running".to_owned(), "true"),
        ("vault.notify_bills".to_owned(), "true"),
        ("feedback.shake".to_owned(), "true"),
        (format!("contacts.{}", h_a.0), "carddav"),
    ];

    // Seed both the remote space and `a`'s `local.doc` + `local.here` as if
    // an older version had synced these settings before `a` upgraded.
    let setting_spec = space_merge::spec("setting").unwrap();
    let mut sp = open(&mut t, &a).await;
    let mut legacy_gids = Vec::new();
    let mut local = a.store.lock().unwrap().space_local().unwrap();
    for (k, v) in &legacy_keys {
        let mut vals = serde_json::Map::new();
        vals.insert("key".into(), serde_json::Value::String(k.clone()));
        vals.insert("value".into(), serde_json::Value::String((*v).to_owned()));
        let gid = space_merge::natural_id(setting_spec, &vals).unwrap();
        let row = space_merge::Row {
            s: local.tick(&a.me.device.id, space_merge::now_ms()),
            del: false,
            v: vals,
        };
        sp.content
            .tables
            .entry("setting".into())
            .or_default()
            .insert(gid.clone(), row.clone());
        local
            .doc
            .entry("setting".into())
            .or_default()
            .insert(gid.clone(), row);
        local.here.insert(space_merge::Local::key("setting", &gid));
        legacy_gids.push((k.clone(), gid));
    }
    a.store.lock().unwrap().set_space_local(&local).unwrap();
    replace(&mut t, &sp, &a).await;

    // Also make an unrelated synced change on `a` so `a` actually pushes a round.
    tick().await;
    a.store
        .lock()
        .unwrap()
        .set_setting("appearance.theme", "dark")
        .unwrap();
    assert!(a.round(&mut t).await.pushed);

    // Every legacy setting row in the space must remain live (NOT tombstoned),
    // and `a`'s `local.here` must have dropped them cleanly.
    let after = open(&mut t, &a).await;
    let after_local = a.store.lock().unwrap().space_local().unwrap();
    for (k, gid) in &legacy_gids {
        let row = after
            .content
            .tables
            .get("setting")
            .and_then(|tbl| tbl.get(gid))
            .unwrap_or_else(|| panic!("legacy setting {k} missing from space"));
        assert!(
            !row.del,
            "upgraded device must NOT tombstone newly-local setting {k}"
        );
        assert!(
            !after_local
                .here
                .contains(&space_merge::Local::key("setting", gid)),
            "upgraded device should drop {k} from local.here"
        );
    }
}

/// Blocking 1 probe: two devices with different CardDAV address-book sign-ins
/// for the same account keep distinct secret rows and converge without
/// overwriting each other.
#[tokio::test]
async fn probe_unmatched_books_converge() {
    let (a, c) = (dev("Mac"), dev("OtherBook"));
    let w_a = a.add(WORK);
    a.add(HOME);
    c.add(HOME);
    let w_c = c.add(WORK);
    for (d, id, home, user) in [
        (&a, w_a, "https://dav.work.it/matteo/", "matteo-dav"),
        (&c, w_c, "https://dav.other.it/matteo/", "other-user"),
    ] {
        d.store
            .lock()
            .unwrap()
            .add_address_book(
                Some(id),
                "carddav",
                home,
                &format!("{home}default/"),
                "B",
                user,
            )
            .unwrap();
    }
    a.set_contacts_password(w_a, "work-dav-pw");
    c.set_contacts_password(w_c, "other-book-pw");
    let (mut t, _) = space(&[&a, &c]).await;
    let mut pushes = vec![];
    for _ in 0..8 {
        tick().await;
        a.note();
        let pa = a.round(&mut t).await.pushed;
        tick().await;
        c.note();
        let pc = c.round(&mut t).await.pushed;
        pushes.push((pa, pc));
    }
    assert_eq!(a.contacts_password(w_a).as_deref(), Some("work-dav-pw"));
    assert_eq!(c.contacts_password(w_c).as_deref(), Some("other-book-pw"));
    assert!(
        pushes[2..].iter().all(|p| !p.0 && !p.1),
        "never converges: {pushes:?}"
    );
}

struct Clocked(Memory, i64);

impl Transport for Clocked {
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

async fn fast_clock(note_first: bool) -> Vec<bool> {
    let a = dev("FastMac");
    a.add(HOME);
    let (t, _) = space(&[&a]).await;
    // The server's clock is an hour behind this device's: the device runs fast.
    let mut t = Clocked(t, -3600);
    tick().await;
    a.set("appearance.theme", "dark");
    let mut pushes = vec![];
    for _ in 0..6 {
        tick().await;
        if note_first {
            a.note();
        }
        let Round::Done(r) = space_sync::round(&mut t, &a.store, a.secrets(), &a.me, Some(HOME))
            .await
            .unwrap()
        else {
            panic!("expected Round::Done");
        };
        pushes.push(r.pushed);
    }
    pushes
}

/// Blocking 2 probe: a JMAP device whose clock runs fast ahead of server time
/// clamps its own locally-stamped rows/clock and does not rewrite every round.
#[tokio::test]
async fn probe_fast_clock_with_server_time_does_not_rewrite_forever() {
    let p = fast_clock(true).await;
    assert!(p[2..].iter().all(|x| !x), "rewrites every round: {p:?}");
}

#[tokio::test]
async fn probe_fast_clock_no_server_time() {
    let a = dev("FastMac");
    a.add(HOME);
    let (mut t, _) = space(&[&a]).await;
    tick().await;
    a.set("appearance.theme", "dark");
    let mut p = vec![];
    for _ in 0..6 {
        tick().await;
        a.note();
        p.push(a.round(&mut t).await.pushed);
    }
    assert!(p[2..].iter().all(|x| !x));
}

/// Round-3 blocking regression: a JMAP device whose local clock is behind
/// server time by >= 60 minutes (e.g. +3660s or +86400s server offset)
/// stamps `last_seen` using `server_now()` in `put()` so `stale_seen` does
/// not trigger a rewrite on every subsequent round.
#[tokio::test]
async fn slow_clock_with_server_time_does_not_rewrite_forever() {
    for server_offset in [3660_i64, 86400_i64] {
        let a = dev("SlowMac");
        a.add(HOME);
        let (t, _) = space(&[&a]).await;
        let mut t = Clocked(t, server_offset);
        let mut pushes = vec![];
        for _ in 0..6 {
            tick().await;
            let Round::Done(r) =
                space_sync::round(&mut t, &a.store, a.secrets(), &a.me, Some(HOME))
                    .await
                    .unwrap()
            else {
                panic!("expected Round::Done");
            };
            pushes.push(r.pushed);
        }
        assert!(
            pushes[1..].iter().all(|x| !x),
            "slow clock (server_offset=+{server_offset}s) rewrites every round: {pushes:?}"
        );
    }
}

#[tokio::test]
async fn an_emptied_folder_gets_the_space_back_and_everyone_goes_on() {
    let (a, b, c) = (dev("Workstation"), dev("Pixel"), dev("Mac"));
    for d in [&a, &b, &c] {
        d.add(HOME);
    }
    let (mut t, recovery) = space(&[&a, &b]).await;
    b.set("appearance.theme", "dark");
    b.round(&mut t).await;
    // Someone deletes the folder from another app.
    let all: Vec<String> = t.snapshot().into_iter().map(|(id, _)| id).collect();
    t.remove(&all).await.unwrap();
    // The Pixel changes something, and its round writes the space again.
    b.set("list.order", "oldest");
    let report = b.round(&mut t).await;
    assert!(report.pushed);
    assert_eq!(report.refused, 0);
    assert_eq!(spaces(&t).len(), 1);
    // The other device goes on with it, and nobody links again.
    a.round(&mut t).await;
    assert_eq!(a.get("appearance.theme").as_deref(), Some("dark"));
    assert_eq!(a.get("list.order").as_deref(), Some("oldest"));
    // And the same recovery phrase opens it on a new one.
    space_sync::recover(
        &mut t,
        &recovery.phrase(),
        &c.store,
        c.secrets(),
        &c.me,
        Some(HOME),
    )
    .await
    .unwrap();
    assert_eq!(c.get("appearance.theme").as_deref(), Some("dark"));
}

#[tokio::test]
async fn two_devices_putting_the_space_back_at_once_lose_nothing() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    a.set("appearance.theme", "dark");
    b.set("list.order", "oldest");
    // Each finds the folder empty before the other wrote.
    let (mut one, mut two) = (Memory::new(), Memory::new());
    a.round(&mut one).await;
    b.round(&mut two).await;
    let old: Vec<String> = t.snapshot().into_iter().map(|(id, _)| id).collect();
    t.remove(&old).await.unwrap();
    for (_, note) in one.snapshot().into_iter().chain(two.snapshot()) {
        t.put(&note).await.unwrap();
    }
    a.round(&mut t).await;
    b.round(&mut t).await;
    a.round(&mut t).await;
    for d in [&a, &b] {
        assert_eq!(d.get("appearance.theme").as_deref(), Some("dark"));
        assert_eq!(d.get("list.order").as_deref(), Some("oldest"));
    }
    assert_eq!(spaces(&t).len(), 1);
}

#[tokio::test]
async fn an_emptied_folder_gets_nothing_from_a_device_without_a_copy() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    let mut local = b.store.lock().unwrap().space_local().unwrap();
    local.last_copy.clear();
    b.store.lock().unwrap().set_space_local(&local).unwrap();
    let all: Vec<String> = t.snapshot().into_iter().map(|(id, _)| id).collect();
    t.remove(&all).await.unwrap();
    let round = space_sync::round(&mut t, &b.store, b.secrets(), &b.me, Some(HOME)).await;
    assert!(matches!(round, Err(SyncError::NoSpace)), "{round:?}");
    assert!(t.snapshot().is_empty());
}
