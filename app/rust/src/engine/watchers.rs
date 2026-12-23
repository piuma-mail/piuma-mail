//! The watchers that follow each account, and the events they send the app.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use piuma_core::imap::WatchEvent;
use piuma_core::{remote, Account, AccountId, Store};

use super::connections::{engine, store};
use super::drafting::save_waiting_drafts;
use super::notices::notices_for;
use super::sending::send_outbox;
use crate::api::engine::{EngineError, SyncEvent, SyncEventKind, CERTIFICATE_REFUSED};
use crate::credentials;
use crate::frb_generated::StreamSink;

impl SyncEvent {
    pub(crate) fn new(kind: SyncEventKind, account_id: i64) -> Self {
        SyncEvent {
            kind,
            account_id,
            done: 0,
            total: 0,
            added: 0,
            removed: 0,
            reason: String::new(),
            notices: Vec::new(),
        }
    }
}

/// Starts following every account. Events stream back until the app quits.
/// Where sync events go: the app's latest `start_sync` stream.
static SYNC_SINK: Mutex<Option<Arc<StreamSink<SyncEvent>>>> = Mutex::new(None);

/// Accounts with a watcher running, so none is followed twice.
pub(crate) static WATCHED: Mutex<Vec<i64>> = Mutex::new(Vec::new());

/// How to stop each running watcher, when its account changes or goes.
static WATCHERS: Mutex<Vec<(i64, tokio::task::AbortHandle)>> = Mutex::new(Vec::new());

/// Watchers still waiting for their password, with what the app was told:
/// told again to a new `start_sync` stream, which would miss it otherwise.
static WAITING: Mutex<Vec<(i64, SyncEventKind)>> = Mutex::new(Vec::new());

/// Stops following an account, if it was followed.
pub(crate) fn stop_watching(id: AccountId) {
    // Always WATCHED before WATCHERS, as in watch_account.
    let mut watched = WATCHED.lock().unwrap_or_else(|e| e.into_inner());
    let mut watchers = WATCHERS.lock().unwrap_or_else(|e| e.into_inner());
    for (_, handle) in watchers.iter().filter(|(a, _)| *a == id.0) {
        handle.abort();
    }
    watchers.retain(|(a, _)| *a != id.0);
    watched.retain(|a| *a != id.0);
    WAITING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(a, _)| *a != id.0);
}

/// Keeps what a waiting watcher told the app, or forgets it (`None`).
fn set_waiting(id: i64, kind: Option<SyncEventKind>) {
    let watched = WATCHED.lock().unwrap_or_else(|e| e.into_inner());
    let mut waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner());
    waiting.retain(|(a, _)| *a != id);
    // A watcher stopped meanwhile leaves nothing behind.
    if let Some(kind) = kind.filter(|_| watched.contains(&id)) {
        waiting.push((id, kind));
    }
}

/// Android: tells the app at once that a secret waits for the Keystore.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn secrets_changed(id: AccountId) {
    emit(SyncEvent::new(SyncEventKind::SecretsChanged, id.0));
}

/// Changes a server kept refusing were given up while sent from the app:
/// the app tells the person, as when the watcher gave them up.
pub(crate) fn changes_dropped(id: AccountId, changes: usize) {
    if changes > 0 {
        emit(SyncEvent {
            removed: changes as u32,
            ..SyncEvent::new(SyncEventKind::ChangesDropped, id.0)
        });
    }
}

pub(crate) fn emit(event: SyncEvent) {
    let sink = SYNC_SINK.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(sink) = sink {
        let _ = sink.add(event);
    }
}

pub(crate) fn start_sync(sink: StreamSink<SyncEvent>) -> Result<(), EngineError> {
    *SYNC_SINK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(sink));
    let waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for (id, kind) in waiting {
        emit(SyncEvent::new(kind, id));
    }
    for account in store()?.accounts()? {
        watch_account(account)?;
    }
    Ok(())
}

