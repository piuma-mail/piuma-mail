//! Who wrote last in a sync space, when a device's clock runs ahead, and
//! which copies are really old, when one of two devices writes slowly.

use piuma_core::space_merge;
use piuma_core::space_sync::{self, Follow, Memory, Report, Round, Transport};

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

/// What `d` changes in `f`, and the round after it, by a clock [AHEAD].
async fn fast(t: &mut Memory, d: &Dev, f: impl FnOnce()) {
    d.note();
    let from = space_merge::now_ms();
    tick().await;
    f();
    d.note();
    {
        let s = d.store.lock().unwrap();
        let mut local = s.space_local().unwrap();
        let until = space_merge::now_ms();
        for row in local.doc.values_mut().flat_map(|t| t.values_mut()) {
            if row.s.t > from && row.s.t <= until {
                row.s.t += AHEAD;
            }
        }
        s.set_space_local(&local).unwrap();
    }
    let mut t = Ahead(t.clone(), AHEAD / 1000);
    let r = space_sync::round(&mut t, &d.store, d.secrets(), &d.me, Some(HOME)).await;
    let Ok(Round::Done(r)) = r else {
        panic!("expected a round")
    };
    d.apply_secrets(&r.applied.secrets);
}

async fn rounds(t: &mut Memory, devices: &[&Dev]) {
    for d in devices {
        if d.me.device.name == "Fast" {
            fast(t, d, || {}).await;
        } else {
            d.note();
            d.round(t).await;
        }
        tick().await;
    }
}

fn theme(d: &Dev) -> Option<String> {
    d.get("appearance.theme")
}

#[tokio::test]
async fn an_edit_after_a_fast_clock_s_row_wins() {
    let (d, mut t) = linked(&["Fast", "Pixel", "iPad"]).await;
    let (a, b, c) = (&d[0], &d[1], &d[2]);
    rounds(&mut t, &[a, b, c]).await;
    fast(&mut t, a, || {
        a.set("appearance.theme", "dark");
        template(a, "Offer");
    })
    .await;
    b.round(&mut t).await;
    c.round(&mut t).await;
    assert_eq!(theme(b).as_deref(), Some("dark"));
    tick().await;
    // B has seen it, and changes it; then C changes it again, and removes
    // the other row.
    b.set("appearance.theme", "light");
    b.note();
    rounds(&mut t, &[b, a, c]).await;
    for d in &d {
        assert_eq!(theme(d).as_deref(), Some("light"));
    }
    c.set("appearance.theme", "system");
    let offer = c.store.lock().unwrap().message_templates().unwrap()[0].id;
    c.store
        .lock()
        .unwrap()
        .delete_message_template(offer)
        .unwrap();
    rounds(&mut t, &[c, a, b]).await;
    for d in &d {
        assert_eq!(theme(d).as_deref(), Some("system"));
        assert!(templates(d).is_empty());
    }
    // Removed, then made again.
    for d in [b, a] {
        d.store
            .lock()
            .unwrap()
            .remove_setting("appearance.theme")
            .unwrap();
        rounds(&mut t, &[d, a, b, c]).await;
        assert_eq!(theme(c), None);
        d.set("appearance.theme", "dark");
        rounds(&mut t, &[d, a, b, c]).await;
        assert_eq!(theme(c).as_deref(), Some("dark"));
    }
    // And nobody goes on writing.
    let before = spaces(&t);
    rounds(&mut t, &[a, b, c]).await;
    assert_eq!(spaces(&t), before);
}

/// The fast clock counts for the rows it wrote, not for the others.
#[tokio::test]
async fn a_fast_clock_s_row_does_not_carry_the_others_ahead() {
    let (d, mut t) = linked(&["Fast", "Pixel"]).await;
    let (a, b) = (&d[0], &d[1]);
    rounds(&mut t, &[a, b]).await;
    fast(&mut t, a, || a.set("appearance.theme", "dark")).await;
    b.round(&mut t).await;
    b.set("list.order", "oldest");
    b.note();
    let limit = space_merge::now_ms() + space_merge::MAX_SKEW;
    let local = space_sync::state(&b.store).unwrap();
    assert!(local.clock.t <= limit);
    let ahead = local.doc["setting"]
        .values()
        .filter(|r| r.s.t > limit)
        .count();
    assert_eq!(ahead, 1);
}

