//! The away message (`RemindAwayPrintToApprove`, section 2): an automatic
//! reply per account that the mail server sends (Sieve for IMAP, JMAP's
//! `VacationResponse`), so it answers with every device off. The login
//! is the account's own, from the keychain.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Mutex;

use flutter_rust_bridge::frb;
use piuma_core::away::{
    self, AwayError, AwayMessage, AwayServer, Due, EndOutcome, Outcome, Stored,
};
use piuma_core::{Account, AccountId};

use super::engine::{engine, reader, store, EngineError, ErrorKind, SyncEvent, SyncEventKind};

/// How often to passively refresh away status from a supported server on sync.
const REFRESH_EVERY: i64 = 15 * 60;
/// How long to wait before re-probing a server known not to support away messages.
const UNSUPPORTED_EVERY: i64 = 24 * 3600;

/// Last local UTC offset reported by the app, for background refreshes when no
/// stored away message exists yet.
static LAST_ZONE: AtomicI32 = AtomicI32::new(0);

/// Last passive status check per account: `(unix_secs, supported)`.
/// Cleared when the account goes offline so reconnect refreshes immediately.
static LAST_CHECK: Mutex<Option<HashMap<i64, (i64, bool)>>> = Mutex::new(None);

/// An account's away message, with its days as "2026-10-27".
#[derive(Debug, Clone)]
pub struct AwayMessageInfo {
    pub enabled: bool,
    /// The first day; None from today.
    pub start: Option<String>,
    /// The last day; None keeps it on until it is turned off.
    pub end: Option<String>,
    pub subject: String,
    pub body: String,
}

impl From<&AwayMessage> for AwayMessageInfo {
    fn from(m: &AwayMessage) -> Self {
        AwayMessageInfo {
            enabled: m.on,
            start: m.start.map(away::iso),
            end: m.end.map(away::iso),
            subject: m.subject.clone(),
            body: m.body.clone(),
        }
    }
}

impl From<AwayMessageInfo> for AwayMessage {
    fn from(m: AwayMessageInfo) -> Self {
        AwayMessage {
            on: m.enabled,
            start: m.start.as_deref().and_then(away::parse_iso),
            end: m.end.as_deref().and_then(away::parse_iso),
            subject: m.subject,
            body: m.body,
        }
    }
}

/// How saving went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AwaySaved {
    /// On the server as set (or kept here until its first day, for a
    /// server that can't tell dates), or off and gone from it.
    Saved,
    /// Another filter of the person's is active on the server: it can't
    /// be on alongside it, and the server was left as it was.
    OtherFilters,
    /// The server no longer takes an away message.
    Unsupported,
}

/// "Away message on for Work until Sun 2 Nov", at the top of the inbox.
#[derive(Debug, Clone)]
pub struct AwayLine {
    pub account_id: i64,
    /// The last day, "2026-11-02"; None until turned off.
    pub end: Option<String>,
}

impl From<AwayError> for EngineError {
    fn from(e: AwayError) -> Self {
        let kind = if e.is_auth() {
            ErrorKind::WrongPassword
        } else if e.is_offline() {
            ErrorKind::Unreachable
        } else {
            ErrorKind::Other
        };
        EngineError::new(kind, e.to_string())
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn account(id: i64) -> Result<Account, EngineError> {
    store()?
        .account(AccountId(id))?
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "no such account"))
}

/// Runs a request to the server on the engine's runtime.
async fn on_runtime<T: Send + 'static>(
    work: impl std::future::Future<Output = Result<T, AwayError>> + Send + 'static,
) -> Result<T, EngineError> {
    engine()?
        .runtime
        .spawn(work)
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
        .map_err(EngineError::from)
}

