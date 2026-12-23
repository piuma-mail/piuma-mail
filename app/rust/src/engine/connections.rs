//! The opened engine and its database connections: one that writes, one for
//! what the app asks while it draws, and two for the longer reads.

use std::sync::{Arc, Mutex, OnceLock};

use piuma_core::{Store, StoreError};

use crate::api::engine::{EngineError, ErrorKind};

pub(crate) struct Engine {
    pub(crate) store: Arc<Mutex<Store>>,
    /// A connection of its own for what the app asks while it draws (the
    /// calls answered on the thread that draws), so neither a sync writing
    /// nor a long count or search ever holds up a frame; none for a
    /// database in memory.
    pub(super) reader: Option<Mutex<Store>>,
    /// Connections for the longer reads, run off the thread that draws:
    /// counts, pages, search. Two, so one long count doesn't hold up the
    /// next page.
    pub(super) readers: Vec<Mutex<Store>>,
    pub(crate) runtime: tokio::runtime::Runtime,
}

pub(super) static ENGINE: OnceLock<Engine> = OnceLock::new();

/// How many connections [`bulk_reader`] keeps.
pub(super) const BULK_READERS: usize = 2;

pub(crate) fn engine() -> Result<&'static Engine, EngineError> {
    ENGINE
        .get()
        .ok_or_else(|| EngineError::new(ErrorKind::NotOpen, "engine not open"))
}

/// Whether [`open_engine`] has finished, asked without an error: every
/// [`EngineError`] lands in the recent log, and code that may run before
/// the engine opens (the reports folder, set first) must not leave a
/// "NotOpen" warning there for nothing.
pub(crate) fn is_open() -> bool {
    ENGINE.get().is_some()
}

pub(crate) fn store() -> Result<StoreGuard<'static>, EngineError> {
    Ok(hold(&engine()?.store)?)
}

/// The database for reading only, for the calls the app makes while it
/// draws a frame: they wait neither for a write nor for a long read.
pub(crate) fn reader() -> Result<StoreGuard<'static>, EngineError> {
    let engine = engine()?;
    Ok(hold(engine.reader.as_ref().unwrap_or(&engine.store))?)
}

/// The database for reading only, for the longer reads the app asks for
/// off the thread that draws (counts, pages, search): the first of the
/// connections kept for them that is free, or, when none is, one this
/// thread doesn't hold already, waited for. Never [`reader`]'s, so the
/// calls made while drawing don't wait on them.
pub(crate) fn bulk_reader() -> Result<StoreGuard<'static>, EngineError> {
    let engine = engine()?;
    let fallback = engine.reader.as_ref().unwrap_or(&engine.store);
    Ok(pick_bulk(&engine.readers, fallback)?)
}

/// [`bulk_reader`]'s choice among `readers`, or `fallback` when there are
/// none (a database in memory).
///
/// The rule: a thread that holds no connection may wait for one; a thread
/// that already holds any (a reader, or the store, `reader`'s connection
/// included) never waits. It takes one that is free right now or gets
/// [`StoreError::HeldHere`]. Two threads each holding one reader and
/// waiting for the other's would otherwise hang for good, and so would one
/// holding the store waiting on a reader whose holder waits for the store.
pub(super) fn pick_bulk<'a>(
    readers: &'a [Mutex<Store>],
    fallback: &'a Mutex<Store>,
) -> Result<StoreGuard<'a>, StoreError> {
    let candidates = if readers.is_empty() {
        std::slice::from_ref(fallback)
    } else {
        readers
    };
    for r in candidates {
        if holds(r) {
            continue;
        }
        match r.try_lock() {
            Ok(guard) => return Ok(StoreGuard::new(r, guard)),
            Err(std::sync::TryLockError::Poisoned(e)) => {
                return Ok(StoreGuard::new(r, e.into_inner()))
            }
            Err(std::sync::TryLockError::WouldBlock) => {}
        }
    }
    let Some(free_here) = candidates.iter().find(|r| !holds(r)) else {
        // Every one held by this thread: a bug, refused as [`hold`] does.
        return hold(&candidates[0]);
    };
    if holds_any() {
        // Busy elsewhere, and waiting while holding one could deadlock.
        let e = StoreError::HeldHere;
        log::warn!("{e} (a bulk read while holding a connection, all busy)");
        return Err(e);
    }
    hold(free_here)
}

