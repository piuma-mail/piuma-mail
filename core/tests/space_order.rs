//! Who wrote last in a sync space, when a device's clock runs ahead, and
//! which copies are really old, when one of two devices writes slowly.

use piuma_core::space_merge;
use piuma_core::space_sync::{self, Follow, Memory, Round, Transport};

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
    second().await;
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
    second().await;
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

/// Last seen is kept in seconds.
async fn second() {
    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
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

/// A copy nobody saw, kept by the provider since before a row was removed:
/// once the removal itself is forgotten, the row doesn't come back with it.
#[tokio::test]
async fn a_late_copy_brings_no_forgotten_row_back() {
    let (d, mut t) = linked(&["Mac", "Pixel"]).await;
    let (a, b) = (&d[0], &d[1]);
    template(a, "Offer");
    rounds(&mut t, &[a, b]).await;
    second().await;
    // B writes, and its copy is held back.
    b.set("list.order", "oldest");
    b.note();
    let mut held = fork(&t).await;
    b.round(&mut held).await;
    // The row goes, and so does its tombstone, long after.
    let long_ago = space_merge::now_ms() - 40 * 86_400 * 1000;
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
    a.round(&mut t).await;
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
    replace(&mut held, &late, b).await;
    for (_, n) in spaces(&held) {
        t.put(&n).await.unwrap();
    }
    let r = a.round(&mut t).await;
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
    second().await;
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