pub(crate) fn watch_account(account: Account) -> Result<(), EngineError> {
    let engine = engine()?;
    let id = account.id;
    {
        let mut watched = WATCHED.lock().unwrap_or_else(|e| e.into_inner());
        if watched.contains(&id.0) {
            return Ok(());
        }
        watched.push(id.0);
        let store = engine.store.clone();
        let task = engine.runtime.spawn(supervise(account, store));
        let mut watchers = WATCHERS.lock().unwrap_or_else(|e| e.into_inner());
        watchers.retain(|(a, _)| *a != id.0);
        watchers.push((id.0, task.abort_handle()));
    }
    Ok(())
}

/// A watcher that ends for any reason but a refused password (a panic
/// while reading a message, a server that made it give up) is logged and
/// started again, 5 s later, then twice as long each time up to 5
/// minutes, spread a little; one that got through a whole sync round
/// before it ended starts from 5 s again. The same rules as the watcher's
/// own retries (`piuma_core::backoff`), which come first: the watcher
/// only ends after those. The account stays in WATCHED meanwhile, so
/// nothing else starts a second one.
async fn supervise(account: Account, store: Arc<Mutex<Store>>) {
    let id = account.id;
    let certificate = keep_following(
        id,
        |worked| follow(account.clone(), store.clone(), worked),
        RESTART_FIRST,
    )
    .await;
    WATCHED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|a| *a != id.0);
    // The app words a refused certificate as such, not as a password.
    emit(SyncEvent {
        reason: if certificate {
            CERTIFICATE_REFUSED.into()
        } else {
            String::new()
        },
        ..SyncEvent::new(SyncEventKind::SignInFailed, id.0)
    });
    crate::background::sign_in_failed(id, certificate);
}

/// Runs the watcher `start` makes until it ends with a refused password
/// or certificate, starting it again whenever it ends otherwise or
/// panics: after `first`, then longer each time in a row, up to
/// [`RESTART_MOST`]. `start` gets a flag to raise once a sync round went
/// through; then the waits start over. True when it was the certificate.
async fn keep_following<F, Fut>(id: AccountId, mut start: F, first: Duration) -> bool
where
    F: FnMut(Arc<std::sync::atomic::AtomicBool>) -> Fut,
    Fut: std::future::Future<Output = Followed> + Send + 'static,
{
    let mut waits = piuma_core::backoff::Backoff::new(first);
    loop {
        let worked = Arc::new(std::sync::atomic::AtomicBool::new(false));
        // Aborting the supervisor (stop_watching) drops this, which aborts
        // the watcher too.
        let mut follow = AbortOnDrop(tokio::spawn(start(worked.clone())));
        let why = match (&mut follow.0).await {
            Ok(Followed::SignInFailed) => return false,
            Ok(Followed::CertificateRefused) => return true,
            Ok(Followed::Ended(why)) => why,
            Err(e) if e.is_panic() => {
                format!("panic{}", piuma_core::guard::last_panic_place())
            }
            // Cancelled from outside, as when the runtime shuts down.
            Err(_) => "cancelled".into(),
        };
        if worked.load(std::sync::atomic::Ordering::Relaxed) {
            waits.reset();
        }
        let wait = waits.fail(RESTART_MOST);
        piuma_core::feedback::log(
            piuma_core::feedback::Level::Error,
            "sync",
            &format!(
                "account {} watcher stopped ({why}); again in {} s",
                id.0,
                wait.as_secs()
            ),
        );
        tokio::time::sleep(wait).await;
    }
}

/// How a watcher ended.
#[derive(Debug)]
enum Followed {
    /// The server refused the password: it waits for a new one.
    SignInFailed,
    /// The server's certificate was refused: the person has to look at it.
    CertificateRefused,
    /// Anything else, with what happened.
    Ended(String),
}

/// A task aborted when this handle goes.
struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

const RESTART_FIRST: Duration = Duration::from_secs(5);
const RESTART_MOST: Duration = Duration::from_secs(5 * 60);

