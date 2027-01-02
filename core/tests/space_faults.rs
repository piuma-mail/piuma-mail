//! Rounds of the sync space that go wrong halfway: a folder that won't
//! delete, an answer that got lost, a round still waiting for the server
//! while the device is linked again, names the database refuses, and
//! columns an update added.

use std::sync::Arc;

use piuma_core::space::Note;
use piuma_core::space_log::Op;
use piuma_core::space_merge;
use piuma_core::space_sync::{self, Memory, Round, SyncError, Transport};
use piuma_core::StoreError;

#[path = "support/space.rs"]
mod devices;

use devices::*;

async fn linked(names: &[&str]) -> (Vec<Dev>, Memory) {
    let devices: Vec<Dev> = names.iter().map(|n| dev(n)).collect();
    for d in &devices {
        d.add(HOME);
        d.add(WORK);
    }
    let (t, _) = space(&devices.iter().collect::<Vec<_>>()).await;
    (devices, t)
}

#[tokio::test]
async fn an_unlink_whose_answer_was_lost_still_asks_for_the_passwords() {
    for loses_answer in [true, false] {
        let (d, mut t) = linked(&["Mac", "Pixel", "iPad"]).await;
        let (a, b, c) = (&d[0], &d[1], &d[2]);
        let id = &b.me.device.id;
        if loses_answer {
            let mut t = LosesAnswer(t.clone());
            space_sync::unlink(&mut t, &a.store, id, &a.me)
                .await
                .unwrap_err();
        } else {
            // Written, with the old copies still there: that is an unlink,
            // and its phrase is shown.
            let mut t = KeepsAll(t.clone());
            let done = space_sync::unlink(&mut t, &a.store, id, &a.me)
                .await
                .unwrap();
            assert!(!done.exposed.is_empty());
        }
        a.note();
        assert_eq!(a.round(&mut t).await.refused, 0);
        let s = space_sync::state(&a.store).unwrap();
        assert_eq!(s.exposed, [HOME, WORK]);
        assert_eq!(s.exposed_device, "Pixel");
        assert_eq!(s.recovery_changed, loses_answer);
        // The removal is this device's own: it stands by it.
        let removal = s
            .trust
            .log
            .iter()
            .find(|e| matches!(&e.op, Op::Remove { device } if device == id))
            .unwrap();
        assert!(s.trust.own.contains(&removal.id()));
        // The others go on, and aren't asked.
        assert_eq!(c.round(&mut t).await.refused, 0);
        assert!(space_sync::state(&c.store).unwrap().exposed.is_empty());
        // Once the person is done with both, they don't come back.
        space_sync::exposed_done(&a.store).unwrap();
        space_sync::recovery_seen(&a.store).unwrap();
        a.round(&mut t).await;
        let s = space_sync::state(&a.store).unwrap();
        assert!(s.exposed.is_empty() && !s.recovery_changed);
        assert_eq!(spaces(&t).len(), 1);
    }
}

#[tokio::test]
async fn a_folder_that_deletes_nothing_does_not_fill_up() {
    let (d, t) = linked(&["Mac", "Pixel"]).await;
    d[0].set("appearance.theme", "dark");
    for _ in 0..5 {
        for d in &d {
            d.note();
            let mut t = KeepsAll(t.clone());
            let r = space_sync::round(&mut t, &d.store, d.secrets(), &d.me, Some(HOME))
                .await
                .unwrap();
            let Round::Done(r) = r else {
                panic!("expected a round")
            };
            assert_eq!(r.refused, 0);
        }
    }
    assert_eq!(d[1].get("appearance.theme").as_deref(), Some("dark"));
    assert!(spaces(&t).len() <= 3, "{} copies", spaces(&t).len());
    // It deletes again: one copy is left, with nothing else to write.
    let mut t = t;
    assert!(!d[0].round(&mut t).await.pushed);
    assert_eq!(spaces(&t).len(), 1);
    assert_eq!(d[1].round(&mut t).await.refused, 0);
}

fn labels(d: &Dev) -> Vec<(String, String)> {
    let mut out: Vec<_> = d
        .store
        .lock()
        .unwrap()
        .labels()
        .unwrap()
        .into_iter()
        .map(|l| (l.keyword, l.name))
        .collect();
    out.sort();
    out
}

