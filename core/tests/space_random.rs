//! Three devices of one sync space doing things in an order drawn from a
//! fixed seed, then left to settle: whatever the order, they end up with
//! the same rows, and nothing anyone wrote is lost or doubled.
//!
//! A failure prints its seed and what was done. Stamps are the real clock's
//! and global ids are random, so a seed fixes what is done, not every tie:
//! run a failing one a few times.

use std::collections::BTreeMap;

use piuma_core::signature::Signature;
use piuma_core::space_merge::{self, Stamp};
use piuma_core::space_sync::{self, Memory, Report, Round, Transport};
use piuma_core::store::MessageTemplate;

#[path = "support/space.rs"]
mod devices;

use devices::*;

/// SplitMix64.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// The tables as a person sees them: "kind/name/column" -> value. A row is
/// told by a name given once, kept in a column nobody changes.
type Rows = BTreeMap<String, String>;

fn rows(d: &Dev) -> Rows {
    let s = d.store.lock().unwrap();
    let mut out = Rows::new();
    let mut put = |k: String, v: String| {
        assert!(out.insert(k.clone(), v).is_none(), "{k} is there twice");
    };
    for a in s.accounts().unwrap() {
        put(format!("account/{}/0", a.email), a.name);
        put(format!("account/{}/1", a.email), a.color);
        put(format!("account/{}/2", a.email), a.sender_name);
    }
    for g in s.signatures().unwrap() {
        put(format!("signature/{}/0", g.label), g.name);
        put(format!("signature/{}/1", g.label), g.role);
        put(format!("signature/{}/2", g.label), g.company);
    }
    for t in s.message_templates().unwrap() {
        put(format!("template/{}/0", t.name), t.subject);
        put(format!("template/{}/1", t.name), t.body);
    }
    for l in s.labels().unwrap() {
        put(format!("label/{}/0", l.keyword), l.name);
    }
    for i in 0..3 {
        let k = format!("appearance.test{i}");
        if let Some(v) = s.setting(&k).unwrap() {
            put(format!("setting/{k}/0"), v);
        }
    }
    out
}

/// Writes one column of a row, which is made if this device lacks it and
/// `make` says so. Returns whether it was written.
fn write(d: &Dev, kind: &str, name: &str, column: usize, value: &str, make: bool) -> bool {
    let mut s = d.store.lock().unwrap();
    match kind {
        "account" => {
            let Some(mut a) = s.accounts().unwrap().into_iter().find(|a| a.email == name) else {
                return false;
            };
            *[&mut a.name, &mut a.color, &mut a.sender_name][column] = value.to_owned();
            s.update_account(&a).unwrap();
        }
        "signature" => {
            let found = s
                .signatures()
                .unwrap()
                .into_iter()
                .find(|g| g.label == name);
            if found.is_none() && !make {
                return false;
            }
            let account = s.accounts().unwrap()[0].id;
            let mut g = found.unwrap_or(Signature {
                account,
                label: name.into(),
                ..Signature::default()
            });
            *[&mut g.name, &mut g.role, &mut g.company][column] = value.to_owned();
            s.save_signature(&g).unwrap();
        }
        "template" => {
            let found = s
                .message_templates()
                .unwrap()
                .into_iter()
                .find(|t| t.name == name);
            if found.is_none() && !make {
                return false;
            }
            let mut t = found.unwrap_or(MessageTemplate {
                id: 0,
                name: name.into(),
                subject: String::new(),
                body: String::new(),
            });
            *[&mut t.subject, &mut t.body][column] = value.to_owned();
            s.save_message_template(&t).unwrap();
        }
        "label" => {
            let labels = s.labels().unwrap();
            let l = labels.iter().find(|l| l.keyword == name).unwrap();
            s.update_label(l.id, value, &l.color).unwrap();
        }
        _ => s.set_setting(name, value).unwrap(),
    }
    true
}

fn delete(d: &Dev, kind: &str, name: &str) {
    let s = d.store.lock().unwrap();
    if kind == "signature" {
        for g in s.signatures().unwrap() {
            if g.label == name {
                s.delete_signature(g.id).unwrap();
            }
        }
    } else {
        for t in s.message_templates().unwrap() {
            if t.name == name {
                s.delete_message_template(t.id).unwrap();
            }
        }
    }
}

