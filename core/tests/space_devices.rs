//! Two and three devices sharing one sync space, in memory: no network.
//! Each device has its own store; the space's notes live in a shared
//! [Memory] transport, as they would in the mailbox's hidden folder.

use std::sync::Mutex;
use std::time::Duration;

use piuma_core::groups::AddressGroup;
use piuma_core::outbox::Outgoing;
use piuma_core::signature::Signature;
use piuma_core::smtp::{ready, Draft};
use piuma_core::space::{self, Device, Key, Note, Space};
use piuma_core::space_merge::{self, SCHEMA};
use piuma_core::space_sync::{self, Me, Memory, Report, Round, SyncError, Transport};
use piuma_core::{Account, AccountId, AccountKind, Security, Server, Store};

const HOME: &str = "matteo@posta.it";
const WORK: &str = "matteo@studio.it";

struct Dev {
    store: Mutex<Store>,
    me: Me,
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
                schema: piuma_core::space_merge::SCHEMA,
            },
            secret,
        },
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
        self.store
            .lock()
            .unwrap()
            .add_account(&account(email))
            .unwrap()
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

    /// The passwords this device has, by address.
    fn secrets(&self) -> Vec<(String, String)> {
        self.store
            .lock()
            .unwrap()
            .accounts()
            .unwrap()
            .into_iter()
            .map(|a| (a.email.clone(), format!("pw-{}", a.email)))
            .collect()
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
    let recovery = space_sync::create(&mut t, &a.store, a.secrets(), &a.me)
        .await
        .unwrap();
    for d in &devices[1..] {
        space_sync::recover(
            &mut t,
            &recovery.phrase(),
            &d.store,
            d.secrets(),
            &d.me,
            Some(HOME),
        )
        .await
        .unwrap();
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
    b.set("notify.mode", "people");
    a.note();
    b.note();
    a.round(&mut t).await;
    b.round(&mut t).await;
    a.round(&mut t).await;
    for d in [&a, &b] {
        assert_eq!(d.get("appearance.theme").as_deref(), Some("dark"));
        assert_eq!(d.get("notify.mode").as_deref(), Some("people"));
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
    b.set("notify.mode", "people");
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
    assert_eq!(a.get("notify.mode").as_deref(), Some("people"));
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
    b.set("notify.mode", "people");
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
    a.set(&format!("notify.loud.{}", w_a.0), "off");
    a.set(&format!("account.{}.sign_in_alert", w_a.0), "off");
    // What only this device did stays here.
    a.set(&format!("account.{}.junk", w_a.0), "Spam");
    a.set(&format!("rules.sorted.{}", w_a.0), "0");
    let (mut t, _) = space(&[&a, &b]).await;
    b.round(&mut t).await;
    assert_eq!(
        b.get(&format!("notify.loud.{}", w_b.0)).as_deref(),
        Some("off")
    );
    assert_eq!(
        b.get(&format!("account.{}.sign_in_alert", w_b.0))
            .as_deref(),
        Some("off")
    );
    let h_b = b.id(HOME).unwrap();
    assert_eq!(b.get(&format!("notify.loud.{}", h_b.0)), None);
    assert_eq!(b.get(&format!("account.{}.junk", w_b.0)), None);
    assert_eq!(b.get(&format!("rules.sorted.{}", w_b.0)), None);
    // In the space, by global id only.
    let s = space_sync::open(&mut t, &b.store, &b.me).await.unwrap();
    let keys: Vec<String> = s.content.tables["setting"]
        .values()
        .filter(|r| !r.del)
        .map(|r| r.v["key"].as_str().unwrap().to_owned())
        .collect();
    assert!(keys.contains(&format!("notify.loud.@{}", space_merge::account_id(WORK))));
    assert!(!keys.iter().any(|k| k.chars().any(|c| c.is_ascii_digit())
        && k.starts_with("notify.loud.")
        && !k.contains('@')));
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
    store
        .set_setting(
            "rules.not_now",
            &format!("{} a@b.c Clients\n99 d@e.f Travel", x.0),
        )
        .unwrap();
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
    assert_eq!(
        store.setting("rules.not_now").unwrap().as_deref(),
        Some("99 d@e.f Travel")
    );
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
    let recovery = space_sync::create(&mut t, &a.store, a.secrets(), &a.me)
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
        piuma_core::store::SecretIn::Account(id, pw) if *id == w && *pw == format!("pw-{WORK}")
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
    b.set("notify.mode", "people");
    b.round(&mut t).await;
    a.round(&mut t).await;
    for d in [&a, &b] {
        assert_eq!(d.get("appearance.theme").as_deref(), Some("dark"));
        assert_eq!(d.get("notify.mode").as_deref(), Some("people"));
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
    b.set("notify.mode", "people");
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
    assert_eq!(a.get("notify.mode").as_deref(), Some("people"));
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

#[tokio::test]
async fn a_label_removed_elsewhere_takes_its_rules_along() {
    use piuma_core::rules::{Action, Field, Op, Rule};
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
    }
    let label = a
        .store
        .lock()
        .unwrap()
        .add_label("Clients", "coral")
        .unwrap();
    let (mut t, _) = space(&[&a, &b]).await;
    // While A removes the label, B makes a rule that puts it on.
    a.store.lock().unwrap().remove_label(label.id).unwrap();
    a.round(&mut t).await;
    b.store
        .lock()
        .unwrap()
        .save_rule(&Rule {
            id: 0,
            account: None,
            field: Field::Sender,
            op: Op::Contains,
            value: "@acme.it".into(),
            action: Action::Label(label.keyword.clone()),
            enabled: true,
            last_run: None,
            matched: 0,
        })
        .unwrap();
    // B's rule goes with the label there; the removal reaches A next.
    b.round(&mut t).await;
    a.round(&mut t).await;
    b.round(&mut t).await;
    a.round(&mut t).await;
    for d in [&a, &b] {
        let s = d.store.lock().unwrap();
        assert!(s.labels().unwrap().is_empty());
        assert!(s.rules().unwrap().is_empty());
    }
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
    b.set("notify.mode", "people");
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
    let phrase = space_sync::create(&mut t, &a.store, a.secrets(), &a.me)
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
    space_sync::create(&mut t, &a.store, a.secrets(), &a.me)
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
    b.set("notify.mode", "people");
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

#[tokio::test]
async fn an_account_of_an_unknown_kind_and_its_password_are_carried_as_they_are() {
    const POP: &str = "teo@pop.example";
    let (a, b) = (dev("New"), dev("Old"));
    a.add(HOME);
    b.add(HOME);
    let (mut t, _) = space(&[&a, &b]).await;
    // A newer build added a POP3 account, with its password.
    let mut s = space_sync::open(&mut t, &a.store, &a.me).await.unwrap();
    let home = space_merge::account_id(HOME);
    let pop = space_merge::account_id(POP);
    let mut row = s.content.tables["account"][&home].clone();
    row.v.insert("email".into(), POP.into());
    row.v.insert("kind".into(), "pop3".into());
    row.s.t = space_merge::now_ms();
    s.content
        .tables
        .get_mut("account")
        .unwrap()
        .insert(pop.clone(), row.clone());
    let mut password = s.content.tables[space_merge::SECRETS][&home].clone();
    password.v.insert("value".into(), "pw-pop".into());
    password.s = row.s.clone();
    s.content
        .tables
        .get_mut(space_merge::SECRETS)
        .unwrap()
        .insert(pop.clone(), password.clone());
    s.content.generation += 1;
    replace(&mut t, &s, &a).await;

    // The older build changes something else and writes.
    tick().await;
    b.set("notify.mode", "people");
    b.note();
    assert!(b.round(&mut t).await.pushed);
    assert!(b.id(POP).is_none());
    let s = space_sync::open(&mut t, &a.store, &a.me).await.unwrap();
    assert_eq!(s.content.tables["account"][&pop], row);
    assert_eq!(s.content.tables[space_merge::SECRETS][&pop], password);
    // Settled: nothing more to write.
    assert!(!b.round(&mut t).await.pushed);
}

#[tokio::test]
async fn copies_of_one_generation_keep_the_newest_schema() {
    let (a, b, c) = (dev("Mac"), dev("Pixel"), dev("Old"));
    for d in [&a, &b, &c] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b, &c]).await;
    let s = space_sync::open(&mut t, &a.store, &a.me).await.unwrap();
    // Two copies of the same generation: the one a newer build wrote is
    // not the one on top (the higher signer wins the tie).
    let (newer, other) = if a.me.device.id < b.me.device.id {
        (&a, &b)
    } else {
        (&b, &a)
    };
    let mut ahead = s.clone();
    ahead.content.schema = SCHEMA + 1;
    ahead.content.generation += 1;
    let mut same = s;
    same.content.generation += 1;
    let ids: Vec<String> = spaces(&t).into_iter().map(|(id, _)| id).collect();
    t.put(&Note::Space(
        ahead.seal(&newer.me.device.id, &newer.me.secret),
    ))
    .await
    .unwrap();
    t.put(&Note::Space(
        same.seal(&other.me.device.id, &other.me.secret),
    ))
    .await
    .unwrap();
    t.remove(&ids).await.unwrap();

    // The older build reads, and writes nothing.
    c.set("notify.mode", "people");
    c.note();
    let before = t.snapshot().len();
    let r = c.round(&mut t).await;
    assert!(r.outdated && !r.pushed);
    assert_eq!(t.snapshot().len(), before);
}

const POP: &str = "teo@pop.example";

/// A newer build's change, written into the space as `by`: `email`'s
/// account turns into a POP3 one (design/proposals/pop3-accounts.md § 5),
/// with `password` in the space, or none. Returns the space as written.
async fn turn_into_pop3(t: &mut Memory, by: &Dev, email: &str, password: Option<&str>) -> Space {
    tick().await;
    let mut s = open(t, by).await;
    let gid = space_merge::account_id(email);
    let now = space_merge::now_ms();
    let row = s
        .content
        .tables
        .get_mut("account")
        .unwrap()
        .get_mut(&gid)
        .unwrap();
    row.v.insert("kind".into(), "pop3".into());
    row.v.insert("imap_host".into(), "pop.posta.example".into());
    row.s.t = now;
    let stamp = row.s.clone();
    let secrets = s
        .content
        .tables
        .entry(space_merge::SECRETS.into())
        .or_default();
    match password {
        Some(pw) => {
            let mut v = serde_json::Map::new();
            v.insert("for".into(), "account".into());
            v.insert("value".into(), pw.into());
            secrets.insert(
                gid,
                space_merge::Row {
                    s: stamp,
                    del: false,
                    v,
                },
            );
        }
        None => {
            secrets.remove(&gid);
        }
    }
    s.content.generation += 1;
    replace(t, &s, by).await;
    s
}

/// Every row of `before` is in `after` as it was.
fn untouched(before: &space_merge::Tables, after: &space_merge::Tables) {
    for (table, rows) in before {
        for (gid, row) in rows {
            assert_eq!(after[table].get(gid), Some(row), "{table}/{gid}");
        }
    }
}

/// `email`'s account added on `b`, with a row of every kind that points
/// at it: a signature (and a group using it), a rule, an alias, a
/// connected calendar, a setting.
fn with_its_rows(b: &Dev, email: &str) -> AccountId {
    use piuma_core::rules::{Action, Field, Op, Rule};
    let p = b.add(email);
    {
        let mut s = b.store.lock().unwrap();
        let sig = s
            .save_signature(&Signature {
                account: p,
                label: "Home".into(),
                name: "Teo".into(),
                ..Signature::default()
            })
            .unwrap();
        s.save_address_group(&AddressGroup {
            name: "Family".into(),
            color: "#E0782F".into(),
            signature: Some(sig),
            addresses: vec![piuma_core::groups::GroupAddress {
                account: p,
                email: email.into(),
            }],
            ..AddressGroup::default()
        })
        .unwrap();
        s.save_rule(&Rule {
            id: 0,
            account: Some(p),
            field: Field::Sender,
            op: Op::Contains,
            value: "@club.example".into(),
            action: Action::MoveTo("Club".into()),
            enabled: true,
            last_run: None,
            matched: 0,
        })
        .unwrap();
        s.add_alias(p, "casa@pop.example").unwrap();
        s.add_calendar_source(
            "caldav",
            "Family",
            "https://dav.example.com/",
            email,
            Some(p),
        )
        .unwrap();
        s.set_setting(&format!("notify.loud.{}", p.0), "off")
            .unwrap();
    }
    p
}

/// An account a newer build turned into POP3, removed on an older build
/// that still has it as IMAP: nothing of it goes from the space, neither
/// its rows (signature, rule, alias, group address, setting) nor the
/// links to them (a group's signature, a calendar's account), however far
/// down; and the older build then settles.
#[tokio::test]
async fn removing_an_account_a_newer_build_turned_into_pop3_removes_nothing_of_it() {
    let (a, b) = (dev("New"), dev("Old"));
    a.add(HOME);
    b.add(HOME);
    let p = with_its_rows(&b, POP);
    let (mut t, _) = space(&[&b, &a]).await;
    let before = turn_into_pop3(&mut t, &a, POP, Some("pw-pop3"))
        .await
        .content
        .tables;
    for table in [
        "signature",
        "address_group",
        "group_address",
        "account_alias",
        "rule",
        "calendar_source",
    ] {
        assert!(before.get(table).is_some_and(|t| !t.is_empty()), "{table}");
    }
    // The older build takes it in: its own account stays as it was.
    b.round(&mut t).await;
    assert_eq!(b.id(POP), Some(p));
    // The person removes it there, and changes something else.
    b.store.lock().unwrap().remove_account(p).unwrap();
    b.set("notify.mode", "people");
    b.note();
    assert!(b.round(&mut t).await.pushed);
    let after = open(&mut t, &a).await.content.tables;
    untouched(&before, &after);
    assert!(after["setting"]
        .values()
        .any(|r| r.v["key"] == "notify.mode" && !r.del));
    // Settled: nothing taken in again, nothing written.
    let r = b.round(&mut t).await;
    assert!(!r.applied.took);
    assert!(!r.pushed);
    untouched(&before, &open(&mut t, &a).await.content.tables);
}

/// A device joining with an account the space has as POP3 (and no
/// password for: a newer build may keep it elsewhere) writes neither its
/// own IMAP account nor its password over it.
#[tokio::test]
async fn a_device_joining_with_an_account_the_space_has_as_pop3_writes_nothing_over_it() {
    let (a, b) = (dev("New"), dev("Old"));
    a.add(HOME);
    a.add(POP);
    let (mut t, recovery) = space(&[&a]).await;
    let before = turn_into_pop3(&mut t, &a, POP, None).await.content.tables;
    b.add(HOME);
    b.add(POP);
    space_sync::recover(
        &mut t,
        &recovery.phrase(),
        &b.store,
        b.secrets(),
        &b.me,
        Some(HOME),
    )
    .await
    .unwrap();
    b.round(&mut t).await;
    b.round(&mut t).await;
    let after = open(&mut t, &a).await.content.tables;
    let pop = space_merge::account_id(POP);
    assert_eq!(after["account"][&pop], before["account"][&pop]);
    assert!(!after[space_merge::SECRETS].contains_key(&pop));
}

/// An older build that changed an account's password and server, or
/// removed another, before it saw a newer build turn them into POP3:
/// neither the change nor the removal is written over them.
#[tokio::test]
async fn an_older_build_s_changes_are_not_written_over_an_account_turned_into_pop3() {
    const GONE: &str = "old@pop.example";
    let (a, b) = (dev("New"), dev("Old"));
    for d in [&a, &b] {
        d.add(HOME);
        d.add(POP);
        d.add(GONE);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    turn_into_pop3(&mut t, &a, POP, Some("pw-pop3")).await;
    let before = turn_into_pop3(&mut t, &a, GONE, Some("pw-gone"))
        .await
        .content
        .tables;
    // B, not knowing yet, changes POP's server and password and removes
    // GONE, and syncs before the change is noted.
    tick().await;
    let (pop, gone) = (b.id(POP).unwrap(), b.id(GONE).unwrap());
    {
        let s = b.store.lock().unwrap();
        let mut acc = s.account(pop).unwrap().unwrap();
        if let AccountKind::Imap { imap, .. } = &mut acc.kind {
            imap.host = "imap2.posta.example".into();
        }
        s.update_account(&acc).unwrap();
        s.remove_account(gone).unwrap();
    }
    let secrets = vec![
        (HOME.to_owned(), format!("pw-{HOME}")),
        (POP.to_owned(), "new-imap-pw".to_owned()),
    ];
    let r = space_sync::round(&mut t, &b.store, secrets.clone(), &b.me, Some(HOME))
        .await
        .unwrap();
    assert!(matches!(r, Round::Done(_)));
    space_sync::round(&mut t, &b.store, secrets, &b.me, Some(HOME))
        .await
        .unwrap();
    untouched(&before, &open(&mut t, &a).await.content.tables);
}

/// Away past the horizon, a device takes an account's removal elsewhere
/// without stamping a new removal of its password: one written again
/// meanwhile (the account added back) stays.
#[tokio::test]
async fn a_device_away_past_the_horizon_removes_no_password_written_again() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
        d.add(WORK);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    // B goes away. A removes WORK; long after, the tombstones are dropped.
    let w = a.id(WORK).unwrap();
    a.store.lock().unwrap().remove_account(w).unwrap();
    a.note();
    a.round(&mut t).await;
    let mut s = open(&mut t, &a).await;
    for table in s.content.tables.values_mut() {
        table.retain(|_, r| !r.del);
    }
    s.content.horizon = space_merge::now_ms();
    s.content.generation += 1;
    replace(&mut t, &s, &a).await;
    // A adds it back, not synced yet; then B comes back and writes.
    tick().await;
    a.add(WORK);
    a.note();
    tick().await;
    b.set("notify.mode", "people");
    b.note();
    b.round(&mut t).await;
    a.round(&mut t).await;
    let s = open(&mut t, &a).await;
    let pw = &s.content.tables[space_merge::SECRETS][&space_merge::account_id(WORK)];
    assert!(!pw.del);
    assert_eq!(pw.v["value"], format!("pw-{WORK}"));
}

/// A rule the space has for an account this device doesn't (removed
/// meanwhile): not taken in, and the device's own version of it is not
/// written back over it either.
#[tokio::test]
async fn a_rule_for_an_account_that_is_not_here_is_not_written_back() {
    use piuma_core::rules::{Action, Field, Op, Rule};
    let (a, b) = (dev("Mac"), dev("Pixel"));
    let h = a.add(HOME);
    b.add(HOME);
    a.store
        .lock()
        .unwrap()
        .save_rule(&Rule {
            id: 0,
            account: Some(h),
            field: Field::Sender,
            op: Op::Contains,
            value: "@club.example".into(),
            action: Action::MarkRead,
            enabled: true,
            last_run: None,
            matched: 0,
        })
        .unwrap();
    let (mut t, _) = space(&[&a, &b]).await;
    assert_eq!(b.store.lock().unwrap().rules().unwrap().len(), 1);
    // The space's rule now names an account nobody has any more.
    tick().await;
    let mut s = open(&mut t, &a).await;
    let rule = s
        .content
        .tables
        .get_mut("rule")
        .unwrap()
        .values_mut()
        .next()
        .unwrap();
    rule.v.insert(
        "account".into(),
        space_merge::account_id("gone@posta.example").into(),
    );
    rule.s.t = space_merge::now_ms();
    s.content.generation += 1;
    replace(&mut t, &s, &a).await;
    let before = s.content.tables["rule"].clone();
    b.round(&mut t).await;
    tick().await;
    b.set("notify.mode", "people");
    b.note();
    b.round(&mut t).await;
    b.round(&mut t).await;
    assert_eq!(open(&mut t, &a).await.content.tables["rule"], before);
}

/// An older build that keeps an account a newer build turned into POP3
/// settles: rounds after it took the change in neither put anything in
/// again (a group two links away from the account included) nor write.
#[tokio::test]
async fn an_account_turned_into_pop3_settles_on_an_older_build() {
    let (a, b) = (dev("New"), dev("Old"));
    a.add(HOME);
    b.add(HOME);
    with_its_rows(&b, POP);
    let (mut t, _) = space(&[&b, &a]).await;
    let before = turn_into_pop3(&mut t, &a, POP, Some("pw-pop3"))
        .await
        .content
        .tables;
    b.round(&mut t).await;
    for _ in 0..4 {
        let r = b.round(&mut t).await;
        assert!(!r.applied.took);
        assert!(!r.pushed);
    }
    untouched(&before, &open(&mut t, &a).await.content.tables);
}

/// One round on `d`, its keychain holding `secrets`.
async fn round_with(t: &mut Memory, d: &Dev, secrets: &[(String, String)]) -> Report {
    match space_sync::round(t, &d.store, secrets.to_vec(), &d.me, Some(HOME))
        .await
        .unwrap()
    {
        Round::Done(r) => *r,
        other => panic!("expected a round, got {other:?}"),
    }
}

/// `old` updated to a build that reads POP3 accounts: `email`'s account, as
/// the space has it (written by `by`) and as `old` last merged it, becomes
/// of a kind it reads. This build reads only IMAP and JMAP, so "imap"
/// stands in for "pop3"; nothing else changes, stamps included.
async fn update_to_read(t: &mut Memory, by: &Dev, old: &Dev, email: &str) {
    let gid = space_merge::account_id(email);
    let mut s = open(t, by).await;
    let row = s.content.tables.get_mut("account").unwrap();
    row.get_mut(&gid)
        .unwrap()
        .v
        .insert("kind".into(), "imap".into());
    s.content.generation += 1;
    replace(t, &s, by).await;
    let store = old.store.lock().unwrap();
    let mut local = store.space_local().unwrap();
    local
        .doc
        .get_mut("account")
        .unwrap()
        .get_mut(&gid)
        .unwrap()
        .v
        .insert("kind".into(), "imap".into());
    assert_eq!(
        local.doc["account"][&gid],
        s.content.tables["account"][&gid]
    );
    store.set_space_local(&local).unwrap();
}

/// An older build that had an account (and a connected calendar of it) as
/// IMAP, with their passwords, when a newer build turned it into POP3 with
/// another password (`password`, or none) and changed the calendar's: once
/// updated, it takes the space's passwords in, and never writes its old
/// ones over them.
async fn an_updated_build_keeps_the_passwords_of_an_account_turned_into_pop3(
    password: Option<&str>,
) {
    use piuma_core::store::SecretIn;
    let (a, b) = (dev("New"), dev("Old"));
    a.add(HOME);
    b.add(HOME);
    let p = with_its_rows(&b, POP);
    let cal = b.store.lock().unwrap().calendar_sources().unwrap()[0].id;
    // B's keychain: the IMAP password of POP and the calendar's.
    let mut keychain = b.secrets();
    keychain.push((format!("secret:calendar-{cal}"), "old-cal-pw".into()));
    let (mut t, _) = space(&[&b, &a]).await;
    round_with(&mut t, &b, &keychain).await;
    let pop = space_merge::account_id(POP);
    let s = open(&mut t, &a).await;
    let cal_gid = s.content.tables["calendar_source"]
        .iter()
        .find(|(_, r)| r.v["account"] == pop.as_str())
        .unwrap()
        .0
        .clone();
    assert_eq!(
        s.content.tables[space_merge::SECRETS][&cal_gid].v["value"],
        "old-cal-pw"
    );
    assert_eq!(
        s.content.tables[space_merge::SECRETS][&pop].v["value"],
        format!("pw-{POP}")
    );

    // A newer build turns POP into POP3 and changes the calendar's password
    // (and, without a POP3 password, removes the old one).
    turn_into_pop3(&mut t, &a, POP, password).await;
    tick().await;
    let mut s = open(&mut t, &a).await;
    let now = space_merge::now_ms();
    let secrets = s.content.tables.get_mut(space_merge::SECRETS).unwrap();
    let c = secrets.get_mut(&cal_gid).unwrap();
    c.v.insert("value".into(), "new-cal-pw".into());
    c.s.t = now;
    if password.is_none() {
        let s = c.s.clone();
        secrets.insert(pop.clone(), space_merge::Row::tombstone(s));
    }
    s.content.generation += 1;
    replace(&mut t, &s, &a).await;

    // B, not updated yet, leaves it all as it is.
    round_with(&mut t, &b, &keychain).await;
    untouched(&s.content.tables, &open(&mut t, &a).await.content.tables);

    // B updated: it takes the account, the calendar and their passwords in,
    // writing none of its own over them.
    update_to_read(&mut t, &a, &b, POP).await;
    let before = open(&mut t, &a).await.content.tables;
    let r = round_with(&mut t, &b, &keychain).await;
    let after = open(&mut t, &a).await.content.tables;
    untouched(&before, &after);
    let acc = b.store.lock().unwrap().account(p).unwrap().unwrap();
    match acc.kind {
        AccountKind::Imap { imap, .. } => assert_eq!(imap.host, "pop.posta.example"),
        other => panic!("{other:?}"),
    }
    assert!(r
        .applied
        .secrets
        .iter()
        .any(|s| matches!(s, SecretIn::Calendar(id, v) if *id == cal && v == "new-cal-pw")));
    let to_keychain: Vec<&String> = r
        .applied
        .secrets
        .iter()
        .filter_map(|s| match s {
            SecretIn::Account(id, v) if *id == p => Some(v),
            _ => None,
        })
        .collect();
    match password {
        Some(pw) => assert_eq!(to_keychain, [pw]),
        None => assert!(to_keychain.is_empty()),
    }
    if let Some(pw) = password {
        // The keychain takes them: settled.
        let keychain = vec![
            (HOME.to_owned(), format!("pw-{HOME}")),
            (POP.to_owned(), pw.to_owned()),
            (format!("secret:calendar-{cal}"), "new-cal-pw".to_owned()),
        ];
        let r = round_with(&mut t, &b, &keychain).await;
        assert!(!r.applied.took);
        untouched(&after, &open(&mut t, &a).await.content.tables);
    }
}

#[tokio::test]
async fn an_updated_build_keeps_the_new_password_of_an_account_turned_into_pop3() {
    an_updated_build_keeps_the_passwords_of_an_account_turned_into_pop3(Some("new-pop3-pw")).await;
}

#[tokio::test]
async fn an_updated_build_writes_no_old_password_over_a_pop3_account_without_one() {
    an_updated_build_keeps_the_passwords_of_an_account_turned_into_pop3(None).await;
}

/// An older build with rows that point at an account a newer build turned
/// into POP3 (a group through its signature, a rule, a connected calendar):
/// pointed elsewhere (`removed` false) or removed by the newer build, they
/// change (or go) here too, and the older build then settles.
async fn rows_a_newer_build_takes_from_a_pop3_account_follow_on_an_older_build(removed: bool) {
    let (a, b) = (dev("New"), dev("Old"));
    a.add(HOME);
    let h = b.add(HOME);
    with_its_rows(&b, POP);
    let sig_home = b
        .store
        .lock()
        .unwrap()
        .save_signature(&Signature {
            account: h,
            label: "Work".into(),
            name: "Teo".into(),
            ..Signature::default()
        })
        .unwrap();
    let (mut t, _) = space(&[&b, &a]).await;
    turn_into_pop3(&mut t, &a, POP, Some("pw-pop3")).await;
    b.round(&mut t).await;
    assert_eq!(b.store.lock().unwrap().address_groups().unwrap().len(), 1);

    tick().await;
    let mut s = open(&mut t, &a).await;
    let now = space_merge::now_ms();
    let home = space_merge::account_id(HOME);
    let sig_home_gid = s.content.tables["signature"]
        .iter()
        .find(|(_, r)| r.v["account"] == home.as_str())
        .unwrap()
        .0
        .clone();
    let groups: Vec<String> = s.content.tables["address_group"].keys().cloned().collect();
    for (table, col, to) in [
        ("address_group", "signature", &sig_home_gid),
        ("rule", "account", &home),
        ("calendar_source", "account", &home),
    ] {
        for row in s.content.tables.get_mut(table).unwrap().values_mut() {
            let mut stamp = row.s.clone();
            stamp.t = now;
            if removed {
                *row = space_merge::Row::tombstone(stamp);
            } else {
                row.v.insert(col.into(), to.as_str().into());
                row.s = stamp;
            }
        }
    }
    if removed {
        // A group's addresses go with it.
        for row in s
            .content
            .tables
            .get_mut("group_address")
            .unwrap()
            .values_mut()
        {
            let grp = row.v.get("grp").and_then(|g| g.as_str());
            if !row.del && groups.iter().any(|g| grp == Some(g.as_str())) {
                let mut stamp = row.s.clone();
                stamp.t = now;
                *row = space_merge::Row::tombstone(stamp);
            }
        }
    }
    s.content.generation += 1;
    replace(&mut t, &s, &a).await;

    let r = b.round(&mut t).await;
    assert!(r.applied.took);
    {
        let store = b.store.lock().unwrap();
        let groups = store.address_groups().unwrap();
        let rules = store.rules().unwrap();
        let calendars = store.calendar_sources().unwrap();
        if removed {
            assert!(groups.is_empty());
            assert!(rules.is_empty());
            assert!(calendars.is_empty());
        } else {
            assert_eq!(groups[0].signature, Some(sig_home));
            assert_eq!(rules[0].account, Some(h));
            assert_eq!(calendars[0].account, Some(h));
        }
    }
    // Settled, and the space as the newer build left it.
    let before = open(&mut t, &a).await.content.tables;
    for _ in 0..2 {
        let r = b.round(&mut t).await;
        assert!(!r.applied.took);
        assert!(!r.pushed);
    }
    untouched(&before, &open(&mut t, &a).await.content.tables);
}

#[tokio::test]
async fn rows_a_newer_build_points_away_from_a_pop3_account_follow_on_an_older_build() {
    rows_a_newer_build_takes_from_a_pop3_account_follow_on_an_older_build(false).await;
}

#[tokio::test]
async fn rows_a_newer_build_removes_from_a_pop3_account_go_on_an_older_build() {
    rows_a_newer_build_takes_from_a_pop3_account_follow_on_an_older_build(true).await;
}

/// A newer build adds an account as POP3; an older build, offline, adds the
/// same address as IMAP later, notes it, then edits it (name and password)
/// and syncs before noting again: its account wins and keeps its edits.
#[tokio::test]
async fn an_account_added_later_on_an_older_build_keeps_its_edits_over_pop3() {
    let (a, b) = (dev("New"), dev("Old"));
    a.add(HOME);
    b.add(HOME);
    let (mut t, _) = space(&[&a, &b]).await;
    // The newer build adds POP as POP3.
    let mut s = open(&mut t, &a).await;
    let home = space_merge::account_id(HOME);
    let pop = space_merge::account_id(POP);
    let mut row = s.content.tables["account"][&home].clone();
    row.v.insert("email".into(), POP.into());
    row.v.insert("kind".into(), "pop3".into());
    row.s.t = space_merge::now_ms();
    s.content
        .tables
        .get_mut("account")
        .unwrap()
        .insert(pop.clone(), row);
    s.content.generation += 1;
    replace(&mut t, &s, &a).await;
    // B, offline, adds it as IMAP, notes it, then edits it.
    tick().await;
    let p = b.add(POP);
    b.note();
    tick().await;
    {
        let s = b.store.lock().unwrap();
        let mut acc = s.account(p).unwrap().unwrap();
        acc.name = "New".into();
        s.update_account(&acc).unwrap();
    }
    let keychain = vec![
        (HOME.to_owned(), format!("pw-{HOME}")),
        (POP.to_owned(), "pw2".to_owned()),
    ];
    let r = round_with(&mut t, &b, &keychain).await;
    assert_eq!(
        b.store.lock().unwrap().account(p).unwrap().unwrap().name,
        "New"
    );
    assert!(!r
        .applied
        .secrets
        .iter()
        .any(|s| matches!(s, piuma_core::store::SecretIn::Account(id, _) if *id == p)));
    let s = open(&mut t, &a).await;
    assert_eq!(s.content.tables["account"][&pop].v["name"], "New");
    assert_eq!(s.content.tables["account"][&pop].v["kind"], "imap");
    assert_eq!(
        s.content.tables[space_merge::SECRETS][&pop].v["value"],
        "pw2"
    );
}

/// A newer build turns an account into POP3; an older build, offline,
/// removes it, notes it, adds it back as IMAP and syncs before noting
/// again: the account added back stays.
#[tokio::test]
async fn an_account_removed_and_added_back_on_an_older_build_stays() {
    let (a, b) = (dev("New"), dev("Old"));
    for d in [&a, &b] {
        d.add(HOME);
        d.add(POP);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    turn_into_pop3(&mut t, &a, POP, Some("pw-pop3")).await;
    tick().await;
    let p = b.id(POP).unwrap();
    b.store.lock().unwrap().remove_account(p).unwrap();
    b.note();
    tick().await;
    b.add(POP);
    b.round(&mut t).await;
    assert!(b.id(POP).is_some());
    let s = open(&mut t, &a).await;
    let row = &s.content.tables["account"][&space_merge::account_id(POP)];
    assert!(!row.del);
    assert_eq!(row.v["kind"], "imap");
}