fn rename_label(d: &Dev, keyword: &str, name: &str) {
    let s = d.store.lock().unwrap();
    let l = s.labels().unwrap();
    let l = l.iter().find(|l| l.keyword == keyword).unwrap();
    s.update_label(l.id, name, &l.color).unwrap();
}

fn add_label(d: &Dev, name: &str) -> String {
    d.store.lock().unwrap().add_label(name, "").unwrap().keyword
}

/// Three turns, then nothing more to write.
async fn quiet(t: &mut Memory, devices: &[Dev]) {
    for _ in 0..3 {
        for d in devices {
            d.note();
            d.round(t).await;
        }
    }
    for d in devices {
        d.note();
        assert!(!d.round(t).await.pushed);
    }
}

fn named(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut out: Vec<_> = pairs
        .iter()
        .map(|(k, n)| ((*k).to_owned(), (*n).to_owned()))
        .collect();
    out.sort();
    out
}

#[tokio::test]
async fn renaming_a_label_and_reusing_its_name_stays() {
    let (d, mut t) = linked(&["Mac", "Pixel"]).await;
    let first = add_label(&d[0], "Work");
    quiet(&mut t, &d).await;
    rename_label(&d[0], &first, "Work old");
    let second = add_label(&d[0], "Work");
    assert_ne!(first, second);
    quiet(&mut t, &d).await;
    for d in &d {
        assert_eq!(labels(d), named(&[(&first, "Work old"), (&second, "Work")]));
    }
}

#[tokio::test]
async fn swapping_two_label_names_stays() {
    let (d, mut t) = linked(&["Mac", "Pixel"]).await;
    let (x, y) = (add_label(&d[0], "Home"), add_label(&d[0], "Work"));
    quiet(&mut t, &d).await;
    rename_label(&d[0], &x, "Swapping");
    rename_label(&d[0], &y, "Home");
    rename_label(&d[0], &x, "Work");
    quiet(&mut t, &d).await;
    for d in &d {
        assert_eq!(labels(d), named(&[(&x, "Work"), (&y, "Home")]));
    }
}

/// Two labels that came to the same name on two devices: both stay, told
/// apart here only, the same way everywhere, until one is renamed.
#[tokio::test]
async fn two_labels_with_one_name_are_told_apart_without_rewriting() {
    let (d, mut t) = linked(&["Mac", "Pixel"]).await;
    let (x, y) = (add_label(&d[0], "Home"), add_label(&d[0], "Travel"));
    quiet(&mut t, &d).await;
    rename_label(&d[0], &x, "Work");
    rename_label(&d[1], &y, "work");
    quiet(&mut t, &d).await;
    let seen = labels(&d[0]);
    assert_eq!(seen, labels(&d[1]));
    let mut names: Vec<String> = seen.iter().map(|l| l.1.to_lowercase()).collect();
    names.sort();
    assert_eq!(names, ["work", "work (2)"]);
    // With nothing new, a round has nothing to show again.
    for d in &d {
        assert!(!d.round(&mut t).await.applied.took);
    }
    // A new color on the one told apart doesn't carry the name made up.
    let (other, _) = seen.iter().find(|l| l.1.ends_with("(2)")).unwrap();
    let plain = if *other == x { &y } else { &x };
    {
        let s = d[0].store.lock().unwrap();
        let l = s.labels().unwrap();
        let l = l.iter().find(|l| l.keyword == *other).unwrap();
        s.update_label(l.id, &l.name, "violet").unwrap();
    }
    quiet(&mut t, &d).await;
    rename_label(&d[1], plain, "Projects");
    quiet(&mut t, &d).await;
    for d in &d {
        let l = d.store.lock().unwrap().labels().unwrap();
        let l = l.iter().find(|l| l.keyword == *other).unwrap();
        assert_eq!(
            (l.name.to_lowercase().as_str(), l.color.as_str()),
            ("work", "violet")
        );
    }
}

