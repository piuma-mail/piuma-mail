//! The away message (`RemindAwayPrintToApprove`, section 2): an automatic
//! reply per account that the mail server sends (Sieve for IMAP, JMAP's
//! `VacationResponse`), so it answers with every device off. The login
//! is the account's own, from the keychain.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

use flutter_rust_bridge::frb;
use piuma_core::away::{
    self, AwayError, AwayMessage, AwayServer, Due, EndOutcome, Outcome, Stored,
};
use piuma_core::sieve::SieveError;
use piuma_core::{Account, AccountId};

use super::engine::{engine, reader, store, EngineError, ErrorKind, SyncEvent, SyncEventKind};

/// How often to passively refresh away status from a supported server on sync.
const REFRESH_EVERY: i64 = 15 * 60;
/// How long to wait before re-probing a server known not to support away messages.
const UNSUPPORTED_EVERY: i64 = 24 * 3600;
/// How long a successful mail sync keeps an account marked "online" when
/// distinguishing a firewall-dropped port 4190 timeout from being offline.
const ONLINE_TTL: i64 = 10 * 60;

/// Sentinel indicating the app has not yet reported the device's local UTC offset.
const ZONE_UNSET: i32 = i32::MIN;

/// Last local UTC offset reported by the app (minutes east of UTC), set at
/// startup via [`set_away_timezone`]. Never defaults to UTC 0: background
/// adoption refuses to store a zone until initialized.
static LAST_ZONE: AtomicI32 = AtomicI32::new(ZONE_UNSET);

/// Last passive status check per account: `(unix_secs, supported)`.
/// Cleared when the account goes offline so reconnect refreshes immediately.
static LAST_CHECK: Mutex<Option<HashMap<i64, (i64, bool)>>> = Mutex::new(None);

/// Accounts whose mail server recently synced successfully: `account_id -> unix_secs`.
/// Expires after [`ONLINE_TTL`] so a stale online marker from before losing
/// network never caches a transient ManageSieve timeout as unsupported.
static ONLINE: Mutex<Option<HashMap<i64, i64>>> = Mutex::new(None);

/// Cooldown per account when auto-end (`Due::End`) was deferred (e.g. JMAP
/// non-midnight `toDate` still active, or Sieve script with unknown zone),
/// preventing background sync from re-hitting the server on every tick.
static END_DEFER: Mutex<Option<HashMap<i64, i64>>> = Mutex::new(None);

/// Monotonic per-account write generation bumped whenever the user saves or
/// turns off an away message, so an in-flight background [`sync_away`] can
/// never overwrite a freshly saved change.
static GENERATION: Mutex<Option<HashMap<i64, u64>>> = Mutex::new(None);

/// Per-account async lock serializing foreground away saves (`set_away_message`,
/// `turn_off_away_message`) with background [`sync_away`] operations (`place`,
/// `remove_if_matches`, `status`) so server writes and store updates never race.
static ACCOUNT_LOCKS: Mutex<Option<HashMap<i64, Arc<tokio::sync::Mutex<()>>>>> = Mutex::new(None);

/// Tells the engine the device's current local UTC offset in minutes east of
/// UTC (called at app startup so background away sync never assumes UTC).
#[frb(sync)]
pub fn set_away_timezone(utc_offset_minutes: i32) {
    LAST_ZONE.store(utc_offset_minutes, Ordering::Relaxed);
}

fn known_zone() -> Option<i32> {
    let z = LAST_ZONE.load(Ordering::Relaxed);
    (z != ZONE_UNSET).then_some(z)
}

fn account_lock(account_id: i64) -> Arc<tokio::sync::Mutex<()>> {
    let mut map = ACCOUNT_LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    map.get_or_insert_with(HashMap::new)
        .entry(account_id)
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

fn generation_of(account_id: i64) -> u64 {
    GENERATION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(&account_id).copied())
        .unwrap_or(0)
}

fn bump_generation(account_id: i64) -> u64 {
    let mut map = GENERATION.lock().unwrap_or_else(|e| e.into_inner());
    let entry = map
        .get_or_insert_with(HashMap::new)
        .entry(account_id)
        .or_insert(0);
    *entry += 1;
    *entry
}

