//! What a round of the sync space must never lose: rows a device had
//! before it was linked, the rows of an account the person keeps, changes
//! to two columns of one row, and a write racing a move of the space.

use piuma_core::groups::{AddressGroup, GroupAddress};
use piuma_core::outbox::Outgoing;
use piuma_core::signature::Signature;
use piuma_core::smtp::{ready, Draft};
use piuma_core::space::Note;
use piuma_core::space_sync::{self, Follow, Memory, Round, Transport};
use piuma_core::store::MessageTemplate;
use piuma_core::AccountId;

#[path = "support/space.rs"]
mod devices;

use devices::*;

fn sign(d: &Dev, email: &str, label: &str) -> i64 {
    let account = d.id(email).unwrap();
    d.store
        .lock()
        .unwrap()
        .save_signature(&Signature {
            account,
            label: label.into(),
            name: "Matteo".into(),
            ..Signature::default()
        })
        .unwrap()
}

fn signatures(d: &Dev) -> Vec<String> {
    let mut out: Vec<String> = d
        .store
        .lock()
        .unwrap()
        .signatures()
        .unwrap()
        .into_iter()
        .map(|s| s.label)
        .collect();
    out.sort();
    out
}

fn template(d: &Dev, name: &str) {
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

fn templates(d: &Dev) -> Vec<String> {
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

fn group(d: &Dev, name: &str, signature: Option<i64>, email: &str) {
    let account = d.id(HOME).unwrap();
    let mut s = d.store.lock().unwrap();
    s.add_alias(account, email).unwrap();
    s.save_address_group(&AddressGroup {
        name: name.into(),
        color: "#2F8F83".into(),
        signature,
        addresses: vec![GroupAddress {
            account,
            email: email.into(),
        }],
        ..AddressGroup::default()
    })
    .unwrap();
}

/// Each group's name, its signature's label, and its addresses.
fn groups(d: &Dev) -> Vec<(String, Option<String>, Vec<String>)> {
    let s = d.store.lock().unwrap();
    let signatures = s.signatures().unwrap();
    let mut out: Vec<_> = s
        .address_groups()
        .unwrap()
        .into_iter()
        .map(|g| {
            (
                g.name,
                g.signature.and_then(|id| {
                    signatures
                        .iter()
                        .find(|s| s.id == id)
                        .map(|s| s.label.clone())
                }),
                g.addresses.into_iter().map(|a| a.email).collect(),
            )
        })
        .collect();
    out.sort();
    out
}

fn calendar(d: &Dev, name: &str, account: Option<AccountId>) -> i64 {
    let mut s = d.store.lock().unwrap();
    let url = format!("https://{}.example.org/", name.to_lowercase());
    let id = s
        .add_calendar_source("caldav", name, &url, "matteo", account)
        .unwrap();
    s.set_calendars(
        id,
        &[piuma_core::calendar::RemoteCalendar {
            url: format!("{url}main/"),
            name: format!("{name} main"),
            color: None,
            read_only: false,
        }],
    )
    .unwrap();
    id
}

/// Each calendar's name, under its source's name and address.
fn calendars(d: &Dev) -> Vec<(String, String, String)> {
    let s = d.store.lock().unwrap();
    let sources = s.calendar_sources().unwrap();
    let mut out: Vec<_> = s
        .calendars()
        .unwrap()
        .into_iter()
        .map(|c| {
            let source = sources.iter().find(|s| s.id == c.source).unwrap();
            (source.name.clone(), source.url.clone(), c.name)
        })
        .collect();
    out.sort();
    out
}

async fn rounds(t: &mut Memory, devices: &[&Dev]) {
    for _ in 0..2 {
        for d in devices {
            d.note();
            d.round(t).await;
        }
    }
}

#[tokio::test]
async fn joining_with_rows_of_its_own_keeps_them() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    // Each device used Piuma on its own: the first signature, template,
    // group and calendar of both have the same local id.
    for (d, name) in [(&a, "Work"), (&b, "Personal")] {
        d.add(HOME);
        let s = sign(d, HOME, name);
        template(d, name);
        group(d, name, Some(s), &format!("{name}@posta.it").to_lowercase());
        calendar(d, name, None);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    rounds(&mut t, &[&a, &b]).await;
    for d in [&a, &b] {
        assert_eq!(signatures(d), ["Personal", "Work"]);
        assert_eq!(templates(d), ["Personal", "Work"]);
        assert_eq!(
            groups(d),
            ["Personal", "Work"].map(|n| (
                n.to_owned(),
                Some(n.to_owned()),
                vec![format!("{n}@posta.it").to_lowercase()]
            ))
        );
        assert_eq!(
            calendars(d),
            ["Personal", "Work"].map(|n| (
                n.to_owned(),
                format!("https://{}.example.org/", n.to_lowercase()),
                format!("{n} main")
            ))
        );
    }
    assert!(!a.round(&mut t).await.pushed);
}

#[tokio::test]
async fn joining_with_the_same_rows_doubles_nothing() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    a.add(HOME);
    template(&a, "Extra");
    for d in [&a, &b] {
        if d.id(HOME).is_none() {
            d.add(HOME);
        }
        let s = sign(d, HOME, "Work");
        template(d, "Offer");
        group(d, "Clients", Some(s), "clients@posta.it");
        calendar(d, "Family", None);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    rounds(&mut t, &[&a, &b]).await;
    for d in [&a, &b] {
        assert_eq!(signatures(d), ["Work"]);
        assert_eq!(templates(d), ["Extra", "Offer"]);
        assert_eq!(groups(d).len(), 1);
        assert_eq!(calendars(d).len(), 1);
    }
}

#[tokio::test]
async fn linking_again_doubles_nothing() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    a.add(HOME);
    b.add(HOME);
    sign(&a, HOME, "First");
    let (mut t, phrase) = space(&[&a, &b]).await;
    sign(&a, HOME, "Second");
    sign(&a, HOME, "Third");
    rounds(&mut t, &[&a, &b]).await;
    let all = ["First", "Second", "Third"];
    assert_eq!(signatures(&b), all);
    // B turns sync off, then is linked again.
    space_sync::leave(&mut t, &b.store, &b.me).await.unwrap();
    a.round(&mut t).await;
    let newest = space_sync::open(&mut t, &a.store, &a.me)
        .await
        .unwrap()
        .recovery()
        .unwrap();
    assert_ne!(newest, phrase);
    let r = space_sync::recover(
        &mut t,
        &newest.phrase(),
        &b.store,
        b.secrets(),
        &b.me,
        Some(HOME),
    )
    .await
    .unwrap();
    b.apply_secrets(&r.applied.secrets);
    rounds(&mut t, &[&a, &b]).await;
    for d in [&a, &b] {
        assert_eq!(signatures(d), all);
    }
}

#[tokio::test]
async fn trying_to_link_again_after_a_failed_write_doubles_nothing() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    a.add(HOME);
    b.add(HOME);
    sign(&b, HOME, "Personal");
    let mut t = Memory::new();
    let (phrase, _) = space_sync::create(&mut t, &a.store, a.secrets(), &a.me, false)
        .await
        .unwrap();
    for label in ["First", "Second"] {
        sign(&a, HOME, label);
    }
    a.round(&mut t).await;
    // B takes the rows in, then its own copy can't be written.
    let mut broken = Broken(t.clone());
    let failed = space_sync::recover(
        &mut broken,
        &phrase.phrase(),
        &b.store,
        b.secrets(),
        &b.me,
        Some(HOME),
    )
    .await;
    assert!(failed.is_err());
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
    rounds(&mut t, &[&a, &b]).await;
    for d in [&a, &b] {
        assert_eq!(signatures(d), ["First", "Personal", "Second"]);
    }
}