/// This device looks at what was changed on it. By a `fast` clock, that is
/// stamped [AHEAD].
fn look(d: &Dev, fast: bool) {
    let stamps = |local: &space_merge::Local| -> BTreeMap<String, Stamp> {
        let rows = |(t, rows): (&String, &space_merge::Table)| {
            let of = |(g, r): (&String, &space_merge::Row)| (format!("{t}/{g}"), r.s.clone());
            rows.iter().map(of).collect::<Vec<_>>()
        };
        local.doc.iter().flat_map(rows).collect()
    };
    let before = stamps(&d.store.lock().unwrap().space_local().unwrap());
    d.note();
    if !fast {
        return;
    }
    let now = space_merge::now_ms();
    let s = d.store.lock().unwrap();
    let mut local = s.space_local().unwrap();
    for (t, rows) in &mut local.doc {
        for (g, row) in rows {
            if before.get(&format!("{t}/{g}")) != Some(&row.s) && row.s.t <= now {
                row.s.t += AHEAD;
            }
        }
    }
    s.set_space_local(&local).unwrap();
}

/// A round of `d`, by a clock that runs ahead when it is the `fast` one.
async fn sync(d: &Dev, t: &mut Memory, fast: bool) -> Report {
    look(d, fast);
    if !fast {
        return d.round(t).await;
    }
    let mut t = Ahead(t.clone(), AHEAD / 1000);
    let r = space_sync::round(&mut t, &d.store, d.secrets(), &d.me, Some(HOME)).await;
    let Ok(Round::Done(r)) = r else {
        panic!("expected a round")
    };
    d.apply_secrets(&r.applied.secrets);
    *r
}