/// An account removed by a device whose clock runs ahead, kept here.
#[tokio::test]
async fn keeping_an_account_a_fast_clock_removed_brings_it_back() {
    let (d, mut t) = linked(&["Fast", "Pixel"]).await;
    let (a, b) = (&d[0], &d[1]);
    rounds(&mut t, &[a, b]).await;
    queue(b, WORK);
    fast(&mut t, a, || a.remove(a.id(WORK).unwrap())).await;
    assert_eq!(b.round(&mut t).await.applied.held.len(), 1);
    space_sync::keep_account(&b.store, b.id(WORK).unwrap()).unwrap();
    rounds(&mut t, &[b, a, b]).await;
    for d in &d {
        assert!(d.id(WORK).is_some());
    }
}

/// `slow` reads the folder, then writes only after `f`: both its copy and
/// what the folder held by then are there.
async fn slowly<F: std::future::Future<Output = ()>>(t: &mut Memory, slow: &Dev, f: F) {
    let before: Vec<String> = t.snapshot().into_iter().map(|(id, _)| id).collect();
    let mut late = fork(t).await;
    slow.round(&mut late).await;
    f.await;
    for (_, n) in spaces(&late) {
        t.put(&n).await.unwrap();
    }
    t.remove(&before).await.unwrap();
}

#[tokio::test]
async fn a_slow_writer_is_not_an_old_copy() {
    let (d, mut t) = linked(&["Mac", "Pixel", "iPad"]).await;
    let (a, b, c) = (&d[0], &d[1], &d[2]);
    rounds(&mut t, &[a, b, c]).await;
    b.set("list.order", "oldest");
    let mut folder = t.clone();
    slowly(&mut t, b, async {
        for theme in ["dark", "light", "system"] {
            a.set("appearance.theme", theme);
            a.note();
            a.round(&mut folder).await;
        }
    })
    .await;
    assert_eq!(spaces(&t).len(), 2);
    let r = a.round(&mut t).await;
    assert_eq!(r.refused, 0);
    assert!(r.pushed);
    assert_eq!(a.get("list.order").as_deref(), Some("oldest"));
    assert_eq!(spaces(&t).len(), 1);
    rounds(&mut t, &[c, b, a]).await;
    for d in &d {
        assert_eq!(d.get("list.order").as_deref(), Some("oldest"));
        assert_eq!(theme(d).as_deref(), Some("system"));
    }
}

/// The same, when the device that puts it in can't write: it is read
/// again, with the password the device had no time to keep elsewhere.
#[tokio::test]
async fn a_slow_writer_s_copy_is_read_until_it_is_merged() {
    let (d, mut t) = linked(&["Mac", "Pixel", "iPad"]).await;
    let (a, b, c) = (&d[0], &d[1], &d[2]);
    rounds(&mut t, &[a, b, c]).await;
    b.add("new@posta.it");
    let mut folder = t.clone();
    slowly(&mut t, b, async {
        for theme in ["dark", "light", "system"] {
            a.set("appearance.theme", theme);
            a.note();
            a.round(&mut folder).await;
            c.round(&mut folder).await;
        }
    })
    .await;
    let mut broken = Broken(t.clone());
    space_sync::round(&mut broken, &c.store, c.secrets(), &c.me, Some(HOME))
        .await
        .unwrap_err();
    assert_eq!(c.round(&mut t).await.refused, 0);
    assert_eq!(c.password("new@posta.it").unwrap(), "pw-new@posta.it");
    rounds(&mut t, &[a, b, c]).await;
    assert_eq!(a.password("new@posta.it").unwrap(), "pw-new@posta.it");
}