/// A column an update adds starts at its default here, while the space
/// has had a value for it from a device updated before.
#[tokio::test]
async fn a_column_an_update_added_takes_the_space_s_value() {
    let (d, mut t) = linked(&["Mac", "Pixel"]).await;
    let set = |d: &Dev, name: &str| {
        let s = d.store.lock().unwrap();
        let mut a = s.accounts().unwrap().remove(0);
        a.sender_name = name.into();
        s.update_account(&a).unwrap();
    };
    let get = |d: &Dev| {
        let a = d.store.lock().unwrap().accounts().unwrap().remove(0);
        a.sender_name
    };
    set(&d[0], "Studio");
    quiet(&mut t, &d).await;
    // B before the update didn't have the column: now it does, empty.
    set(&d[1], "");
    {
        let s = d[1].store.lock().unwrap();
        let mut local = s.space_local().unwrap();
        local
            .columns
            .get_mut("account")
            .unwrap()
            .retain(|c| c != "sender_name");
        s.set_space_local(&local).unwrap();
    }
    d[1].note();
    d[1].note();
    quiet(&mut t, &d).await;
    for d in &d {
        assert_eq!(get(d), "Studio");
    }
}

/// A folder whose answer is held back until told.
struct Slow {
    folder: Memory,
    asked: Arc<tokio::sync::Notify>,
    answer: Arc<tokio::sync::Notify>,
}

impl Transport for Slow {
    async fn notes(&mut self) -> space_sync::Result<Vec<(String, Note)>> {
        let notes = self.folder.notes().await;
        self.asked.notify_one();
        self.answer.notified().await;
        notes
    }

    async fn put(&mut self, n: &Note) -> space_sync::Result<()> {
        self.folder.put(n).await
    }

    async fn remove(&mut self, ids: &[String]) -> space_sync::Result<()> {
        self.folder.remove(ids).await
    }
}

#[tokio::test]
async fn a_round_still_waiting_does_not_undo_linking_again() {
    let (d, mut t) = linked(&["Mac", "Pixel"]).await;
    let (a, b) = (&d[0], &d[1]);
    template(a, "Offer");
    template(a, "Thanks");
    quiet(&mut t, &d).await;
    let phrase = space_sync::unlink(&mut t, &a.store, &b.me.device.id, &a.me)
        .await
        .unwrap()
        .recovery;
    let (asked, answer) = (Arc::default(), Arc::default());
    let mut slow = Slow {
        folder: t.clone(),
        asked: Arc::clone(&asked),
        answer: Arc::clone(&answer),
    };
    let round = space_sync::round(&mut slow, &b.store, b.secrets(), &b.me, Some(HOME));
    let mut folder = t.clone();
    let link = async {
        asked.notified().await;
        let r = space_sync::recover(
            &mut folder,
            &phrase.phrase(),
            &b.store,
            b.secrets(),
            &b.me,
            Some(HOME),
        )
        .await
        .unwrap();
        b.apply_secrets(&r.applied.secrets);
        answer.notify_one();
    };
    let _ = tokio::join!(round, link);
    let s = space_sync::state(&b.store).unwrap();
    assert!(s.unlinked.is_empty());
    assert!(s.trust.state().members.contains_key(&b.me.device.id));
    quiet(&mut t, &d).await;
    for d in &d {
        assert_eq!(templates(d), ["Offer", "Thanks"]);
    }
}

#[tokio::test]
async fn writes_that_fail_do_not_grow_the_log() {
    let (d, mut t) = linked(&["Mac", "Pixel"]).await;
    space_sync::leave(&mut t, &d[1].store, &d[1].me)
        .await
        .unwrap();
    let a = &d[0];
    let before = space_sync::state(&a.store).unwrap().trust.log.len();
    for _ in 0..10 {
        let mut t = Broken(t.clone());
        space_sync::round(&mut t, &a.store, a.secrets(), &a.me, Some(HOME))
            .await
            .unwrap_err();
    }
    // The other device's leaving, and at most one new phrase.
    let s = space_sync::state(&a.store).unwrap();
    assert!(s.trust.log.len() <= before + 2, "{}", s.trust.log.len());
    assert!(!s.recovery_changed);
    a.round(&mut t).await;
    let s = space_sync::state(&a.store).unwrap();
    assert!(s.recovery_changed);
    assert_eq!(s.exposed_device, "Pixel");
}