/// Follows one account until the server refuses its password or the
/// watcher ends, raising `worked` at each sync round that goes through.
async fn follow(
    account: Account,
    store: Arc<Mutex<Store>>,
    worked: Arc<std::sync::atomic::AtomicBool>,
) -> Followed {
    let id = account.id;
    let settings_store = store.clone();
    // A locked/unavailable keychain (or Android credentials not handed
    // over yet) is not a server refusal. Retry without a notification
    // that the password stopped working; stop_watching aborts this
    // wait too.
    let password = wait_for_credentials(
        || crate::login::read(id),
        |kind| {
            set_waiting(id.0, Some(kind));
            emit(SyncEvent::new(kind, id.0));
        },
        HANDOVER,
        backoff(RETRY_FIRST, RETRY_MOST),
    )
    .await;
    set_waiting(id.0, None);
    let (outbox_account, outbox_password) = (account.clone(), password.clone());
    let result = remote::watch(&account, &password, store, move |e| {
        // In touch with the server again: what waits can go.
        if let WatchEvent::Synced { .. } = &e {
            worked.store(true, std::sync::atomic::Ordering::Relaxed);
            save_waiting_drafts(outbox_account.clone(), outbox_password.clone());
            send_outbox(outbox_account.clone(), outbox_password.clone());
            crate::api::away::keep_on_time(outbox_account.clone(), outbox_password.clone());
            crate::api::contacts::after_mail_check(outbox_account.clone(), outbox_password.clone());
        }
        emit(match e {
            WatchEvent::Progress { done, total, .. } => SyncEvent {
                done: done as u32,
                total: total as u32,
                ..SyncEvent::new(SyncEventKind::Progress, id.0)
            },
            WatchEvent::Synced { report, .. } => {
                crate::background::signed_in(id);
                let notices = notices_for(&report.arrived, &settings_store);
                // With Android's background service on, it shows
                // them; the app does not.
                crate::background::push(&notices);
                SyncEvent {
                    added: report.added as u32,
                    removed: report.removed as u32,
                    notices,
                    ..SyncEvent::new(SyncEventKind::Synced, id.0)
                }
            }
            WatchEvent::Offline { reason, .. } => {
                crate::api::away::mark_offline(id.0);
                SyncEvent {
                    reason,
                    ..SyncEvent::new(SyncEventKind::Offline, id.0)
                }
            }
            WatchEvent::Dropped { changes, .. } => SyncEvent {
                removed: changes as u32,
                ..SyncEvent::new(SyncEventKind::ChangesDropped, id.0)
            },
        });
    })
    .await;
    match result {
        // A refused password, or a certificate other than the one
        // trusted: the person has to act, through the same notice, in
        // words that say which.
        Err(e) if e.is_certificate() => Followed::CertificateRefused,
        Err(e) if e.is_auth() => Followed::SignInFailed,
        Err(e) => Followed::Ended(e.to_string()),
        Ok(()) => Followed::Ended("finished".into()),
    }
}

/// How long Android's app or service may take to hand the passwords over
/// at start, before a missing one means signing in again. Elsewhere the
/// keychain answers at once.
const HANDOVER: Duration = Duration::from_secs(if cfg!(target_os = "android") { 60 } else { 0 });

/// Retries reading a password 5 s later, then twice as long each time up
/// to 5 minutes, so a locked keychain doesn't ask to be unlocked every
/// few seconds.
const RETRY_FIRST: Duration = Duration::from_secs(5);
const RETRY_MOST: Duration = Duration::from_secs(5 * 60);

fn backoff(first: Duration, most: Duration) -> impl Iterator<Item = Duration> + Clone {
    std::iter::successors(Some(first), move |d| Some((*d * 2).min(most)))
}