/// The account's away message, as its server has it; None when the
/// server takes none (no ManageSieve with vacation, or JMAP without
/// `vacationresponse`), and the Settings row is not shown.
/// When the server is temporarily unreachable, returns the last known local
/// copy if one exists (so the Away row does not vanish offline), or returns
/// `ErrorKind::Unreachable` rather than `None`.
pub async fn away_message(
    account_id: i64,
    utc_offset_minutes: i32,
) -> Result<Option<AwayMessageInfo>, EngineError> {
    LAST_ZONE.store(utc_offset_minutes, Ordering::Relaxed);
    let a = account(account_id)?;
    let server = AwayServer::for_account(&a, &crate::login::load(a.id)?);
    let zone = utc_offset_minutes;
    let status = match on_runtime(async move { away::status(&server, zone).await }).await {
        Ok(Some(status)) => status,
        Ok(None) => {
            record_check(a.id.0, false);
            return Ok(None);
        }
        Err(e) if e.kind == ErrorKind::Unreachable => {
            if let Some(cached) = store()?.away_message(a.id)? {
                return Ok(Some(AwayMessageInfo::from(&cached.message)));
            }
            return Err(e);
        }
        Err(e) => return Err(e),
    };
    record_check(a.id.0, true);
    let store = store()?;
    let stored = store.away_message(a.id)?;
    let s = away::merge_status(stored.as_ref(), &status, zone);
    store.set_away_message(a.id, &s)?;
    Ok(Some(AwayMessageInfo::from(&s.message)))
}

/// Sets the account's away message on its server, and keeps it here.
pub async fn set_away_message(
    account_id: i64,
    message: AwayMessageInfo,
    utc_offset_minutes: i32,
) -> Result<AwaySaved, EngineError> {
    LAST_ZONE.store(utc_offset_minutes, Ordering::Relaxed);
    let a = account(account_id)?;
    let m = AwayMessage::from(message);
    let saved = place(&a, &crate::login::load(a.id)?, m, utc_offset_minutes).await?;
    Ok(saved)
}

/// "Turn off", from the line in the inbox.
pub async fn turn_off_away_message(account_id: i64) -> Result<(), EngineError> {
    let a = account(account_id)?;
    let Some(s) = store()?.away_message(a.id)? else {
        return Ok(());
    };
    let m = AwayMessage {
        on: false,
        ..s.message
    };
    place(&a, &crate::login::load(a.id)?, m, s.zone).await?;
    Ok(())
}

async fn place(
    a: &Account,
    password: &piuma_core::Login,
    m: AwayMessage,
    zone: i32,
) -> Result<AwaySaved, EngineError> {
    let addresses = store()?.own_addresses(a.id)?;
    let server = AwayServer::for_account(a, password);
    let today = away::today(now(), zone);
    let wanted = m.clone();
    let (outcome, dates) =
        on_runtime(async move { away::apply(&server, &wanted, &addresses, zone, today).await })
            .await?;
    let (on, placed) = match outcome {
        Outcome::Placed => (m.on, true),
        Outcome::Waiting => (m.on, false),
        Outcome::Removed => (false, false),
        Outcome::OtherFilters | Outcome::Unsupported => (false, false),
    };
    store()?.set_away_message(
        a.id,
        &Stored {
            message: AwayMessage { on, ..m },
            zone,
            placed,
            device_dates: !dates,
        },
    )?;
    Ok(match outcome {
        Outcome::OtherFilters => AwaySaved::OtherFilters,
        Outcome::Unsupported => AwaySaved::Unsupported,
        _ => AwaySaved::Saved,
    })
}

/// The away messages answering now, one line per account at most.
#[frb(sync)]
pub fn away_lines() -> Result<Vec<AwayLine>, EngineError> {
    let now = now();
    Ok(reader()?
        .away_messages()?
        .into_iter()
        .filter(|(_, s)| s.showing(away::today(now, s.zone)))
        .map(|(account, s)| AwayLine {
            account_id: account.0,
            end: s.message.end.map(away::iso),
        })
        .collect())
}

/// Accounts with a change to their away message on the way.
static BUSY: Mutex<Option<HashSet<i64>>> = Mutex::new(None);

fn record_check(account_id: i64, supported: bool) {
    let mut checks = LAST_CHECK.lock().unwrap_or_else(|e| e.into_inner());
    checks
        .get_or_insert_with(HashMap::new)
        .insert(account_id, (now(), supported));
}

/// Called when an account goes offline so the next sync refreshes away status
/// immediately once back online.
pub(crate) fn mark_offline(account_id: i64) {
    if let Some(checks) = LAST_CHECK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
    {
        checks.remove(&account_id);
    }
}

fn should_refresh(account_id: i64, at: i64) -> bool {
    let checks = LAST_CHECK.lock().unwrap_or_else(|e| e.into_inner());
    match checks.as_ref().and_then(|m| m.get(&account_id)) {
        None => true,
        Some(&(last, true)) => at - last >= REFRESH_EVERY,
        Some(&(last, false)) => at - last >= UNSUPPORTED_EVERY,
    }
}