fn is_online(account_id: i64, at: i64) -> bool {
    ONLINE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|map| map.get(&account_id).copied())
        .is_some_and(|last| at >= last && at - last <= ONLINE_TTL)
}

fn mark_online(account_id: i64) {
    mark_online_at(account_id, now());
}

fn mark_online_at(account_id: i64, at: i64) {
    ONLINE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(account_id, at);
}

fn defer_end(account_id: i64, at: i64) {
    END_DEFER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(account_id, at);
}

fn clear_end_defer(account_id: i64) {
    if let Some(map) = END_DEFER.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        map.remove(&account_id);
    }
}

fn is_end_deferred(account_id: i64, at: i64) -> bool {
    END_DEFER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|map| map.get(&account_id).copied())
        .is_some_and(|last| at >= last && at - last < REFRESH_EVERY)
}

fn is_cached_unsupported(account_id: i64, at: i64) -> bool {
    LAST_CHECK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(&account_id).copied())
        .is_some_and(|(last, supported)| !supported && at - last < UNSUPPORTED_EVERY)
}

fn is_sieve_timeout(e: &AwayError) -> bool {
    matches!(e, AwayError::Sieve(SieveError::Timeout))
}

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

/// Runs a request to the server on the engine's runtime, preserving the raw
/// [`AwayError`] so callers can inspect `SieveError::Timeout` etc.
async fn on_runtime_raw<T: Send + 'static>(
    work: impl std::future::Future<Output = Result<T, AwayError>> + Send + 'static,
) -> Result<Result<T, AwayError>, EngineError> {
    engine()?
        .runtime
        .spawn(work)
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))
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
    set_away_timezone(utc_offset_minutes);
    let a = account(account_id)?;
    let cached = store()?.away_message(a.id)?;
    // If we recently confirmed this host has no ManageSieve/vacation (e.g.
    // Gmail/Outlook/Yahoo/Fastmail IMAP timing out on port 4190 while mail
    // is reachable), avoid repeating a 15-second probe.
    if cached.is_none() && is_cached_unsupported(a.id.0, now()) {
        return Ok(None);
    }
    let gen = generation_of(a.id.0);
    let server = AwayServer::for_account(&a, &crate::login::load(a.id)?);
    let zone = utc_offset_minutes;
    let status = match on_runtime_raw(async move { away::status(&server, zone).await }).await? {
        Ok(Some(status)) => status,
        Ok(None) => {
            record_check(a.id.0, false);
            return Ok(None);
        }
        Err(ref raw) if cached.is_none() && is_online(a.id.0, now()) && is_sieve_timeout(raw) => {
            // Mail itself recently synced, yet port 4190 silently dropped
            // packets: treat ManageSieve as unsupported on this server for 24 h.
            record_check(a.id.0, false);
            return Ok(None);
        }
        Err(raw) => {
            let e = EngineError::from(raw);
            if e.kind == ErrorKind::Unreachable {
                if let Some(c) = cached {
                    return Ok(Some(AwayMessageInfo::from(&c.message)));
                }
            }
            return Err(e);
        }
    };
    record_check(a.id.0, true);
    let store = store()?;
    // If the user saved a new away message while this read was in flight,
    // return their freshly saved copy rather than overwriting it.
    if generation_of(a.id.0) != gen {
        if let Some(latest) = store.away_message(a.id)? {
            return Ok(Some(AwayMessageInfo::from(&latest.message)));
        }
    }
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
    set_away_timezone(utc_offset_minutes);
    clear_end_defer(account_id);
    bump_generation(account_id);
    let lock = account_lock(account_id);
    let _guard = lock.lock().await;
    let a = account(account_id)?;
    let m = AwayMessage::from(message);
    let saved = place(&a, &crate::login::load(a.id)?, m, utc_offset_minutes).await?;
    bump_generation(account_id);
    Ok(saved)
}