/// A horizon in the future, from a device whose clock was years ahead,
/// must not make every row missing from a copy one removed elsewhere.
#[tokio::test]
async fn a_horizon_in_the_future_removes_nothing() {
    let (d, mut t) = linked(&["Mac", "Pixel"]).await;
    let (a, b) = (&d[0], &d[1]);
    template(a, "Offer");
    let before = t.snapshot();
    a.note();
    a.round(&mut t).await;
    // B, still on the older copy, takes its place, with that horizon.
    let mut stale = Memory::new();
    for (_, n) in &before {
        stale.put(n).await.unwrap();
    }
    let mut s = space_sync::open(&mut stale, &b.store, &b.me).await.unwrap();
    s.content.horizon = space_merge::now_ms() + 365 * 86_400 * 1000;
    s.content.generation += 1;
    replace(&mut t, &s, b).await;
    tick().await;
    quiet(&mut t, &d).await;
    for d in &d {
        assert_eq!(templates(d), ["Offer"]);
    }
}

/// "Remove here" never takes mail that hasn't gone: it is refused, and the
/// account keeps waiting for the person.
#[tokio::test]
async fn a_held_account_with_unsent_mail_is_not_confirmed() {
    let (d, mut t) = linked(&["Mac", "Pixel"]).await;
    let (a, b) = (&d[0], &d[1]);
    let w = b.id(WORK).unwrap();
    let mail = queue(b, WORK);
    a.remove(a.id(WORK).unwrap());
    a.note();
    a.round(&mut t).await;
    assert_eq!(b.round(&mut t).await.applied.held.len(), 1);
    let refused = space_sync::confirm_removal(&b.store, w).unwrap_err();
    assert!(matches!(
        refused,
        SyncError::Store(StoreError::Unsent {
            outbox: 1,
            drafts: 0
        })
    ));
    let r = b.round(&mut t).await;
    assert_eq!(r.applied.held.len(), 1);
    assert!(r.applied.remove.is_empty());
    // Deleted by the person: now it goes.
    b.store.lock().unwrap().take_outgoing(mail).unwrap();
    space_sync::confirm_removal(&b.store, w).unwrap();
    b.round(&mut t).await;
    assert!(b.id(WORK).is_none());
}

/// A folder that takes its time writing: `meanwhile` happens first.
struct Busy<'a>(Memory, &'a (dyn Fn() + Sync));

impl Transport for Busy<'_> {
    async fn notes(&mut self) -> space_sync::Result<Vec<(String, Note)>> {
        self.0.notes().await
    }

    async fn put(&mut self, n: &Note) -> space_sync::Result<()> {
        (self.1)();
        self.0.put(n).await
    }

    async fn remove(&mut self, ids: &[String]) -> space_sync::Result<()> {
        self.0.remove(ids).await
    }
}

/// What the person does while a round writes isn't written over by what the
/// round knew when it began.
#[tokio::test]
async fn what_happens_while_a_round_writes_stays() {
    let (d, mut t) = linked(&["Mac", "Pixel"]).await;
    let (a, b) = (&d[0], &d[1]);
    queue(b, WORK);
    a.remove(a.id(WORK).unwrap());
    a.note();
    a.round(&mut t).await;
    assert_eq!(b.round(&mut t).await.applied.held.len(), 1);
    b.set("appearance.theme", "dark");
    let meanwhile = || {
        space_sync::keep_account(&b.store, b.id(WORK).unwrap()).unwrap();
        b.set("list.order", "oldest");
        b.note();
    };
    let mut busy = Busy(t.clone(), &meanwhile);
    space_sync::round(&mut busy, &b.store, b.secrets(), &b.me, Some(HOME))
        .await
        .unwrap();
    assert!(space_sync::dirty(&b.store, &b.secrets(), &b.me).unwrap());
    quiet(&mut t, &d).await;
    for d in &d {
        assert!(d.id(WORK).is_some());
        assert_eq!(d.get("appearance.theme").as_deref(), Some("dark"));
        assert_eq!(d.get("list.order").as_deref(), Some("oldest"));
    }
}