/// Keeps an away message to its days, and refreshes its status on sync /
/// reconnect so an away message set or extended on another device shows up
/// here too. Before auto-removing an expired away message, re-reads the
/// server's live copy so extending on another device is never clobbered.
pub(crate) fn keep_on_time(account: Account, password: piuma_core::Login) {
    let stored = store()
        .ok()
        .and_then(|s| s.away_message(account.id).ok())
        .flatten();
    let at = now();
    let due = stored
        .as_ref()
        .map_or(Due::Nothing, |s| away::due(s, away::today(at, s.zone)));
    if due == Due::Nothing && !should_refresh(account.id.0, at) {
        return;
    }
    {
        let mut busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
        if !busy.get_or_insert_with(HashSet::new).insert(account.id.0) {
            return;
        }
    }
    let Ok(engine) = engine() else {
        if let Some(busy) = BUSY.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            busy.remove(&account.id.0);
        }
        return;
    };
    engine.runtime.spawn(async move {
        let changed = sync_away(&account, &password, stored, due).await;
        if changed {
            crate::engine::watchers::emit(SyncEvent::new(SyncEventKind::Synced, account.id.0));
        }
        if let Some(busy) = BUSY.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            busy.remove(&account.id.0);
        }
    });
}

async fn sync_away(
    account: &Account,
    password: &piuma_core::Login,
    stored: Option<Stored>,
    due: Due,
) -> bool {
    let server = AwayServer::for_account(account, password);
    match (due, stored) {
        (Due::End | Due::Remove, Some(s)) => {
            match away::remove_if_matches(&server, &s.message, s.zone).await {
                Ok((EndOutcome::Removed, dates)) => {
                    record_check(account.id.0, true);
                    let next = Stored {
                        message: AwayMessage {
                            on: false,
                            ..s.message.clone()
                        },
                        zone: s.zone,
                        placed: false,
                        device_dates: !dates,
                    };
                    if let Ok(db) = store() {
                        let _ = db.set_away_message(account.id, &next);
                    }
                    next != s
                }
                Ok((EndOutcome::Changed(live), _)) => {
                    record_check(account.id.0, true);
                    let next = away::merge_status(Some(&s), &live, s.zone);
                    if let Ok(db) = store() {
                        let _ = db.set_away_message(account.id, &next);
                    }
                    next != s
                }
                Ok((EndOutcome::Unsupported, _)) => {
                    record_check(account.id.0, false);
                    let next = Stored {
                        message: AwayMessage {
                            on: false,
                            ..s.message.clone()
                        },
                        zone: s.zone,
                        placed: false,
                        device_dates: s.device_dates,
                    };
                    if let Ok(db) = store() {
                        let _ = db.set_away_message(account.id, &next);
                    }
                    next != s
                }
                Err(_) => false,
            }
        }
        (Due::Place, Some(s)) => {
            // Check live server first so we never clobber an away message
            // already placed or edited on another device.
            match away::status(&server, s.zone).await {
                Ok(Some(live)) if live.placed && live.message.is_some() => {
                    record_check(account.id.0, true);
                    let next = away::merge_status(Some(&s), &live, s.zone);
                    if let Ok(db) = store() {
                        let _ = db.set_away_message(account.id, &next);
                    }
                    next != s
                }
                Ok(Some(_)) => {
                    record_check(account.id.0, true);
                    place(account, password, s.message.clone(), s.zone)
                        .await
                        .is_ok()
                }
                Ok(None) => {
                    record_check(account.id.0, false);
                    false
                }
                Err(_) => false,
            }
        }
        (_, stored) => {
            let zone = stored
                .as_ref()
                .map_or_else(|| LAST_ZONE.load(Ordering::Relaxed), |s| s.zone);
            match away::status(&server, zone).await {
                Ok(Some(live)) => {
                    record_check(account.id.0, true);
                    let next = away::merge_status(stored.as_ref(), &live, zone);
                    if stored.as_ref() != Some(&next) {
                        if let Ok(db) = store() {
                            let _ = db.set_away_message(account.id, &next);
                        }
                        return true;
                    }
                    false
                }
                Ok(None) => {
                    record_check(account.id.0, false);
                    false
                }
                // Transient / offline: keep what we have locally, retry next sync.
                Err(_) => false,
            }
        }
    }
}