thread_local! {
    /// The database connections this thread holds now, by address.
    static HELD_HERE: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn address(m: &Mutex<Store>) -> usize {
    m as *const Mutex<Store> as usize
}

fn holds(m: &Mutex<Store>) -> bool {
    HELD_HERE.with(|h| h.borrow().contains(&address(m)))
}

/// Whether this thread holds any database connection at all.
pub(super) fn holds_any() -> bool {
    HELD_HERE.with(|h| !h.borrow().is_empty())
}

#[cfg(test)]
thread_local! {
    /// Tests of the release behaviour: [`hold`] answers the error instead
    /// of panicking, on this thread only.
    static AS_IN_RELEASE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether asking again for a held connection panics: in debug builds,
/// unless a test asks for the release behaviour.
fn panics_when_held_here() -> bool {
    #[cfg(test)]
    if AS_IN_RELEASE.with(|c| c.get()) {
        return false;
    }
    cfg!(debug_assertions)
}

/// Takes a database connection, waiting for it. A thread asking again for
/// one it already holds would wait for itself forever (std's mutex isn't
/// reentrant): on the thread that draws, the app would freeze for good
/// (an ANR). That is a bug, so it panics in debug
/// builds; a release build answers an error instead of hanging.
///
/// Every lock on a connection in this crate goes through here (or
/// [`pick_bulk`]'s `try_lock`, which also never waits while this thread
/// holds another connection). The locks `piuma_core` takes itself, on the
/// `&Mutex<Store>` handed to it (sync, rules, the outbox, the space sync),
/// are not tracked: core knows nothing of this guard. They are safe as
/// long as no [`StoreGuard`] is held while calling into core with the same
/// connection.
pub(super) fn hold(m: &Mutex<Store>) -> Result<StoreGuard<'_>, StoreError> {
    if holds(m) {
        let e = StoreError::HeldHere;
        if panics_when_held_here() {
            panic!("{e}");
        }
        log::error!("{e}");
        return Err(e);
    }
    Ok(StoreGuard::new(
        m,
        m.lock().unwrap_or_else(|e| e.into_inner()),
    ))
}

/// A database connection held by this thread until dropped; see [`hold`].
pub(crate) struct StoreGuard<'a> {
    guard: std::sync::MutexGuard<'a, Store>,
    at: usize,
}

impl<'a> StoreGuard<'a> {
    fn new(m: &'a Mutex<Store>, guard: std::sync::MutexGuard<'a, Store>) -> Self {
        let at = address(m);
        HELD_HERE.with(|h| h.borrow_mut().push(at));
        StoreGuard { guard, at }
    }
}

impl Drop for StoreGuard<'_> {
    fn drop(&mut self) {
        HELD_HERE.with(|h| {
            let mut h = h.borrow_mut();
            if let Some(i) = h.iter().rposition(|&a| a == self.at) {
                h.swap_remove(i);
            }
        });
    }
}

impl std::ops::Deref for StoreGuard<'_> {
    type Target = Store;
    fn deref(&self) -> &Store {
        &self.guard
    }
}

impl std::ops::DerefMut for StoreGuard<'_> {
    fn deref_mut(&mut self) -> &mut Store {
        &mut self.guard
    }
}

#[cfg(test)]
mod store_guard_tests {
    use super::*;
    use crate::engine::notices::notices_for;
    use crate::engine::now_secs;
    use piuma_core::{notify, AccountId, MessageSummary};
    use std::time::Duration;