/// Waits for an account's password, telling `report` each change: Offline
/// while the keychain can't answer (or Android hasn't handed it over yet),
/// SignInFailed once it is missing. Local credential failures never
/// establish that the server refused it: the app asks to sign in again,
/// but no notification says the password stopped working.
async fn wait_for_credentials<T>(
    mut load: impl FnMut() -> Result<T, credentials::Unreadable>,
    mut report: impl FnMut(SyncEventKind),
    handover: Duration,
    mut retry: impl Iterator<Item = Duration>,
) -> T {
    let since = tokio::time::Instant::now();
    let mut reported = None;
    loop {
        let early = handover.saturating_sub(since.elapsed());
        let (state, wait) = match load() {
            Ok(password) => return password,
            Err(credentials::Unreadable::Absent) if early.is_zero() => {
                (SyncEventKind::SignInFailed, None)
            }
            // Look again when the handover is over, not later.
            Err(credentials::Unreadable::Absent) => (SyncEventKind::Offline, Some(early)),
            Err(credentials::Unreadable::Unavailable(_)) => (SyncEventKind::Offline, None),
        };
        if reported != Some(state) {
            report(state);
            reported = Some(state);
        }
        let next = retry.next().unwrap_or(RETRY_MOST);
        tokio::time::sleep(wait.map_or(next, |w| next.min(w))).await;
    }
}