/// An email waiting in the outbox of `email`.
fn queue(d: &Dev, email: &str) {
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
        .unwrap();
}

/// The signatures, aliases, calendars and sign-in provider of WORK.
fn of_work(d: &Dev) -> (Vec<String>, Vec<String>, Vec<String>, Option<String>) {
    let id = d.id(WORK).unwrap();
    let signatures = signatures(d);
    let calendars = calendars(d).into_iter().map(|c| c.2).collect();
    let aliases = d.store.lock().unwrap().aliases(id).unwrap();
    let oauth = d.get(&format!("account.{}.oauth", id.0));
    (signatures, aliases, calendars, oauth)
}

/// Two devices with WORK and rows of its own; the first removes it.
async fn work_removed() -> (Dev, Dev, Memory) {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
        d.add(WORK);
    }
    let w = a.id(WORK).unwrap();
    sign(&a, WORK, "Studio");
    calendar(&a, "Studio", Some(w));
    a.store
        .lock()
        .unwrap()
        .add_alias(w, "info@studio.it")
        .unwrap();
    a.set(&format!("account.{}.oauth", w.0), "google");
    let (mut t, _) = space(&[&a, &b]).await;
    rounds(&mut t, &[&a, &b]).await;
    queue(&b, WORK);
    a.remove(w);
    a.note();
    a.round(&mut t).await;
    (a, b, t)
}