    fn connection() -> Mutex<Store> {
        Mutex::new(Store::open(":memory:").unwrap())
    }

    fn arrival() -> notify::Arrival {
        notify::Arrival {
            summary: MessageSummary {
                account: AccountId(1),
                mailbox: "INBOX".into(),
                uid: 1,
                from_name: "Julia".into(),
                from_email: "julia@example.org".into(),
                to: String::new(),
                subject: "Hello".into(),
                preview: String::new(),
                received_at: 1_000,
                flags: Default::default(),
                reply: Default::default(),
                list: Default::default(),
            },
            automated: false,
        }
    }

    #[test]
    fn a_connection_is_taken_again_once_let_go() {
        let (a, b) = (connection(), connection());
        let first = hold(&a).unwrap();
        // Another connection meanwhile: a reader beside the writer.
        let other = hold(&b).unwrap();
        assert!(holds(&a) && holds(&b));
        drop(first);
        assert!(!holds(&a));
        drop(hold(&a).unwrap());
        drop(other);
        assert!(!holds(&b));
    }

    #[test]
    fn a_connection_held_elsewhere_is_waited_for() {
        let a: &'static Mutex<Store> = Box::leak(Box::new(connection()));
        let held = hold(a).unwrap();
        let other = std::thread::spawn(move || hold(a).map(|_| ()).is_ok());
        std::thread::sleep(Duration::from_millis(50));
        drop(held);
        assert!(other.join().unwrap());
    }