/// A copy already taken, put back beside the newest or in its place, is
/// still an old one.
#[tokio::test]
async fn a_copy_already_seen_is_still_refused() {
    let (d, mut t) = linked(&["Mac", "Pixel", "iPad"]).await;
    let (a, b, c) = (&d[0], &d[1], &d[2]);
    rounds(&mut t, &[a, b, c]).await;
    template(b, "Offer");
    b.note();
    b.round(&mut t).await;
    let old = spaces(&t);
    // A took it; C only has what A wrote after it.
    a.set("appearance.theme", "dark");
    a.note();
    a.round(&mut t).await;
    let offer = a.store.lock().unwrap().message_templates().unwrap()[0].id;
    a.store
        .lock()
        .unwrap()
        .delete_message_template(offer)
        .unwrap();
    a.note();
    a.round(&mut t).await;
    c.round(&mut t).await;
    for d in [a, c] {
        for (_, n) in &old {
            t.put(n).await.unwrap();
        }
        let r = d.round(&mut t).await;
        assert_eq!(r.refused, 1);
        assert!(templates(d).is_empty());
        assert_eq!(spaces(&t).len(), 1);
    }
}

/// A late copy its writer merged since, still in a folder slow to delete,
/// is no warning for who never saw it.
#[tokio::test]
async fn a_late_copy_merged_by_others_is_no_warning() {
    let (d, mut t) = linked(&["Mac", "Pixel"]).await;
    let (a, b) = (&d[0], &d[1]);
    rounds(&mut t, &[a, b]).await;
    b.set("list.order", "oldest");
    b.note();
    let mut folder = t.clone();
    slowly(&mut t, b, async {
        for theme in ["dark", "light"] {
            a.set("appearance.theme", theme);
            rounds(&mut folder, &[a]).await;
        }
    })
    .await;
    let mut keeps = KeepsAll(t.clone());
    space_sync::round(&mut keeps, &b.store, b.secrets(), &b.me, Some(HOME))
        .await
        .unwrap();
    assert_eq!(spaces(&t).len(), 3);
    // Nor after a round that couldn't write.
    let mut broken = Broken(t.clone());
    space_sync::round(&mut broken, &a.store, a.secrets(), &a.me, Some(HOME))
        .await
        .unwrap_err();
    assert_eq!(a.round(&mut t).await.refused, 0);
    assert_eq!(a.get("list.order").as_deref(), Some("oldest"));
    assert_eq!(theme(b).as_deref(), Some("light"));
}

/// The same when its writer's clock ran ahead then, and has been put right.
#[tokio::test]
async fn a_clock_put_right_makes_no_old_copy_a_late_one() {
    let (d, mut t) = linked(&["Mac", "Pixel", "iPad"]).await;
    let (a, b, c) = (&d[0], &d[1], &d[2]);
    rounds(&mut t, &[a, b, c]).await;
    fast(&mut t, b, || template(b, "Offer")).await;
    let old = spaces(&t);
    b.set("list.order", "oldest");
    rounds(&mut t, &[b, c]).await;
    for theme in ["dark", "light"] {
        a.set("appearance.theme", theme);
        rounds(&mut t, &[a, c]).await;
    }
    for (_, n) in &old {
        t.put(n).await.unwrap();
    }
    assert_eq!(c.round(&mut t).await.refused, 1);
    // In the place of the newest, it isn't taken at all.
    let ids: Vec<String> = spaces(&t).into_iter().map(|(id, _)| id).collect();
    t.remove(&ids).await.unwrap();
    for (_, n) in &old {
        t.put(n).await.unwrap();
    }
    let r = space_sync::round(&mut t, &c.store, c.secrets(), &c.me, Some(HOME)).await;
    let Ok(Round::Done(r)) = r else {
        panic!("expected a round")
    };
    assert_eq!((r.refused, r.pushed), (1, true));
    assert_eq!(theme(c).as_deref(), Some("light"));
    assert_eq!(c.get("list.order").as_deref(), Some("oldest"));
}