#[tokio::test]
async fn keeping_an_account_keeps_its_signature_and_aliases() {
    let (a, b, mut t) = work_removed().await;
    let all = (
        vec!["Studio".to_owned()],
        vec!["info@studio.it".to_owned()],
        vec!["Studio main".to_owned()],
        Some("google".to_owned()),
    );
    b.note();
    assert_eq!(b.round(&mut t).await.applied.held.len(), 1);
    assert_eq!(of_work(&b), all);
    // While the person decides, nothing is written for it.
    for _ in 0..2 {
        b.note();
        assert!(!b.round(&mut t).await.pushed);
    }
    space_sync::keep_account(&b.store, b.id(WORK).unwrap()).unwrap();
    rounds(&mut t, &[&b, &a]).await;
    for d in [&a, &b] {
        assert_eq!(of_work(d), all);
    }
    assert!(!a.round(&mut t).await.pushed);
}

#[tokio::test]
async fn removing_a_held_account_takes_its_rows_along() {
    let (a, b, mut t) = work_removed().await;
    b.note();
    b.round(&mut t).await;
    space_sync::confirm_removal(&b.store, b.id(WORK).unwrap()).unwrap();
    rounds(&mut t, &[&b, &a]).await;
    for d in [&a, &b] {
        assert!(d.id(WORK).is_none());
        assert!(signatures(d).is_empty());
        assert!(calendars(d).is_empty());
    }
}

/// An account whose removal was let through, then had mail queued before
/// it was carried out: it waits for the person, with its rows.
#[tokio::test]
async fn an_account_held_at_the_last_moment_has_its_rows() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
        d.add(WORK);
    }
    sign(&a, WORK, "Studio");
    let (mut t, _) = space(&[&a, &b]).await;
    a.remove(a.id(WORK).unwrap());
    a.round(&mut t).await;
    // The round says to remove it, and the app is stopped before it does.
    let Round::Done(r) = space_sync::round(&mut t, &b.store, b.secrets(), &b.me, Some(HOME))
        .await
        .unwrap()
    else {
        panic!("expected a round")
    };
    assert_eq!(r.applied.remove.len(), 1);
    queue(&b, WORK);
    b.note();
    let r = b.round(&mut t).await;
    assert_eq!(r.applied.held.len(), 1);
    assert_eq!(signatures(&b), ["Studio"]);
    space_sync::keep_account(&b.store, b.id(WORK).unwrap()).unwrap();
    rounds(&mut t, &[&b, &a]).await;
    for d in [&a, &b] {
        assert_eq!(signatures(d), ["Studio"]);
    }
}