    /// Asking again on the thread that holds it would wait forever: in a
    /// debug build it's a panic, so tests catch it.
    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "asked for again")]
    fn a_connection_asked_for_again_by_its_holder_is_refused() {
        let a = connection();
        let _held = hold(&a).unwrap();
        let _ = hold(&a);
    }

    /// The first reader held by this thread: it is passed over for the
    /// other, which is not waited for while busy elsewhere (holding one,
    /// waiting could deadlock) and taken once free.
    #[test]
    fn a_bulk_reader_held_here_is_passed_over_for_one_busy_elsewhere() {
        let readers: &'static [Mutex<Store>] = Box::leak(Box::new([connection(), connection()]));
        let fallback = connection();
        let mine = hold(&readers[0]).unwrap();
        let (taken, on_taken) = std::sync::mpsc::channel();
        let (release, on_release) = std::sync::mpsc::channel::<()>();
        let (released, on_released) = std::sync::mpsc::channel();
        let elsewhere = std::thread::spawn(move || {
            let held = hold(&readers[1]).unwrap();
            taken.send(()).unwrap();
            on_release.recv().unwrap();
            drop(held);
            released.send(()).unwrap();
        });
        on_taken.recv().unwrap();
        assert!(matches!(
            pick_bulk(readers, &fallback),
            Err(StoreError::HeldHere)
        ));
        release.send(()).unwrap();
        on_released.recv().unwrap();
        let picked = pick_bulk(readers, &fallback).unwrap();
        assert_eq!(picked.at, address(&readers[1]));
        assert!(!holds(&fallback));
        drop(picked);
        drop(mine);
        elsewhere.join().unwrap();
    }

    /// Two threads each holding one reader and asking for another: before,
    /// each waited for the other's for good. Now both are refused.
    #[test]
    fn two_threads_each_holding_a_bulk_reader_do_not_deadlock() {
        let readers: &'static [Mutex<Store>] = Box::leak(Box::new([connection(), connection()]));
        let fallback: &'static Mutex<Store> = Box::leak(Box::new(connection()));
        // Both pick while both hold theirs: the first wait comes after
        // each holds one, the second after each has picked.
        let both = std::sync::Arc::new(std::sync::Barrier::new(2));
        let (results, answers) = std::sync::mpsc::channel();
        let threads: Vec<_> = (0..2)
            .map(|i| {
                let (both, results) = (both.clone(), results.clone());
                std::thread::spawn(move || {
                    let _mine = hold(&readers[i]).unwrap();
                    both.wait();
                    let picked = pick_bulk(readers, fallback).map(|g| g.at);
                    results.send(picked).unwrap();
                    both.wait();
                })
            })
            .collect();
        for _ in 0..2 {
            let picked = answers
                .recv_timeout(Duration::from_secs(10))
                .expect("deadlock: a bulk reader was waited for while holding another");
            assert!(matches!(picked, Err(StoreError::HeldHere)));
        }
        for t in threads {
            t.join().unwrap();
        }
    }

    /// The store held, every reader busy elsewhere: refused, not waited for
    /// (the reader's holder may be waiting for the store).
    #[test]
    fn a_bulk_reader_is_not_waited_for_while_the_store_is_held() {
        let readers: &'static [Mutex<Store>] = Box::leak(Box::new([connection()]));
        let store = connection();
        let fallback = connection();
        let (taken, on_taken) = std::sync::mpsc::channel();
        let (release, on_release) = std::sync::mpsc::channel::<()>();
        let elsewhere = std::thread::spawn(move || {
            let _held = hold(&readers[0]).unwrap();
            taken.send(()).unwrap();
            on_release.recv().unwrap();
        });
        on_taken.recv().unwrap();
        let _store = hold(&store).unwrap();
        assert!(matches!(
            pick_bulk(readers, &fallback),
            Err(StoreError::HeldHere)
        ));
        release.send(()).unwrap();
        elsewhere.join().unwrap();
    }

    /// Holding nothing, a thread may wait for a reader busy elsewhere.
    #[test]
    fn a_thread_holding_nothing_gets_a_busy_bulk_reader() {
        let readers: &'static [Mutex<Store>] = Box::leak(Box::new([connection()]));
        let fallback: &'static Mutex<Store> = Box::leak(Box::new(connection()));
        let held = hold(&readers[0]).unwrap();
        // Whether it waits or finds it free, it gets the reader.
        let asker = std::thread::spawn(move || pick_bulk(readers, fallback).map(|g| g.at));
        drop(held);
        assert_eq!(asker.join().unwrap().unwrap(), address(&readers[0]));
    }

    /// Only when this thread holds every reader is it refused.
    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "asked for again")]
    fn bulk_readers_all_held_here_are_refused() {
        let readers = [connection(), connection()];
        let fallback = connection();
        let _a = hold(&readers[0]).unwrap();
        let _b = hold(&readers[1]).unwrap();
        let _ = pick_bulk(&readers, &fallback);
    }

    /// With no readers kept (a database in memory) the fallback is used.
    #[test]
    fn without_bulk_readers_the_fallback_is_used() {
        let fallback = connection();
        let picked = pick_bulk(&[], &fallback).unwrap();
        assert_eq!(picked.at, address(&fallback));
    }

    /// The notices look at the store through [`hold`]: asked by the
    /// thread that holds it, they are refused instead of hanging.
    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "asked for again")]
    fn notices_asked_for_by_the_store_holder_are_refused() {
        let a = connection();
        let _held = hold(&a).unwrap();
        let arrived = [arrival()];
        let _ = notices_for(&arrived, &a);
    }

    /// In a release build the notices asked for by the store's holder are
    /// none, not a hang: [`hold`]'s error, as there, without the panic.
    #[test]
    fn notices_asked_for_by_the_store_holder_are_none_in_release() {
        AS_IN_RELEASE.with(|c| c.set(true));
        let a = connection();
        let mut recent = arrival();
        recent.summary.received_at = now_secs();
        let arrived = [recent];
        // Not held, the same arrival is a notice: the empty answer below
        // is the refusal, not the settings.
        assert!(!notices_for(&arrived, &a).is_empty());
        let _held = hold(&a).unwrap();
        assert!(notices_for(&arrived, &a).is_empty());
        assert!(matches!(hold(&a), Err(StoreError::HeldHere)));
        AS_IN_RELEASE.with(|c| c.set(false));
    }
}