/// Two copies written at once, one with a new account, and a device that
/// puts both in but can't write: what it had no time to keep elsewhere is
/// still read from there the next time.
#[tokio::test]
async fn a_password_from_a_copy_not_merged_yet_is_not_lost() {
    for writes in [1, 2] {
        let (mut d, mut t) = linked(&["Mac", "Pixel", "iPad"]).await;
        // The first one's copy counts as the newest.
        if d[0].me.device.id < d[1].me.device.id {
            d.swap(0, 1);
        }
        let (a, b, c) = (&d[0], &d[1], &d[2]);
        let mut other = fork(&t).await;
        for i in 0..writes {
            a.set("appearance.theme", &format!("theme {i}"));
            a.note();
            assert!(a.round(&mut t).await.pushed);
        }
        b.add("new@posta.it");
        b.note();
        assert!(b.round(&mut other).await.pushed);
        for (_, n) in spaces(&other) {
            t.put(&n).await.unwrap();
        }
        let mut broken = Broken(t.clone());
        space_sync::round(&mut broken, &c.store, c.secrets(), &c.me, Some(HOME))
            .await
            .unwrap_err();
        assert_eq!(c.round(&mut t).await.refused, 0);
        assert_eq!(c.password("new@posta.it").unwrap(), "pw-new@posta.it");
        a.round(&mut t).await;
        assert_eq!(a.password("new@posta.it").unwrap(), "pw-new@posta.it");
    }
}

/// The same with two copies by that device, the first of which goes while
/// this one reads.
#[tokio::test]
async fn a_password_in_two_copies_is_read_from_the_one_left() {
    let (d, mut t) = linked(&["Mac", "Pixel", "iPad"]).await;
    let (a, b, c) = (&d[0], &d[1], &d[2]);
    let mut other = fork(&t).await;
    for i in 0..3 {
        a.set("appearance.theme", &format!("theme {i}"));
        a.note();
        a.round(&mut t).await;
    }
    b.add("new@posta.it");
    b.note();
    b.round(&mut other).await;
    let (_, first) = spaces(&other).pop().unwrap();
    b.set("list.order", "oldest");
    b.note();
    b.round(&mut other).await;
    let (_, second) = spaces(&other).pop().unwrap();
    let mut early = Memory::new();
    for n in [&second, &first] {
        early.put(n).await.unwrap();
    }
    for (_, n) in spaces(&t) {
        early.put(&n).await.unwrap();
    }
    let gone = early.snapshot()[0].0.clone();
    let mut broken = Broken(early.clone());
    space_sync::round(&mut broken, &c.store, c.secrets(), &c.me, Some(HOME))
        .await
        .unwrap_err();
    early.remove(&[gone]).await.unwrap();
    c.round(&mut early).await;
    assert_eq!(c.password("new@posta.it").unwrap(), "pw-new@posta.it");
}

#[tokio::test]
async fn a_folder_that_deletes_nothing_does_not_change_the_key_for_ever() {
    for leaves in [false, true] {
        let (d, t) = linked(&["Mac", "Pixel", "iPad", "Desk"]).await;
        let mut keeps = KeepsAll(t.clone());
        // A copy from before that the others never took is there as well.
        d[0].set("appearance.theme", "dark");
        d[0].note();
        let (store, me) = (&d[0].store, &d[0].me);
        space_sync::round(&mut keeps, store, d[0].secrets(), me, Some(HOME))
            .await
            .unwrap();
        if leaves {
            space_sync::leave(&mut keeps, &d[1].store, &d[1].me)
                .await
                .unwrap();
        } else {
            space_sync::unlink(&mut keeps, &d[0].store, &d[1].me.device.id, &d[0].me)
                .await
                .unwrap();
        }
        let mut wrote = Vec::new();
        for _ in 0..6 {
            let mut n = 0;
            for d in [&d[0], &d[2], &d[3]] {
                d.note();
                let r = space_sync::round(&mut keeps, &d.store, d.secrets(), &d.me, Some(HOME));
                let Round::Done(r) = r.await.unwrap() else {
                    panic!("expected a round")
                };
                assert_eq!(r.refused, 0);
                n += usize::from(r.pushed);
            }
            wrote.push(n);
        }
        assert_eq!(wrote[3..], [0, 0, 0], "{wrote:?}");
        // Whoever went can't read what is written from now on.
        let (_, newest) = spaces(&t).pop().unwrap();
        let Note::Space(newest) = newest else {
            unreachable!()
        };
        assert!(newest.readers().all(|r| r != d[1].me.device.id));
    }
}