fn rename(d: &Dev, name: &str) {
    let s = d.store.lock().unwrap();
    let mut a = s.accounts().unwrap().remove(0);
    a.name = name.into();
    s.update_account(&a).unwrap();
}

fn recolor(d: &Dev, color: &str) {
    let s = d.store.lock().unwrap();
    let mut a = s.accounts().unwrap().remove(0);
    a.color = color.into();
    s.update_account(&a).unwrap();
}

fn look(d: &Dev) -> (String, String) {
    let a = d.store.lock().unwrap().accounts().unwrap().remove(0);
    (a.name, a.color)
}

#[tokio::test]
async fn changes_to_two_columns_of_one_row_both_stay() {
    // Whichever of the two was made first, and with a write that failed in
    // between.
    for (b_first, fails) in [(false, false), (true, false), (false, true), (true, true)] {
        let (a, b) = (dev("Mac"), dev("Pixel"));
        a.add(HOME);
        b.add(HOME);
        let (mut t, _) = space(&[&a, &b]).await;
        tick().await;
        if b_first {
            recolor(&b, "#2F8F83");
            b.note();
            tick().await;
        }
        rename(&a, "Studio");
        a.note();
        a.round(&mut t).await;
        if !b_first {
            tick().await;
            recolor(&b, "#2F8F83");
            b.note();
        }
        if fails {
            let mut broken = Broken(t.clone());
            space_sync::round(&mut broken, &b.store, b.secrets(), &b.me, Some(HOME))
                .await
                .unwrap_err();
            // A goes on meanwhile.
            tick().await;
            rename(&a, "Studio 2");
            a.note();
            a.round(&mut t).await;
        }
        b.note();
        b.round(&mut t).await;
        a.note();
        a.round(&mut t).await;
        let name = if fails { "Studio 2" } else { "Studio" };
        for d in [&a, &b] {
            assert_eq!(
                look(d),
                (name.to_owned(), "#2F8F83".to_owned()),
                "b first: {b_first}, a write failed: {fails}"
            );
        }
        b.note();
        assert!(!b.round(&mut t).await.pushed);
        a.note();
        assert!(!a.round(&mut t).await.pushed);
    }
}

#[tokio::test]
async fn on_the_same_column_the_later_change_wins() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    a.add(HOME);
    b.add(HOME);
    let (mut t, _) = space(&[&a, &b]).await;
    tick().await;
    rename(&b, "Earlier");
    recolor(&b, "#2F8F83");
    b.note();
    tick().await;
    rename(&a, "Later");
    a.note();
    a.round(&mut t).await;
    rounds(&mut t, &[&b, &a]).await;
    for d in [&a, &b] {
        assert_eq!(look(d), ("Later".to_owned(), "#2F8F83".to_owned()));
    }
}

/// Puts into `t` what `racing`, a view of the folder from before, got since.
async fn land(t: &mut Memory, before: &Memory, racing: &Memory) {
    let known = before.snapshot();
    for (_, n) in racing.snapshot() {
        if !known.iter().any(|(_, k)| *k == n) {
            t.put(&n).await.unwrap();
        }
    }
}

#[tokio::test]
async fn a_write_racing_a_move_does_not_split_the_space() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
        d.add(WORK);
    }
    let (mut from, _) = space(&[&a, &b]).await;
    let mut to = Memory::new();
    let before = fork(&from).await;
    // B reads the folder, and writes only after A moved the space.
    b.set("list.order", "oldest");
    let mut racing = fork(&before).await;
    b.round(&mut racing).await;
    space_sync::relocate(&mut from, &mut to, WORK, &a.store, &a.me)
        .await
        .unwrap();
    land(&mut from, &before, &racing).await;
    assert_eq!(spaces(&from).len(), 1);

    // B's next round is told to follow, and the space there is one it takes.
    let r = space_sync::round(&mut from, &b.store, b.secrets(), &b.me, Some(HOME))
        .await
        .unwrap();
    assert!(
        matches!(&r, Round::Moved(to) if to == WORK),
        "B stayed on the old mailbox: {r:?}"
    );
    assert_eq!(
        space_sync::follows(&mut to, &b.store, &b.me).await.unwrap(),
        Follow::Here
    );
    a.set("appearance.theme", "dark");
    rounds(&mut to, &[&b, &a]).await;
    for d in [&a, &b] {
        assert_eq!(d.get("appearance.theme").as_deref(), Some("dark"));
        assert_eq!(d.get("list.order").as_deref(), Some("oldest"));
    }
}