async fn run(seed: u64) {
    let mut r = Random(seed);
    let devices = [dev("Mac"), dev("Pixel"), dev("iPad")];
    let mut log: Vec<String> = Vec::new();
    // The first one's clock runs ahead, every other time.
    let fast = seed % 2 == 1;
    // What each column must end up as, and the rows somebody deleted.
    let mut expected = Rows::new();
    let mut deleted: Vec<String> = Vec::new();
    for (i, d) in devices.iter().enumerate() {
        d.add(HOME);
        // Each had rows of its own before it was linked.
        for kind in ["signature", "template"] {
            let (name, value) = (format!("own {i}"), format!("{kind} {i}"));
            write(d, kind, &name, 0, &value, true);
            expected.insert(format!("{kind}/{name}/0"), value);
        }
        // Two labels only it renames.
        for which in ["a", "b"] {
            let name = format!("own{i}{which}");
            let l = d.store.lock().unwrap().add_label(&name, "").unwrap();
            assert_eq!(l.keyword, name);
            expected.insert(format!("label/{name}/0"), name);
        }
    }
    let (mut t, _) = space(&[&devices[0], &devices[1], &devices[2]]).await;
    for step in 0..40 {
        let i = r.below(3);
        let d = &devices[i];
        match r.below(13) {
            0..=4 if r.below(5) == 0 => {
                let [a, b] = ["a", "b"].map(|w| format!("own{i}{w}"));
                let [x, y] = [&a, &b].map(|n| expected[&format!("label/{n}/0")].clone());
                if r.below(2) == 0 {
                    log.push(format!("{step}: {i} renames {a}"));
                    let value = format!("#{step:06}");
                    write(d, "label", &a, 0, &value, false);
                    expected.insert(format!("label/{a}/0"), value);
                } else {
                    log.push(format!("{step}: {i} swaps its labels' names"));
                    write(d, "label", &a, 0, "swapping", false);
                    write(d, "label", &b, 0, &x, false);
                    write(d, "label", &a, 0, &y, false);
                    expected.insert(format!("label/{a}/0"), y);
                    expected.insert(format!("label/{b}/0"), x);
                }
            }
            0..=4 => {
                // One device writes each column, so who wrote last is never
                // a matter of clocks; the rows are everybody's.
                let (kind, name, columns) = match r.below(6) {
                    0 => ("account", HOME.to_owned(), 3),
                    1 | 2 => ("signature", format!("own {}", r.below(3)), 3),
                    3 | 4 => ("template", format!("own {}", r.below(3)), 2),
                    _ => ("setting", format!("appearance.test{i}"), 1),
                };
                let column = if columns == 1 { 0 } else { i.min(columns - 1) };
                if columns == 2 && i == 2 {
                    continue;
                }
                let value = format!("#{step:06}");
                if write(d, kind, &name, column, &value, false) {
                    log.push(format!("{step}: {i} writes {kind}/{name}/{column}"));
                    expected.insert(format!("{kind}/{name}/{column}"), value);
                }
            }
            5 => {
                let kind = ["signature", "template"][r.below(2)];
                let (name, value) = (format!("new {step}"), format!("#{step:06}"));
                write(d, kind, &name, 0, &value, true);
                log.push(format!("{step}: {i} makes {kind}/{name}"));
                expected.insert(format!("{kind}/{name}/0"), value);
            }
            6 => {
                let made: Vec<String> = expected
                    .keys()
                    .filter(|k| k.contains("/new "))
                    .cloned()
                    .collect();
                if let Some(key) = (!made.is_empty()).then(|| made[r.below(made.len())].clone()) {
                    let parts: Vec<&str> = key.split('/').collect();
                    if rows(d).contains_key(&key) {
                        delete(d, parts[0], parts[1]);
                        log.push(format!("{step}: {i} deletes {}/{}", parts[0], parts[1]));
                        expected.remove(&key);
                        deleted.push(key);
                    }
                }
            }
            7 => {
                log.push(format!("{step}: {i} looks"));
                look(d, fast && i == 0);
            }
            8 => {
                // A round that goes wrong: it can't write, the answer to
                // what it wrote gets lost, or nothing is deleted.
                look(d, fast && i == 0);
                let (store, pw) = (&d.store, d.secrets());
                let how = r.below(3);
                log.push(format!("{step}: {i} syncs badly ({how})"));
                match how {
                    0 => {
                        let mut t = Broken(t.clone());
                        let _ = space_sync::round(&mut t, store, pw, &d.me, Some(HOME)).await;
                    }
                    1 => {
                        let mut t = LosesAnswer(t.clone());
                        let _ = space_sync::round(&mut t, store, pw, &d.me, Some(HOME)).await;
                    }
                    _ => {
                        let mut t = KeepsAll(t.clone());
                        let r = space_sync::round(&mut t, store, pw, &d.me, Some(HOME)).await;
                        assert!(matches!(r, Ok(Round::Done(r)) if r.refused == 0));
                    }
                }
            }
            9 => {
                // One writes what it read before another did. Rows changed by
                // both at once are told by row, not by column, so each
                // changes its own.
                let other = (i + 1 + r.below(2)) % 3;
                log.push(format!("{step}: {i} syncs slowly, {other} meanwhile"));
                sync(d, &mut t, fast && i == 0).await;
                sync(&devices[other], &mut t, fast && other == 0).await;
                for who in [i, other] {
                    let (name, value) = (format!("own{who}a"), format!("#{step:06} {who}"));
                    write(&devices[who], "label", &name, 0, &value, false);
                    expected.insert(format!("label/{name}/0"), value);
                }
                let before: Vec<String> = t.snapshot().into_iter().map(|(id, _)| id).collect();
                let mut late = fork(&t).await;
                assert!(sync(d, &mut late, fast && i == 0).await.pushed);
                // Twice, so the slow copy is older than the newest.
                sync(&devices[other], &mut t, fast && other == 0).await;
                let (name, value) = (format!("own{other}b"), format!("#{step:06} again"));
                write(&devices[other], "label", &name, 0, &value, false);
                expected.insert(format!("label/{name}/0"), value);
                sync(&devices[other], &mut t, fast && other == 0).await;
                for (_, n) in spaces(&late) {
                    t.put(&n).await.unwrap();
                }
                t.remove(&before).await.unwrap();
            }
            _ => {
                log.push(format!("{step}: {i} syncs"));
                let r = sync(d, &mut t, fast && i == 0).await;
                assert_eq!(r.refused, 0, "seed {seed}:\n{}", log.join("\n"));
            }
        }
        tick().await;
    }
    for _ in 0..3 {
        for (i, d) in devices.iter().enumerate() {
            sync(d, &mut t, fast && i == 0).await;
        }
    }
    let story = || format!("seed {seed}:\n{}", log.join("\n"));
    let all: Vec<Rows> = devices.iter().map(rows).collect();
    assert_eq!(all[0], all[1], "{}", story());
    assert_eq!(all[0], all[2], "{}", story());
    for (k, v) in &expected {
        assert_eq!(all[0].get(k), Some(v), "{k}, {}", story());
    }
    for k in &deleted {
        assert_eq!(all[0].get(k), None, "{k} came back, {}", story());
    }
    for (i, d) in devices.iter().enumerate() {
        let r = sync(d, &mut t, fast && i == 0).await;
        assert!(!r.pushed, "{}", story());
    }
    assert_eq!(spaces(&t).len(), 1, "{}", story());
}

/// Runs the seeds on a few threads: most of the time is waiting for the
/// clock to move.
fn run_all(seeds: std::ops::Range<u64>) {
    let next = std::sync::atomic::AtomicU64::new(seeds.start);
    std::thread::scope(|s| {
        for _ in 0..16 {
            s.spawn(|| loop {
                let seed = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if seed >= seeds.end {
                    return;
                }
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(run(seed));
            });
        }
    });
}

#[test]
fn whatever_the_order_nothing_is_lost_or_doubled() {
    run_all(0..50);
}

/// The same with more orders: `cargo test --test space_random -- --ignored`.
#[test]
#[ignore]
fn many_more_orders() {
    run_all(1_000..1_150);
}