/// "Turn off", from the line in the inbox.
pub async fn turn_off_away_message(account_id: i64) -> Result<(), EngineError> {
    clear_end_defer(account_id);
    bump_generation(account_id);
    let lock = account_lock(account_id);
    let _guard = lock.lock().await;
    let a = account(account_id)?;
    let Some(s) = store()?.away_message(a.id)? else {
        return Ok(());
    };
    let m = AwayMessage {
        on: false,
        ..s.message
    };
    place(&a, &crate::login::load(a.id)?, m, s.zone).await?;
    bump_generation(account_id);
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
    clear_end_defer(account_id);
    if let Some(online) = ONLINE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        online.remove(&account_id);
    }
    if let Some(checks) = LAST_CHECK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
    {
        // Keep known-unsupported entries across brief offline blips so hosts
        // that drop port 4190 (Gmail/Outlook/Yahoo) aren't re-probed every time.
        if checks
            .get(&account_id)
            .is_some_and(|&(_, supported)| supported)
        {
            checks.remove(&account_id);
        }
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

/// Writes `next` to the store ONLY if no foreground save (`set_away_message` /
/// `turn_off_away_message`) bumped the account's generation since `expected_gen`.
fn commit_if_current(account_id: AccountId, expected_gen: u64, next: &Stored) -> bool {
    let Ok(db) = store() else {
        return false;
    };
    if generation_of(account_id.0) != expected_gen {
        return false;
    }
    db.set_away_message(account_id, next).is_ok()
}

/// Keeps an away message to its days, and refreshes its status on sync /
/// reconnect so an away message set or extended on another device shows up
/// here too. Before auto-removing an expired away message, re-reads the
/// server's live copy so extending on another device is never clobbered.
pub(crate) fn keep_on_time(account: Account, password: piuma_core::Login) {
    mark_online(account.id.0);
    let stored = store()
        .ok()
        .and_then(|s| s.away_message(account.id).ok())
        .flatten();
    let at = now();
    let due = stored
        .as_ref()
        .map_or(Due::Nothing, |s| away::due(s, away::today(at, s.zone)));
    let end_deferred = due == Due::End && is_end_deferred(account.id.0, at);
    if (due == Due::Nothing || end_deferred) && !should_refresh(account.id.0, at) {
        return;
    }
    // Never adopt a brand-new remote away message before the app has reported
    // the device's local timezone offset (avoids assuming UTC 0).
    if stored.is_none() && known_zone().is_none() {
        return;
    }
    {
        let mut busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
        if !busy.get_or_insert_with(HashSet::new).insert(account.id.0) {
            return;
        }
    }
    let gen = generation_of(account.id.0);
    let Ok(engine) = engine() else {
        if let Some(busy) = BUSY.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            busy.remove(&account.id.0);
        }
        return;
    };
    engine.runtime.spawn(async move {
        let changed = sync_away(&account, &password, gen).await;
        if changed {
            crate::engine::watchers::emit(SyncEvent::new(SyncEventKind::Synced, account.id.0));
        }
        if let Some(busy) = BUSY.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            busy.remove(&account.id.0);
        }
    });
}