/// A note left by an earlier move, in a mailbox that holds a space made
/// since: it leads to no space this device takes, and the one here goes on.
#[tokio::test]
async fn an_old_note_of_a_move_takes_nobody_away() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
        d.add(WORK);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    t.put(&Note::Moved(WORK.into())).await.unwrap();
    a.set("appearance.theme", "dark");
    a.note();
    let moved = space_sync::round(&mut t, &a.store, a.secrets(), &a.me, Some(HOME))
        .await
        .unwrap();
    assert!(matches!(moved, Round::Moved(_)));
    // Nothing there, or a space of somebody else's.
    let mut there = Memory::new();
    assert_eq!(
        space_sync::follows(&mut there, &a.store, &a.me)
            .await
            .unwrap(),
        Follow::No
    );
    let other = dev("Other");
    other.add(WORK);
    space_sync::create(&mut there, &other.store, other.secrets(), &other.me, false)
        .await
        .unwrap();
    assert_eq!(
        space_sync::follows(&mut there, &a.store, &a.me)
            .await
            .unwrap(),
        Follow::No
    );
    for d in [&a, &b] {
        let r = space_sync::round_here(&mut t, &d.store, d.secrets(), &d.me, Some(HOME))
            .await
            .unwrap();
        assert!(matches!(r, Round::Done(_)));
        assert_eq!(d.get("appearance.theme").as_deref(), Some("dark"));
    }
    // With nothing left here, the note is all there is to go by.
    let copies: Vec<String> = spaces(&t).into_iter().map(|(id, _)| id).collect();
    t.remove(&copies).await.unwrap();
    let r = space_sync::round_here(&mut t, &a.store, a.secrets(), &a.me, Some(HOME))
        .await
        .unwrap();
    assert!(matches!(r, Round::Moved(_)));
}

#[tokio::test]
async fn a_space_made_where_one_moved_from_drops_the_note() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    a.add(HOME);
    b.add(HOME);
    let (mut t, _) = space(&[&a]).await;
    let mut to = Memory::new();
    space_sync::relocate(&mut t, &mut to, WORK, &a.store, &a.me)
        .await
        .unwrap();
    space_sync::create(&mut t, &b.store, b.secrets(), &b.me, false)
        .await
        .unwrap();
    assert!(t
        .snapshot()
        .iter()
        .all(|(_, n)| matches!(n, Note::Space(_))));
}

/// A mailbox the space left again says where to, so a device that missed
/// both moves gets there.
#[tokio::test]
async fn a_space_moved_twice_is_followed_to_the_end() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
        d.add(WORK);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    let (mut second, mut third) = (Memory::new(), Memory::new());
    space_sync::relocate(&mut t, &mut second, WORK, &a.store, &a.me)
        .await
        .unwrap();
    space_sync::relocate(&mut second, &mut third, "c@posta.it", &a.store, &a.me)
        .await
        .unwrap();
    assert_eq!(
        space_sync::follows(&mut second, &b.store, &b.me)
            .await
            .unwrap(),
        Follow::Moved("c@posta.it".into())
    );
    assert_eq!(
        space_sync::follows(&mut third, &b.store, &b.me)
            .await
            .unwrap(),
        Follow::Here
    );
}

