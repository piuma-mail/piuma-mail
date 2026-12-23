//! Opening the engine, and the thread that does the database's background work.

use std::sync::{Arc, Mutex, OnceLock};

use piuma_core::Store;

use super::connections::{store, Engine, BULK_READERS, ENGINE};
use super::now_secs;
use super::translation::TRANSLATOR;
use super::watchers::watch_account;
use crate::api::engine::{EngineError, ErrorKind};

pub(crate) fn init_app() {
    flutter_rust_bridge::setup_default_user_utils();
    // The bridge's panic hook prints the whole message, and a slicing panic
    // quotes the mail it was cutting: in a release build only "panic at
    // file:line" reaches stderr and logcat; the scrubbed message waits for
    // the next launch to offer a report.
    piuma_core::feedback::install_panic_hook(!cfg!(debug_assertions));
    // The bridge logs everything on Android, and the HTML parser's debug
    // lines carry the text of the mail: only warnings reach the system log
    // in a release build, so other apps and bug reports never see a message.
    log::set_max_level(if cfg!(debug_assertions) {
        log::LevelFilter::Info
    } else {
        log::LevelFilter::Warn
    });
    // After the bridge's hook, and the only place that decides what a
    // panic prints: where it happened, never the text of the mail it was
    // reading (the whole message only in debug builds).
    piuma_core::guard::install();
}

pub(crate) fn open_engine(db_path: String) -> Result<(), EngineError> {
    if ENGINE.get().is_some() {
        return Ok(());
    }
    piuma_core::tls::use_one_crypto_provider();
    piuma_core::guard::install();
    // Before the database: a failure opening it is kept for a report.
    crate::api::feedback::opened(&db_path);
    let store = if db_path == ":memory:" {
        Store::open(&db_path)?
    } else {
        Store::open_file(&db_path)?.0
    };
    // Actions still inside their Undo window when the app quit never
    // happened: show those messages again.
    store.unhide_all()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("piuma-engine")
        .enable_all()
        .build()
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?;
    let open_reader = || {
        (db_path != ":memory:")
            .then(|| Store::open_reader(&db_path).ok())
            .flatten()
            .map(Mutex::new)
    };
    let reader = open_reader();
    let readers = (0..BULK_READERS).filter_map(|_| open_reader()).collect();
    let _ = ENGINE.set(Engine {
        store: Arc::new(Mutex::new(store)),
        reader,
        readers,
        runtime,
    });
    let models = std::path::Path::new(&db_path)
        .parent()
        .map(|d| d.join("translation"))
        .unwrap_or_else(|| "translation".into());
    let _ = TRANSLATOR.set(piuma_core::translate::Translator::new(models));
    crate::api::feedback::opened(&db_path);
    start_maintenance();
    Ok(())
}

/// The thread that does the database's background work: the rest of an
/// account being removed, jobs left by an update, letting go of old
/// whole messages once a day. One short write per step, so syncs and taps
/// get the database in between.
static MAINTENANCE: OnceLock<std::thread::Thread> = OnceLock::new();

/// How long the background work rests between steps...
const MAINTENANCE_PAUSE: std::time::Duration = std::time::Duration::from_millis(25);
/// ...and how often it looks for old whole messages to let go of.
const CLEAN_UP_EVERY: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

fn start_maintenance() {
    if MAINTENANCE.get().is_some() {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("piuma-maintenance".into())
        .spawn(|| {
            // The first look a minute after starting, out of the way.
            let mut clean_up_at = std::time::Instant::now() + std::time::Duration::from_secs(60);
            loop {
                if std::time::Instant::now() >= clean_up_at {
                    clean_up_at = std::time::Instant::now() + CLEAN_UP_EVERY;
                    if let Ok(store) = store() {
                        let _ = store.queue_body_clean_up(now_secs());
                        store.drop_old_update_backup(piuma_core::store::UPDATE_BACKUP_DAYS);
                    }
                }
                let more = match store() {
                    Ok(mut store) => store.maintain().unwrap_or_else(|e| {
                        log::warn!("background work: {e}");
                        false
                    }),
                    Err(_) => false,
                };
                take_restored();
                if more {
                    std::thread::sleep(MAINTENANCE_PAUSE);
                } else {
                    if let Ok(store) = store() {
                        let _ = store.give_back_room(1024);
                    }
                    std::thread::park_timeout(
                        clean_up_at.saturating_duration_since(std::time::Instant::now()),
                    );
                }
            }
        });
    if let Ok(handle) = spawned {
        let _ = MAINTENANCE.set(handle.thread().clone());
    }
}

/// Accounts a removal gave back, because mail written in them hadn't
/// gone (see `Store::maintain`): followed again, and since their password
/// and sign-in went with the removal, the app asks to sign in to them
/// again, as for a password the server refused.
pub(crate) fn take_restored() {
    let restored = match store().and_then(|s| Ok(s.take_restored()?)) {
        Ok(restored) => restored,
        Err(e) => {
            log::warn!("accounts given back: {e}");
            return;
        }
    };
    for back in restored {
        if back.address_taken {
            log::warn!(
                "account {} given back with a placeholder address: another account has its own",
                back.account.0
            );
        }
        let account = store()
            .and_then(|s| Ok(s.accounts()?))
            .map(|accounts| accounts.into_iter().find(|a| a.id == back.account));
        if let Ok(Some(account)) = account {
            // Without a password, its watcher asks to sign in again.
            let _ = watch_account(account);
            crate::background::sign_in_failed(back.account, false);
        }
    }
}

/// Wakes the background work: something was queued for it.
pub(crate) fn kick_maintenance() {
    if let Some(thread) = MAINTENANCE.get() {
        thread.unpark();
    }
}