async fn sync_away(account: &Account, password: &piuma_core::Login, gen: u64) -> bool {
    let lock = account_lock(account.id.0);
    let _guard = lock.lock().await;
    if generation_of(account.id.0) != gen {
        return false;
    }
    let stored = store()
        .ok()
        .and_then(|s| s.away_message(account.id).ok())
        .flatten();
    let at = now();
    let due = stored
        .as_ref()
        .map_or(Due::Nothing, |s| away::due(s, away::today(at, s.zone)));
    let server = AwayServer::for_account(account, password);
    match (due, stored) {
        (Due::End | Due::Remove, Some(s)) => {
            match away::remove_if_matches(&server, &s.message, s.zone, at).await {
                Ok((EndOutcome::Removed, dates)) => {
                    clear_end_defer(account.id.0);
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
                    commit_if_current(account.id, gen, &next) && next != s
                }
                Ok((EndOutcome::Changed(live), _)) => {
                    record_check(account.id.0, true);
                    let next = away::merge_status(Some(&s), &live, s.zone);
                    // If auto-end is still due (e.g. JMAP non-midnight toDate
                    // still active or Sieve script with unknown zone), back off
                    // for REFRESH_EVERY instead of polling every sync.
                    if away::due(&next, away::today(now(), next.zone)) == Due::End {
                        defer_end(account.id.0, now());
                    } else {
                        clear_end_defer(account.id.0);
                    }
                    commit_if_current(account.id, gen, &next) && next != s
                }
                Ok((EndOutcome::Unsupported, _)) => {
                    clear_end_defer(account.id.0);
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
                    commit_if_current(account.id, gen, &next) && next != s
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
                    commit_if_current(account.id, gen, &next) && next != s
                }
                Ok(Some(_)) => {
                    record_check(account.id.0, true);
                    if generation_of(account.id.0) != gen {
                        return false;
                    }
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
            let zone = match stored.as_ref() {
                Some(s) => s.zone,
                None => match known_zone() {
                    Some(z) => z,
                    None => return false,
                },
            };
            match away::status(&server, zone).await {
                Ok(Some(live)) => {
                    record_check(account.id.0, true);
                    let next = away::merge_status(stored.as_ref(), &live, zone);
                    if stored.as_ref() != Some(&next) {
                        return commit_if_current(account.id, gen, &next);
                    }
                    false
                }
                Ok(None) => {
                    record_check(account.id.0, false);
                    false
                }
                // Mail just synced (server is online), yet ManageSieve port
                // 4190 timed out and we've never seen ManageSieve here: back
                // off for 24 h (Gmail, Outlook, Yahoo, Fastmail IMAP).
                Err(ref e) if stored.is_none() && is_sieve_timeout(e) => {
                    record_check(account.id.0, false);
                    false
                }
                // Transient / offline: keep what we have locally, retry next sync.
                Err(_) => false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timezone_starts_unset_and_generation_prevents_stale_overwrite() {
        LAST_ZONE.store(ZONE_UNSET, Ordering::Relaxed);
        assert_eq!(known_zone(), None);
        set_away_timezone(60);
        assert_eq!(known_zone(), Some(60));
        set_away_timezone(-300);
        assert_eq!(known_zone(), Some(-300));

        std::env::set_var("PIUMA_TEST_MEMORY_KEYCHAIN", "1");
        super::super::engine::open_engine(":memory:".into()).unwrap();
        let db = store().unwrap();
        let id = db
            .add_account(&Account {
                id: AccountId(0),
                name: "AwayRace".into(),
                email: "away-race@example.org".into(),
                sender_name: String::new(),
                color: String::new(),
                kind: piuma_core::AccountKind::Jmap {
                    session_url: "https://api.example.org/jmap/session".into(),
                    username: "away-race@example.org".into(),
                },
            })
            .unwrap();
        let fresh = Stored {
            message: AwayMessage {
                on: true,
                start: None,
                end: Some(20_750),
                subject: "Fresh".into(),
                body: "New text".into(),
            },
            zone: 60,
            placed: true,
            device_dates: false,
        };
        let stale = Stored {
            message: AwayMessage {
                on: false,
                start: None,
                end: Some(20_740),
                subject: "Old".into(),
                body: "Old text".into(),
            },
            zone: 60,
            placed: false,
            device_dates: false,
        };
        let bg_gen = generation_of(id.0);
        db.set_away_message(id, &fresh).unwrap();
        drop(db);
        bump_generation(id.0);

        assert!(!commit_if_current(id, bg_gen, &stale));
        assert_eq!(store().unwrap().away_message(id).unwrap(), Some(fresh));

        // Online marker expires after ONLINE_TTL.
        mark_online_at(id.0, 1_000);
        assert!(is_online(id.0, 1_000 + ONLINE_TTL));
        assert!(!is_online(id.0, 1_000 + ONLINE_TTL + 1));

        // Deferred auto-end respects REFRESH_EVERY cooldown.
        defer_end(id.0, 2_000);
        assert!(is_end_deferred(id.0, 2_000 + REFRESH_EVERY - 1));
        assert!(!is_end_deferred(id.0, 2_000 + REFRESH_EVERY));
        clear_end_defer(id.0);
        assert!(!is_end_deferred(id.0, 2_000));
    }
}