#[cfg(test)]
mod watcher_supervision_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn a_watcher_that_panics_or_ends_is_started_again() {
        piuma_core::guard::install();
        let runs = Arc::new(AtomicUsize::new(0));
        let counted = runs.clone();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(keep_following(
            AccountId(7),
            move |_| {
                let run = counted.fetch_add(1, Ordering::SeqCst);
                async move {
                    match run {
                        0 => panic!("a message tripped the reader"),
                        1 => Followed::Ended("server gave up".into()),
                        _ => Followed::SignInFailed,
                    }
                }
            },
            Duration::from_millis(1),
        ));
        assert_eq!(runs.load(Ordering::SeqCst), 3);
        let log = piuma_core::feedback::recent_log();
        assert!(log.contains("watcher stopped (panic"), "{log}");
        assert!(!log.contains("tripped"), "{log}");
    }

    /// Adapted from #76's test of the same name: since restarts start over
    /// after a sync round that went through, not after a run of a given
    /// length, a watcher that ran a long time without completing a round
    /// keeps the growing wait, and the next one that completes a round
    /// brings back the first wait.
    #[test]
    fn a_watcher_that_ran_long_restarts_from_the_first_wait() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap();
        let starts = Arc::new(Mutex::new(Vec::new()));
        let seen = starts.clone();
        let first = Duration::from_secs(5);
        runtime.block_on(keep_following(
            AccountId(10),
            move |worked| {
                let mut starts = seen.lock().unwrap();
                starts.push(tokio::time::Instant::now());
                let run = starts.len();
                async move {
                    match run {
                        // Ends at once.
                        1 => Followed::Ended("gone".into()),
                        // Runs an hour without a round: no reset.
                        2 => {
                            tokio::time::sleep(Duration::from_secs(3600)).await;
                            Followed::Ended("gone after a while".into())
                        }
                        // Runs an hour and gets through a round: reset.
                        3 => {
                            tokio::time::sleep(Duration::from_secs(3600)).await;
                            worked.store(true, Ordering::Relaxed);
                            Followed::Ended("gone after a round".into())
                        }
                        _ => Followed::SignInFailed,
                    }
                }
            },
            first,
        ));
        let starts = starts.lock().unwrap();
        assert_eq!(starts.len(), 4);
        // The wait between a run's end and the next start.
        let wait = |i: usize, ran: u64| (starts[i + 1] - starts[i]).as_secs_f64() - ran as f64;
        // 5 s, then 10 s even after an hour's run, then 5 s after a round;
        // each ±20 %.
        assert!((4.0..=6.0).contains(&wait(0, 0)), "{starts:?}");
        assert!((8.0..=12.0).contains(&wait(1, 3600)), "{starts:?}");
        assert!((4.0..=6.0).contains(&wait(2, 3600)), "{starts:?}");
    }

    #[test]
    fn stopping_the_supervisor_stops_the_watcher() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_time()
            .build()
            .unwrap();
        let alive = Arc::new(AtomicUsize::new(0));
        let inside = alive.clone();
        runtime.block_on(async move {
            let task = tokio::spawn(keep_following(
                AccountId(8),
                move |_| {
                    let inside = inside.clone();
                    async move {
                        inside.fetch_add(1, Ordering::SeqCst);
                        let _guard = Bye(inside);
                        std::future::pending::<Followed>().await
                    }
                },
                Duration::from_millis(1),
            ));
            while alive.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            task.abort();
            let _ = task.await;
            // The watcher was dropped with its supervisor.
            for _ in 0..1000 {
                if alive.load(Ordering::SeqCst) == 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            assert_eq!(alive.load(Ordering::SeqCst), 0);
        });
    }

    /// Restarts in a row wait longer each time; one after a watcher that
    /// got through a sync round is quick again.
    #[test]
    fn restarts_wait_longer_until_a_round_goes_through() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap();
        let starts = Arc::new(Mutex::new(Vec::new()));
        let seen = starts.clone();
        runtime.block_on(keep_following(
            AccountId(9),
            move |worked| {
                let mut starts = seen.lock().unwrap();
                starts.push(tokio::time::Instant::now());
                let run = starts.len();
                async move {
                    match run {
                        // The third run gets through a round, then ends.
                        3 => {
                            worked.store(true, Ordering::Relaxed);
                            Followed::Ended("server gave up".into())
                        }
                        5 => Followed::SignInFailed,
                        _ => Followed::Ended("server gave up".into()),
                    }
                }
            },
            Duration::from_secs(5),
        ));
        let starts = starts.lock().unwrap();
        let gaps: Vec<f64> = starts
            .windows(2)
            .map(|w| (w[1] - w[0]).as_secs_f64())
            .collect();
        assert_eq!(gaps.len(), 4);
        // 5 s, 10 s, then 5 s again after the round, then 10 s; ±20 %.
        assert!((4.0..=6.0).contains(&gaps[0]), "{gaps:?}");
        assert!((8.0..=12.0).contains(&gaps[1]), "{gaps:?}");
        assert!((4.0..=6.0).contains(&gaps[2]), "{gaps:?}");
        assert!((8.0..=12.0).contains(&gaps[3]), "{gaps:?}");
    }

    struct Bye(Arc<AtomicUsize>);

    impl Drop for Bye {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
mod credential_recovery_tests {
    use super::*;
    use crate::api::engine::ErrorKind;
    use crate::engine::startup::{open_engine, take_restored};
    use std::cell::Cell;

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
    }

    fn memory_keychain() {
        std::env::set_var("PIUMA_TEST_MEMORY_KEYCHAIN", "1");
    }

    #[test]
    fn unavailable_credentials_retry_until_readable_without_auth_failure() {
        let mut attempts = 0;
        let mut reports = Vec::new();
        let password = runtime().block_on(wait_for_credentials(
            || {
                attempts += 1;
                if attempts < 4 {
                    Err(credentials::Unreadable::Unavailable(EngineError::new(
                        ErrorKind::Keychain,
                        "temporarily locked",
                    )))
                } else {
                    Ok("test credential".to_owned())
                }
            },
            |kind| reports.push(kind),
            Duration::ZERO,
            backoff(Duration::from_millis(1), Duration::from_millis(2)),
        ));
        assert_eq!(password, "test credential");
        assert_eq!(attempts, 4);
        // A locked keychain never asks to sign in again.
        assert_eq!(reports, [SyncEventKind::Offline]);
    }

    #[test]
    fn a_missing_password_asks_to_sign_in_again_until_it_comes() {
        memory_keychain();
        let id = AccountId(9_001);
        credentials::forget(id);
        let asked = Cell::new(false);
        let mut reports = Vec::new();
        let password = runtime().block_on(wait_for_credentials(
            || {
                if asked.get() {
                    // Signed in again, or handed over late.
                    credentials::save(id, "test credential").unwrap();
                }
                credentials::read(id)
            },
            |kind| {
                asked.set(kind == SyncEventKind::SignInFailed);
                reports.push(kind);
            },
            Duration::from_millis(20),
            backoff(Duration::from_millis(1), Duration::from_millis(4)),
        ));
        assert_eq!(password, "test credential");
        // Offline while the handover may still come, then sign in again.
        assert_eq!(
            reports,
            [SyncEventKind::Offline, SyncEventKind::SignInFailed]
        );
        credentials::forget(id);
    }

    #[test]
    fn retries_back_off_up_to_five_minutes() {
        let secs: Vec<u64> = backoff(RETRY_FIRST, RETRY_MOST)
            .take(9)
            .map(|d| d.as_secs())
            .collect();
        assert_eq!(secs, [5, 10, 20, 40, 80, 160, 300, 300, 300]);
    }

    #[test]
    fn an_account_a_removal_gives_back_asks_to_sign_in_again() {
        memory_keychain();
        open_engine(":memory:".into()).unwrap();
        let id = store()
            .unwrap()
            .add_account(&Account {
                id: AccountId(0),
                name: "Home".into(),
                email: "given.back@studio.it".into(),
                sender_name: "Matteo".into(),
                color: "#3451D1".into(),
                kind: piuma_core::AccountKind::Jmap {
                    session_url: "https://jmap.studio.invalid/session".into(),
                    username: "matteo".into(),
                },
            })
            .unwrap();
        {
            let mut store = store().unwrap();
            store.start_removing_account(id).unwrap();
            // A draft kept for it before the removal went on.
            store
                .keep_waiting_draft(
                    &piuma_core::store::WaitingDraft {
                        id: 0,
                        account: id,
                        raw: b"Subject: Plans\r\n\r\nHi".to_vec(),
                        message_id: "<plans@studio.it>".into(),
                        earlier: None,
                        signature: None,
                        version: 0,
                    },
                    None,
                    100,
                )
                .unwrap();
            store.maintain_all().unwrap();
            assert!(store.accounts().unwrap().iter().any(|a| a.id == id));
        }
        take_restored();
        let asked = || {
            WAITING
                .lock()
                .unwrap()
                .contains(&(id.0, SyncEventKind::SignInFailed))
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !asked() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(asked());
        stop_watching(id);
    }

    #[test]
    fn a_watcher_waiting_for_its_password_stops_cleanly() {
        memory_keychain();
        open_engine(":memory:".into()).unwrap();
        let id = store()
            .unwrap()
            .add_account(&Account {
                id: AccountId(0),
                name: "Work".into(),
                email: "matteo@studio.it".into(),
                sender_name: "Matteo".into(),
                color: "#3451D1".into(),
                kind: piuma_core::AccountKind::Jmap {
                    session_url: "https://jmap.studio.invalid/session".into(),
                    username: "matteo".into(),
                },
            })
            .unwrap();
        let account = store()
            .unwrap()
            .accounts()
            .unwrap()
            .into_iter()
            .find(|a| a.id == id)
            .unwrap();
        watch_account(account).unwrap();
        let asked = || {
            WAITING
                .lock()
                .unwrap()
                .contains(&(id.0, SyncEventKind::SignInFailed))
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !asked() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(asked());
        // Asked in the app only: not recorded as the server's refusal.
        let told = store()
            .unwrap()
            .setting(&format!("sign_in.told.{}", id.0))
            .unwrap();
        assert!(told.is_none_or(|v| v.is_empty()));
        stop_watching(id);
        assert!(!WATCHED.lock().unwrap().contains(&id.0));
        assert!(!WATCHERS.lock().unwrap().iter().any(|(a, _)| *a == id.0));
        assert!(!WAITING.lock().unwrap().iter().any(|(a, _)| *a == id.0));
    }
}