/// The same when what is written next comes from a device that never saw it.
#[tokio::test]
async fn a_late_copy_is_taken_once() {
    let (d, mut t) = linked(&["Mac", "Pixel", "iPad"]).await;
    let (a, b, c) = (&d[0], &d[1], &d[2]);
    rounds(&mut t, &[a, b, c]).await;
    b.set("list.order", "oldest");
    b.note();
    let mut held = fork(&t).await;
    b.round(&mut held).await;
    for theme in ["dark", "light", "system"] {
        a.set("appearance.theme", theme);
        rounds(&mut t, &[a]).await;
    }
    let mut other = fork(&t).await;
    for (_, n) in spaces(&held) {
        t.put(&n).await.unwrap();
    }
    assert_eq!(a.round(&mut t).await.refused, 0);
    for theme in ["dark", "light", "system"] {
        c.set("appearance.theme", theme);
        rounds(&mut other, &[c]).await;
    }
    assert_eq!(a.round(&mut other).await.refused, 0);
    for (_, n) in spaces(&held) {
        other.put(&n).await.unwrap();
    }
    assert_eq!(a.round(&mut other).await.refused, 1);
}

/// The same when the newest copy doesn't list its writer yet: both were
/// linked at once.
#[tokio::test]
async fn a_copy_seen_is_remembered_for_every_linked_device() {
    let d = ["Mac", "Pixel", "iPad"].map(dev);
    for d in &d {
        d.add(HOME);
    }
    let (a, b, c) = (&d[0], &d[1], &d[2]);
    let (t, phrase) = space(&[a]).await;
    let (mut with_b, mut with_c) = (fork(&t).await, fork(&t).await);
    for (d, t) in [(b, &mut with_b), (c, &mut with_c)] {
        let (words, pw) = (phrase.phrase(), d.secrets());
        space_sync::recover(t, &words, &d.store, pw, &d.me, Some(HOME))
            .await
            .unwrap();
    }
    let old = spaces(&with_b);
    a.round(&mut with_b).await;
    for theme in ["dark", "light", "system"] {
        c.set("appearance.theme", theme);
        rounds(&mut with_c, &[c]).await;
    }
    a.round(&mut with_c).await;
    for (_, n) in &old {
        with_c.put(n).await.unwrap();
    }
    assert_eq!(a.round(&mut with_c).await.refused, 1);
}

/// The same for a device that left and was linked again.
#[tokio::test]
async fn a_copy_seen_is_remembered_when_its_writer_comes_back() {
    let d = ["Mac", "Pixel"].map(dev);
    for d in &d {
        d.add(HOME);
    }
    let (a, b) = (&d[0], &d[1]);
    let (mut t, _) = space(&[a, b]).await;
    b.set("list.order", "oldest");
    rounds(&mut t, &[b]).await;
    let old = spaces(&t);
    rounds(&mut t, &[a]).await;
    let phrase = space_sync::unlink(&mut t, &a.store, &b.me.device.id, &a.me)
        .await
        .unwrap()
        .recovery
        .phrase();
    rounds(&mut t, &[a]).await;
    let (store, me) = (&b.store, &b.me);
    space_sync::recover(&mut t, &phrase, store, b.secrets(), me, Some(HOME))
        .await
        .unwrap();
    for (_, n) in &old {
        t.put(n).await.unwrap();
    }
    assert_eq!(a.round(&mut t).await.refused, 1);
}

/// An edit stamped after a row from a clock that ran ahead says nothing of
/// the clocks there are now.
#[tokio::test]
async fn a_clock_put_right_is_no_longer_warned_about() {
    let (d, mut t) = linked(&["Mac", "Pixel", "iPad"]).await;
    let (a, b, c) = (&d[0], &d[1], &d[2]);
    fast(&mut t, a, || a.set("appearance.theme", "dark")).await;
    a.set("list.order", "oldest");
    rounds(&mut t, &[a, b]).await;
    assert!(c.round(&mut t).await.clock_skew);
    b.set("appearance.theme", "light");
    rounds(&mut t, &[b]).await;
    assert!(!c.round(&mut t).await.clock_skew);
    assert_eq!(theme(c).as_deref(), Some("light"));
}