/// An account removed elsewhere, waiting here, then added again there
/// without what it had: the removed rows go, and come back nowhere.
#[tokio::test]
async fn an_account_added_again_while_waiting_here_brings_no_removed_row_back() {
    for waits in [true, false] {
        let (a, b) = (dev("Mac"), dev("Pixel"));
        for d in [&a, &b] {
            d.add(HOME);
            d.add(WORK);
        }
        let (mut t, _) = space(&[&a, &b]).await;
        sign(&a, WORK, "Studio");
        rounds(&mut t, &[&a, &b, &a]).await;
        assert_eq!(signatures(&b), ["Studio"]);
        if waits {
            queue(&b, WORK);
        }
        a.remove(a.id(WORK).unwrap());
        a.note();
        a.round(&mut t).await;
        // B says so, and doesn't carry it out yet.
        let r = space_sync::round(&mut t, &b.store, b.secrets(), &b.me, Some(HOME)).await;
        let Ok(Round::Done(r)) = r else {
            panic!("expected a round")
        };
        assert_eq!(
            (r.applied.held.len(), r.applied.remove.len()),
            if waits { (1, 0) } else { (0, 1) }
        );
        tick().await;
        a.add(WORK);
        a.note();
        a.round(&mut t).await;
        rounds(&mut t, &[&b, &a, &b]).await;
        for d in [&a, &b] {
            assert!(d.id(WORK).is_some());
            assert!(signatures(d).is_empty());
        }
    }
}

/// What a row was before a change that lost to its removal elsewhere says
/// nothing about the row made again since.
#[tokio::test]
async fn a_row_made_again_is_not_told_from_the_one_removed() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    a.set("appearance.theme", "dark");
    rounds(&mut t, &[&a, &b]).await;
    b.set("appearance.theme", "light");
    b.note();
    tick().await;
    let remove = |d: &Dev| {
        d.store
            .lock()
            .unwrap()
            .remove_setting("appearance.theme")
            .unwrap()
    };
    remove(&a);
    rounds(&mut t, &[&a, &b]).await;
    assert!(space_sync::state(&b.store).unwrap().base.is_empty());
    // Removed and made again here, before the space knew of a change.
    a.set("appearance.theme", "dark");
    rounds(&mut t, &[&a, &b]).await;
    b.set("appearance.theme", "light");
    b.note();
    remove(&b);
    b.note();
    b.set("appearance.theme", "dark");
    b.note();
    assert!(space_sync::state(&b.store).unwrap().base.is_empty());
}

/// The device that moved the space turns sync off right after: its copies
/// there are all by a device that left, and the others still follow.
#[tokio::test]
async fn a_space_moved_by_a_device_that_then_left_is_followed() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
        d.add(WORK);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    let mut to = Memory::new();
    space_sync::relocate(&mut t, &mut to, WORK, &a.store, &a.me)
        .await
        .unwrap();
    space_sync::leave(&mut to, &a.store, &a.me).await.unwrap();
    assert_eq!(
        space_sync::follows(&mut to, &b.store, &b.me).await.unwrap(),
        Follow::Here
    );
    let r = b.round(&mut to).await;
    assert!(r.pushed && r.recovery_changed);
}

/// A change that reached the space though its answer got lost, then undone
/// here: what it was before is a change too.
#[tokio::test]
async fn a_change_undone_after_a_lost_answer_stays_undone() {
    let (a, b) = (dev("Mac"), dev("Pixel"));
    for d in [&a, &b] {
        d.add(HOME);
    }
    let (mut t, _) = space(&[&a, &b]).await;
    rename(&b, "Before");
    rounds(&mut t, &[&b, &a]).await;
    rename(&b, "After");
    b.note();
    let mut lost = LosesAnswer(t.clone());
    space_sync::round(&mut lost, &b.store, b.secrets(), &b.me, Some(HOME))
        .await
        .unwrap_err();
    tick().await;
    rename(&b, "Before");
    recolor(&b, "#3451D1");
    b.note();
    rounds(&mut t, &[&b, &a, &b]).await;
    for d in [&a, &b] {
        assert_eq!(look(d), ("Before".into(), "#3451D1".into()));
    }
}