/// A copy nobody saw, kept by the provider since before a row was removed:
/// once the removal itself is forgotten, the row doesn't come back with it.
#[tokio::test]
async fn a_late_copy_brings_no_forgotten_row_back() {
    no_forgotten_row(0).await;
    // The same on a device whose own clock is 60 days late.
    no_forgotten_row(60 * 86_400).await;
}

/// `offset`: how far the server's clock is from this one, in seconds.
async fn no_forgotten_row(offset: i64) {
    let (d, mut t) = linked(&["Mac", "Pixel"]).await;
    let (a, b) = (&d[0], &d[1]);
    template(a, "Offer");
    rounds(&mut t, &[a, b]).await;
    // B writes, and its copy is held back.
    b.set("list.order", "oldest");
    b.note();
    let mut held = fork(&t).await;
    b.round(&mut held).await;
    // The row goes, and so does its tombstone, long after.
    let long_ago = space_merge::now_ms() + (offset - 40 * 86_400) * 1000;
    let mut s = space_sync::open(&mut t, &a.store, &a.me).await.unwrap();
    s.content.tables.remove("message_template").unwrap();
    s.content.horizon = long_ago + 5 * 86_400 * 1000;
    s.content.generation += 5;
    replace(&mut t, &s, a).await;
    {
        let store = a.store.lock().unwrap();
        let mut local = store.space_local().unwrap();
        local.last_merge = long_ago;
        for r in local.doc.values_mut().flat_map(|t| t.values_mut()) {
            r.s.t = r.s.t.min(long_ago);
        }
        store.set_space_local(&local).unwrap();
    }
    at(offset, &t, a).await;
    assert!(templates(a).is_empty());
    // The late copy, its rows as old as they would be.
    let mut late = space_sync::open(&mut held, &b.store, &b.me).await.unwrap();
    for r in late
        .content
        .tables
        .get_mut("message_template")
        .unwrap()
        .values_mut()
    {
        r.s.t = long_ago;
    }
    for r in late.content.tables.get_mut("setting").unwrap().values_mut() {
        r.s.t += offset * 1000;
    }
    replace(&mut held, &late, b).await;
    for (_, n) in spaces(&held) {
        t.put(&n).await.unwrap();
    }
    let r = at(offset, &t, a).await;
    assert_eq!(r.refused, 0);
    assert_eq!(a.get("list.order").as_deref(), Some("oldest"));
    assert!(templates(a).is_empty());
}

/// Two writes that reach the old mailbox while the space moves leave the
/// copy in the new one behind by its count: it is followed all the same.
#[tokio::test]
async fn a_move_with_writes_under_way_is_followed() {
    let (d, mut from) = linked(&["Mac", "Pixel", "iPad"]).await;
    let (a, b, c) = (&d[0], &d[1], &d[2]);
    rounds(&mut from, &[a, b, c]).await;
    let before = fork(&from).await;
    let mut to = Memory::new();
    space_sync::relocate(&mut from, &mut to, WORK, &a.store, &a.me)
        .await
        .unwrap();
    // B and C still write in the old one.
    let mut old = before;
    for (d, value) in [(b, "oldest"), (c, "newest"), (b, "unread")] {
        d.set("list.order", value);
        d.note();
        d.round(&mut old).await;
    }
    for d in [b, c] {
        assert_eq!(
            space_sync::follows(&mut to, &d.store, &d.me).await.unwrap(),
            Follow::Here
        );
    }
    rounds(&mut to, &[b, c, a]).await;
    for d in &d {
        assert_eq!(d.get("list.order").as_deref(), Some("unread"));
    }
}

/// A round of `d` by a server whose clock is that far ahead.
async fn at(offset: i64, t: &Memory, d: &Dev) -> Box<Report> {
    let mut t = Ahead(t.clone(), offset);
    let r = space_sync::round(&mut t, &d.store, d.secrets(), &d.me, Some(HOME)).await;
    let Ok(Round::Done(r)) = r else {
        panic!("expected a round")
    };
    r
}
