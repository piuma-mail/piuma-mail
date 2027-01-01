//! Devices & sync, as on `SyncToApprove`, `Groups` and `PairPhone`: the
//! encrypted space in a hidden folder of one mailbox, the devices linked
//! to it, and pairing a new one with a code or the recovery phrase.

use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use flutter_rust_bridge::frb;
use piuma_core::oauth::Stored;
use piuma_core::pair_qr::{self, Invite, INVITE_TTL};
use piuma_core::remote::Remote;
use piuma_core::space::{self, Device, Key, Pairing, SpaceError};
use piuma_core::space_sync::{self, Folder, Follow, Me, Round, SyncError};
use piuma_core::store::{Held, SecretIn};
use piuma_core::StoreError;
use piuma_core::{Account, AccountId, AccountKind};
use tokio::sync::watch;

use super::accounts::remove_account;
use super::contacts::contacts_key;
use super::engine::{
    add_checked_account, engine, reader, store, watch_account, AccountInfo, EngineError, ErrorKind,
};
use crate::credentials::{self, Unreadable};

/// Where this device's secret is kept, in the keychain.
const SECRET: &str = "space-device";

// This device's own settings; `space.` ones never travel in the space.
const DEVICE: &str = "space.device";
const HOME: &str = "space.home";
/// What the old format kept of the last round; gone with it.
const SEEN: &str = "space.seen";
const DEVICES: &str = "space.devices";
const SYNCED_AT: &str = "space.synced_at";
/// Unix seconds of the last full sync round (excluding fingerprint-only
/// fast-path skips) so the hourly `last_seen` heartbeat is never starved.
const FULL_SYNCED_AT: &str = "space.full_synced_at";
const LAST_ERROR: &str = "space.last_error";
const LAST_ERROR_AT: &str = "space.last_error_at";
const LAST_ATTEMPT: &str = "space.last_attempt";
const IDENTITY_LOST: &str = "space.identity_lost";

/// Fast-path refresh window: matches `space_sync::TOUCH_EVERY` (60 min)
/// so the first round at or after the 1-hour mark runs a full round that
/// actually updates `last_seen` on the space (rather than waking early,
/// skipping the `last_seen` push, and resetting the window).
const FINGERPRINT_TOUCH_WINDOW: i64 = space_sync::TOUCH_EVERY;

/// One device linked to the space.
#[derive(Debug, Clone)]
pub struct SyncDevice {
    pub id: String,
    pub name: String,
    /// "laptop", "phone" or "tablet".
    pub kind: String,
    /// Unix seconds.
    pub last_seen: i64,
    pub this_device: bool,
}

/// What Settings › Devices & sync shows.
#[derive(Debug, Clone)]
pub struct SyncInfo {
    /// The address whose mailbox holds the space; None while sync is off.
    pub home: Option<String>,
    /// The last round that reached the space, in Unix seconds.
    pub synced_at: Option<i64>,
    pub devices: Vec<SyncDevice>,
    /// The last round found an older copy of the space and left it out.
    pub rollback: bool,
    /// The space was written by a newer version of Piuma: this device
    /// takes changes in but sends none until it is updated.
    pub outdated: bool,
    /// Accounts removed on another device that wait for the person here.
    pub held: Vec<HeldAccount>,
    /// The recovery phrase changed in a merge (two devices unlinked at
    /// once, or a device turned sync off), and the person hasn't seen the
    /// new one yet.
    pub recovery_changed: bool,
    /// This device was syncing with an older version of Piuma: it takes
    /// and sends nothing until the person confirms it with the recovery
    /// phrase or a code from a linked device.
    pub unverified: bool,
    /// Two devices removed each other (their names): sync stopped here
    /// until this device is linked again.
    pub conflict: Vec<String>,
    /// Another device removed this one (its name): sync stopped here, and
    /// what this device trusts stays until the person links it again or
    /// turns sync off here.
    pub unlinked: Option<String>,
    /// After unlinking a device: the mailboxes whose passwords it still
    /// knows, until the person says they changed them. Urgent: until the
    /// space's own mailbox password changes, it can still write there.
    pub exposed: Vec<String>,
    /// The unlinked device's name, for the same notice.
    pub exposed_device: String,
    /// The mailbox that holds the space is not set up on this device (for
    /// example, another device relocated the space there).
    pub home_missing: bool,
    /// This device's keychain secret is missing or changed while sync is
    /// configured: sync paused without overwriting the space until linked
    /// again.
    pub identity_lost: bool,
    /// Significant clock skew (>10 min) was detected on the last round.
    pub clock_skew: bool,
    /// The system keychain was unavailable when sync tried to start; will
    /// retry automatically.
    pub keychain_unavailable: bool,
    /// Last sync round error kind tag ("offline", "wrong_password",
    /// "keychain", "no_keyring", "no_space", "rollback", "outdated",
    /// "other"), if the most recent attempt failed.
    pub last_error: Option<String>,
    /// Unix seconds of the last failed sync attempt.
    pub last_error_at: Option<i64>,
}

/// An account another device removed, kept here until the person says:
/// what would go with it.
#[derive(Debug, Clone)]
pub struct HeldAccount {
    pub account_id: i64,
    pub email: String,
    /// Emails waiting to be sent.
    pub outbox: u32,
    /// Drafts waiting to be uploaded.
    pub drafts: u32,
    /// Changes waiting for the server.
    pub pending: u32,
    /// Its mailbox holds the space.
    pub home: bool,
}

impl From<Held> for HeldAccount {
    fn from(h: Held) -> Self {
        HeldAccount {
            account_id: h.account.0,
            email: h.email,
            outbox: h.outbox,
            drafts: h.drafts,
            pending: h.pending,
            home: h.home,
        }
    }
}

/// After unlinking a device: the new recovery phrase, and the mailboxes
/// whose passwords that device still knows.
#[derive(Debug, Clone)]
pub struct UnlinkResult {
    pub phrase: String,
    /// Addresses whose password to change, so the device is locked out of
    /// the mailboxes too.
    pub exposed: Vec<String>,
}

/// A new device asking to be linked.
#[derive(Debug, Clone)]
pub struct PairAsk {
    pub id: String,
    pub name: String,
    pub kind: String,
    /// When it asked, in Unix seconds; it expires five minutes later.
    pub at: i64,
}

/// A password the app keeps itself (Android, in its Keystore): `key` as
/// the keychain names it, like `account-3`, plus its space `gid` and
/// expected `digest` so the app confirms durable storage via
/// [`sync_confirm_secrets`].
#[derive(Debug, Clone)]
pub struct KeptSecret {
    pub key: String,
    pub value: String,
    pub gid: String,
    pub digest: String,
}

/// Confirmation that a secret from [`KeptSecret`] was durably written to
/// the Android Keystore.
#[derive(Debug, Clone)]
pub struct ConfirmedSecret {
    pub gid: String,
    pub digest: String,
}

/// Outcome of turning sync off on this device.
#[derive(Debug, Clone)]
pub struct TurnOffResult {
    /// Whether the remote space was notified (false when turned off locally
    /// while offline, signed out, or with the home account missing).
    pub notified_remote: bool,
    /// Whether this was the last device and the remote space was deleted.
    pub was_last: bool,
}

/// What a sync round did.
#[derive(Debug, Clone)]
pub struct SyncRound {
    /// Another device's changes came in.
    pub took: bool,
    /// Another device unlinked this one: sync stopped here, and Devices &
    /// sync says who did it ([SyncInfo::unlinked]).
    pub unlinked: bool,
    pub requests: Vec<PairAsk>,
    /// Android only: passwords that came in, for the app to keep.
    pub keep: Vec<KeptSecret>,
    /// Accounts removed on another device, so removed here too.
    pub removed: Vec<i64>,
    /// Accounts removed on another device that wait for the person here.
    pub held: Vec<HeldAccount>,
    /// An older copy of the space was found and left out.
    pub rollback: bool,
    /// The space was written by a newer version of Piuma.
    pub outdated: bool,
    /// This device must be confirmed first (see [SyncInfo::unverified]).
    pub unverified: bool,
    /// Two devices removed each other (see [SyncInfo::conflict]).
    pub conflict: bool,
    /// This device's keychain secret changed or is missing (see
    /// [SyncInfo::identity_lost]).
    pub identity_lost: bool,
    /// Significant clock skew was detected (see [SyncInfo::clock_skew]).
    pub clock_skew: bool,
}

/// What "We found your space" shows before the space is open.
#[derive(Debug, Clone)]
pub struct SpaceFound {
    pub accounts: u32,
    pub groups: u32,
    pub signatures: u32,
    pub updated_at: i64,
    pub devices: Vec<SyncDevice>,
}

/// A device that just joined the space.
#[derive(Debug, Clone)]
pub struct Joined {
    /// Android only: passwords that came in, for the app to keep.
    pub keep: Vec<KeptSecret>,
}

impl From<SyncError> for EngineError {
    fn from(e: SyncError) -> Self {
        let kind = match &e {
            SyncError::Remote(_) => {
                let SyncError::Remote(e) = e else {
                    unreachable!()
                };
                return e.into();
            }
            SyncError::Space(SpaceError::Phrase | SpaceError::Sealed) => ErrorKind::WrongPhrase,
            SyncError::PhraseReplaced => ErrorKind::OldPhrase,
            SyncError::Unlinked(_) => ErrorKind::NotLinked,
            SyncError::Space(SpaceError::Code) => ErrorKind::WrongCode,
            SyncError::Space(SpaceError::NotLinked) => ErrorKind::NotLinked,
            SyncError::NoSpace => ErrorKind::NoSpace,
            SyncError::Expired => ErrorKind::Expired,
            SyncError::Refused => ErrorKind::Refused,
            SyncError::Taken => ErrorKind::Taken,
            SyncError::Rollback => ErrorKind::Rollback,
            SyncError::Space(SpaceError::Newer) => ErrorKind::Outdated,
            SyncError::Conflict(_) => ErrorKind::Conflict,
            SyncError::IdentityLost => ErrorKind::Keychain,
            SyncError::Store(StoreError::Unsent { .. }) => ErrorKind::Unsent,
            _ => ErrorKind::Other,
        };
        EngineError::new(kind, e.to_string())
    }
}

/// One sync step at a time on this device.
static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Monotonic identifier for each join attempt so an exiting join never
/// clears a newer join's cancellation handle.
static JOIN_SEQ: AtomicU64 = AtomicU64::new(1);

/// Cancels only the connect/waiting phase of an in-progress pairing; cleared
/// once applying the space begins so accounts are never left half-populated.
/// Uses a sticky `watch::Sender<bool>` so cancellation is never missed between
/// `select!` steps.
static JOIN_CANCEL: Mutex<Option<(u64, watch::Sender<bool>)>> = Mutex::new(None);

fn install_join_cancel() -> (u64, watch::Receiver<bool>) {
    let id = JOIN_SEQ.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = watch::channel(false);
    let prev = JOIN_CANCEL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace((id, tx));
    if let Some((_, old_tx)) = prev {
        let _ = old_tx.send(true);
    }
    (id, rx)
}

fn clear_join_cancel(id: u64) {
    let mut guard = JOIN_CANCEL.lock().unwrap_or_else(|e| e.into_inner());
    if guard.as_ref().is_some_and(|(k, _)| *k == id) {
        *guard = None;
    }
}

/// Disarms cancellation for join `id` atomically before apply begins.
/// Returns `false` if cancellation was already requested.
fn disarm_join_cancel(id: u64, rx: &watch::Receiver<bool>) -> bool {
    let mut guard = JOIN_CANCEL.lock().unwrap_or_else(|e| e.into_inner());
    let cancelled = *rx.borrow();
    if guard.as_ref().is_some_and(|(k, _)| *k == id) {
        *guard = None;
    }
    !cancelled
}

/// Set when the system keychain could not be reached at startup; cleared
/// once [`sync_identity`] succeeds.
static KEYCHAIN_UNAVAILABLE: AtomicBool = AtomicBool::new(false);

/// Last seen folder fingerprint `(home_email, fingerprint, had_requests)`
/// for skipping unchanged full downloads on periodic rounds.
static LAST_FINGERPRINT: Mutex<Option<(String, String, bool)>> = Mutex::new(None);

fn clear_fingerprint() {
    *LAST_FINGERPRINT.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn error_tag(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::Unreachable => "offline",
        ErrorKind::WrongPassword => "wrong_password",
        ErrorKind::Keychain => "keychain",
        ErrorKind::NoKeyring => "no_keyring",
        ErrorKind::NoSpace => "no_space",
        ErrorKind::Rollback => "rollback",
        ErrorKind::Outdated => "outdated",
        ErrorKind::Conflict => "conflict",
        ErrorKind::NotLinked => "not_linked",
        ErrorKind::Certificate => "certificate",
        ErrorKind::InsecureConnection => "insecure",
        _ => "other",
    }
}

fn record_error(kind: ErrorKind) {
    if let Ok(s) = store() {
        let now = space::now().to_string();
        let _ = s.set_setting(LAST_ERROR, error_tag(kind));
        let _ = s.set_setting(LAST_ERROR_AT, &now);
        let _ = s.set_setting(LAST_ATTEMPT, &now);
    }
}

fn clear_error() {
    if let Ok(s) = store() {
        let _ = s.remove_setting(LAST_ERROR);
        let _ = s.remove_setting(LAST_ERROR_AT);
        let _ = s.set_setting(LAST_ATTEMPT, &space::now().to_string());
    }
}

fn setting(key: &str) -> Result<Option<String>, EngineError> {
    Ok(reader()?.setting(key)?)
}

fn set(key: &str, value: &str) -> Result<(), EngineError> {
    Ok(store()?.set_setting(key, value)?)
}

/// This device, as the space knows it; reads the secret using
/// [`credentials::read_secret`] so a locked/unavailable keychain is
/// distinguished from a missing secret.
fn me() -> Result<Me, EngineError> {
    let secret = match credentials::read_secret(SECRET) {
        Ok(hex) => Key::from_hex(&hex)
            .ok_or_else(|| EngineError::new(ErrorKind::Keychain, "invalid device secret"))?,
        Err(Unreadable::Absent) => {
            return Err(EngineError::new(ErrorKind::Keychain, "no device secret"))
        }
        Err(Unreadable::Unavailable(e)) => {
            KEYCHAIN_UNAVAILABLE.store(true, Ordering::Relaxed);
            return Err(e);
        }
    };
    KEYCHAIN_UNAVAILABLE.store(false, Ordering::Relaxed);
    let saved = setting(DEVICE)?.unwrap_or_default();
    let mut parts = saved.splitn(3, '\t');
    let (Some(id), Some(name), Some(kind)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(EngineError::new(ErrorKind::Other, "no device identity"));
    };
    Ok(Me {
        device: Device {
            id: id.to_owned(),
            name: name.to_owned(),
            kind: kind.to_owned(),
            last_seen: 0,
            public: space::public_key(&secret),
            sign: space::sign_public(&secret),
        },
        secret,
    })
}

/// Names this device for the space (at start, from what the app knows of
/// it), making its secret the first time. Runs off the UI thread because
/// reading/writing the system keychain is blocking I/O.
///
/// Never regenerates the device secret on a transient keychain failure
/// (`Unreadable::Unavailable`), and never silently overwrites a missing
/// secret while sync is already configured (instead flags `identity_lost`
/// so the person is asked to link again).
pub async fn sync_identity(name: String, kind: String) -> Result<Option<String>, EngineError> {
    let eng = engine()?;
    eng.runtime
        .spawn_blocking(move || sync_identity_blocking(name, kind))
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
}

fn sync_identity_blocking(name: String, kind: String) -> Result<Option<String>, EngineError> {
    let mut made = None;
    let home_configured = setting(HOME)?.is_some();
    match credentials::read_secret(SECRET) {
        Ok(hex) if Key::from_hex(&hex).is_some() => {
            KEYCHAIN_UNAVAILABLE.store(false, Ordering::Relaxed);
            if setting(IDENTITY_LOST)?.is_some() {
                let _ = store()?.remove_setting(IDENTITY_LOST);
            }
        }
        Err(Unreadable::Unavailable(e)) => {
            KEYCHAIN_UNAVAILABLE.store(true, Ordering::Relaxed);
            return Err(e);
        }
        Err(Unreadable::Absent) | Ok(_) => {
            KEYCHAIN_UNAVAILABLE.store(false, Ordering::Relaxed);
            if home_configured {
                // Sync is already configured on this device, yet its key is
                // genuinely missing or unreadable: pause and ask to link
                // again instead of generating a mismatched key.
                set(IDENTITY_LOST, "1")?;
                return Ok(None);
            }
            let secret = Key::generate().to_hex();
            if let Err(e) = credentials::save_key(SECRET, &secret) {
                if matches!(e.kind, ErrorKind::Keychain | ErrorKind::NoKeyring) {
                    KEYCHAIN_UNAVAILABLE.store(true, Ordering::Relaxed);
                }
                return Err(e);
            }
            made = Some(secret);
        }
    }
    let id = match setting(DEVICE)? {
        Some(saved) => saved.split('\t').next().unwrap_or_default().to_owned(),
        None => space::new_device_id(),
    };
    let clean = |s: &str| s.replace(['\t', '\n'], " ").trim().to_owned();
    set(DEVICE, &format!("{id}\t{}\t{}", clean(&name), clean(&kind)))?;
    Ok(if cfg!(target_os = "android") {
        made
    } else {
        None
    })
}

/// Generates a fresh device id and secret in the keychain before
/// re-linking a device whose sync key was lost ([SyncInfo::identity_lost]).
/// Returns the new secret on Android so the app saves it to the Keystore.
pub async fn sync_reset_identity() -> Result<Option<String>, EngineError> {
    let eng = engine()?;
    eng.runtime
        .spawn_blocking(move || {
            let saved = setting(DEVICE)?.unwrap_or_default();
            let mut parts = saved.splitn(3, '\t');
            let _old_id = parts.next();
            let name = parts.next().unwrap_or("This device").to_owned();
            let kind = parts.next().unwrap_or("laptop").to_owned();
            let secret = Key::generate().to_hex();
            if let Err(e) = credentials::save_key(SECRET, &secret) {
                if matches!(e.kind, ErrorKind::Keychain | ErrorKind::NoKeyring) {
                    KEYCHAIN_UNAVAILABLE.store(true, Ordering::Relaxed);
                }
                return Err(e);
            }
            KEYCHAIN_UNAVAILABLE.store(false, Ordering::Relaxed);
            let id = space::new_device_id();
            set(DEVICE, &format!("{id}\t{name}\t{kind}"))?;
            let _ = store()?.remove_setting(IDENTITY_LOST);
            Ok(if cfg!(target_os = "android") {
                Some(secret)
            } else {
                None
            })
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
}

/// Android only: hands over this device's secret, kept in the Keystore,
/// before [sync_identity].
#[frb(sync)]
pub fn remember_sync_secret(secret: String) {
    #[cfg(target_os = "android")]
    credentials::remember_key(SECRET, &secret);
    #[cfg(not(target_os = "android"))]
    let _ = secret;
}

/// Confirms secrets that were durably written to the Android Keystore,
/// clearing them from pending secrets so scans resume watching them.
pub async fn sync_confirm_secrets(confirmed: Vec<ConfirmedSecret>) -> Result<(), EngineError> {
    if confirmed.is_empty() {
        return Ok(());
    }
    let pairs: Vec<(String, String)> = confirmed.into_iter().map(|c| (c.gid, c.digest)).collect();
    let eng = engine()?;
    eng.runtime
        .spawn_blocking(move || {
            space_sync::confirm_secrets(&eng.store, &pairs)?;
            Ok(())
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
}

#[frb(sync)]
pub fn sync_info() -> Result<SyncInfo, EngineError> {
    // Use the read-only connection in a single lock so the UI thread never
    // blocks behind background writers or keychain I/O.
    let db = reader()?;
    let this = db
        .setting(DEVICE)?
        .and_then(|d| d.split('\t').next().map(str::to_owned))
        .unwrap_or_default();
    let devices = db
        .setting(DEVICES)?
        .map(|s| {
            s.lines()
                .filter_map(|line| {
                    let mut p = line.splitn(4, '\t');
                    let (id, kind, seen, name) = (p.next()?, p.next()?, p.next()?, p.next()?);
                    Some(SyncDevice {
                        this_device: id == this,
                        id: id.to_owned(),
                        name: name.to_owned(),
                        kind: kind.to_owned(),
                        last_seen: seen.parse().ok()?,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let home = db.setting(HOME)?;
    let last_error = db.setting(LAST_ERROR)?.filter(|s| !s.is_empty());
    let last_error_at = db.setting(LAST_ERROR_AT)?.and_then(|s| s.parse().ok());
    let identity_lost_flag = db.setting(IDENTITY_LOST)?.is_some();
    let mut info = SyncInfo {
        home: home.clone(),
        synced_at: db.setting(SYNCED_AT)?.and_then(|s| s.parse().ok()),
        devices,
        rollback: false,
        outdated: false,
        held: Vec::new(),
        recovery_changed: false,
        unverified: false,
        conflict: Vec::new(),
        unlinked: None,
        exposed: Vec::new(),
        exposed_device: String::new(),
        home_missing: false,
        identity_lost: identity_lost_flag,
        clock_skew: false,
        keychain_unavailable: KEYCHAIN_UNAVAILABLE.load(Ordering::Relaxed),
        last_error,
        last_error_at,
    };
    let Some(home_email) = home.as_deref() else {
        return Ok(info);
    };
    let accounts = db.accounts()?;
    info.home_missing = !accounts
        .iter()
        .any(|a| a.email.eq_ignore_ascii_case(home_email));
    let local = match db.space_local() {
        Ok(l) => l,
        // What this device kept of the space doesn't read: it trusts
        // nothing, and is confirmed again like an older version's.
        Err(StoreError::SpaceState(_)) => {
            info.unverified = true;
            return Ok(info);
        }
        Err(e) => return Err(e.into()),
    };
    info.held = held_here_in(&db, &accounts, Some(home_email), &local)?;
    info.rollback = local.refused > 0;
    info.outdated = local.outdated;
    info.recovery_changed = local.recovery_changed;
    info.unverified = !local.trust.verified();
    info.identity_lost |= local.identity_lost;
    info.clock_skew = local.clock_skew;
    info.conflict = local
        .conflict
        .iter()
        .map(|id| {
            info.devices
                .iter()
                .find(|d| &d.id == id)
                .map_or_else(|| id.clone(), |d| d.name.clone())
        })
        .collect();
    if !local.unlinked.is_empty() {
        info.unlinked = Some(
            info.devices
                .iter()
                .find(|d| d.id == local.unlinked)
                .map_or_else(|| local.unlinked.clone(), |d| d.name.clone()),
        );
    }
    info.exposed = local.exposed;
    info.exposed_device = local.exposed_device;
    Ok(info)
}

/// The accounts whose removal waits for the person, read from an already
/// held store guard.
fn held_here_in(
    db: &piuma_core::Store,
    accounts: &[Account],
    home: Option<&str>,
    local: &piuma_core::space_merge::Local,
) -> Result<Vec<HeldAccount>, EngineError> {
    let mut out = Vec::new();
    for a in accounts {
        if db
            .account_gid(a.id)?
            .is_some_and(|g| local.held.contains_key(&g))
        {
            let (outbox, drafts, pending) = db.account_waiting(a.id)?;
            out.push(HeldAccount {
                account_id: a.id.0,
                home: home.is_some_and(|h| h.eq_ignore_ascii_case(&a.email)),
                email: a.email.clone(),
                outbox,
                drafts,
                pending,
            });
        }
    }
    Ok(out)
}

/// The accounts whose mailbox can hold the space: all of them, IMAP and
/// JMAP alike.
#[frb(sync)]
pub fn sync_homes() -> Result<Vec<i64>, EngineError> {
    Ok(reader()?.accounts()?.into_iter().map(|a| a.id.0).collect())
}

/// Whether this device changed something the space carries since the
/// last round, without going to the server; false while sync is off.
/// Runs off the UI thread so Keychain I/O and scanning never block UI.
pub async fn sync_dirty() -> Result<bool, EngineError> {
    let eng = engine()?;
    eng.runtime
        .spawn_blocking(move || {
            if setting(HOME)?.is_none() {
                return Ok(false);
            }
            let secrets = passwords()?;
            let me = me()?;
            Ok(space_sync::dirty(&eng.store, &secrets, &me)?)
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
}

/// Runs `f` on the engine's runtime, one sync step at a time.
async fn run<T, F>(f: F) -> Result<T, EngineError>
where
    T: Send + 'static,
    F: Future<Output = Result<T, EngineError>> + Send + 'static,
{
    engine()?
        .runtime
        .spawn(async move {
            let _one = ONE.lock().await;
            f.await
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
}

fn account(id: AccountId) -> Result<Account, EngineError> {
    reader()?
        .account(id)?
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "no such account"))
}

async fn connect(account: &Account) -> Result<Remote, EngineError> {
    let login = crate::login::load(account.id)?;
    Ok(Remote::open(account, &login).await?)
}

/// The mailbox that holds the space.
async fn home() -> Result<(Remote, String), EngineError> {
    let email = setting(HOME)?.ok_or_else(|| EngineError::new(ErrorKind::NotLinked, "off"))?;
    let account = account_at(&email)?
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "the space's account is gone"))?;
    Ok((connect(&account).await?, email))
}

fn account_at(email: &str) -> Result<Option<Account>, EngineError> {
    Ok(reader()?
        .accounts()?
        .into_iter()
        .find(|a| a.email.eq_ignore_ascii_case(email)))
}

/// Where following the notes of a space that moved came to.
enum Followed {
    /// The mailbox of this address, with a space this device goes on with.
    There(Box<Remote>, String),
    /// This address's, which isn't an account here.
    NoAccount(String),
    /// One with no space this device can go on with, which must not become
    /// the one it writes to.
    Nowhere,
}

/// How many moves are followed in one round.
const MOVES: usize = 8;

/// Follows the note that says the space went to `email`'s mailbox, and any
/// it left there when it moved on.
async fn followed(email: &str, me: &Me) -> Result<Followed, EngineError> {
    let store = &engine()?.store;
    let mut email = email.to_owned();
    for _ in 0..MOVES {
        let Some(account) = account_at(&email)? else {
            return Ok(Followed::NoAccount(email));
        };
        let mut there = connect(&account).await?;
        match space_sync::follows(&mut Folder::new(&mut there, &email), store, me).await? {
            Follow::Here => return Ok(Followed::There(Box::new(there), email)),
            Follow::Moved(to) => email = to,
            Follow::No => break,
        }
    }
    Ok(Followed::Nowhere)
}

/// Every account, calendar, and separate address-book password this device
/// has. Collects IDs under a brief read lock and drops the guard before any
/// blocking keychain I/O.
fn passwords() -> Result<Vec<(String, String)>, EngineError> {
    let (accounts, calendar_ids, contact_account_ids) = {
        let db = reader()?;
        let accounts: Vec<(AccountId, String)> = db
            .accounts()?
            .into_iter()
            .map(|a| (a.id, a.email))
            .collect();
        let calendar_ids: Vec<i64> = db.calendar_sources()?.into_iter().map(|s| s.id).collect();
        let mut contact_ids: Vec<i64> = db
            .address_books(None)?
            .into_iter()
            .filter(|b| !b.username.is_empty())
            .filter_map(|b| b.account.map(|a| a.0))
            .collect();
        contact_ids.sort_unstable();
        contact_ids.dedup();
        (accounts, calendar_ids, contact_ids)
    };
    let mut out: Vec<(String, String)> = accounts
        .into_iter()
        .filter_map(|(id, email)| Some((email, credentials::load(id).ok()?)))
        // An OAuth sign-in stays on this device: its refresh token never
        // travels, and the other device signs in on its own.
        .filter(|(_, secret)| !Stored::is_stored(secret))
        .collect();
    // Connected calendars with a password of their own.
    for id in calendar_ids {
        let key = credentials::calendar_key(id);
        if let Ok(password) = credentials::load_key(&key) {
            out.push((format!("{KEPT_KEY}{key}"), password));
        }
    }
    // Separate address-book sign-ins ("Use another sign-in").
    for id in contact_account_ids {
        let key = contacts_key(id);
        if let Ok(password) = credentials::load_key(&key) {
            out.push((format!("{KEPT_KEY}{key}"), password));
        }
    }
    Ok(out)
}

/// Marks a password in the space that isn't an account's, by its key in
/// the keychain, e.g. "secret:calendar-3" or "secret:contacts-2".
const KEPT_KEY: &str = "secret:";

/// Keeps what this device now knows of the space: its devices, for
/// Devices & sync.
fn remember(space: &space::Space) -> Result<(), EngineError> {
    let devices: Vec<String> = space
        .content
        .devices
        .iter()
        .map(|d| {
            format!(
                "{}\t{}\t{}\t{}",
                d.id,
                d.kind,
                d.last_seen,
                d.name.replace(['\t', '\n'], " ")
            )
        })
        .collect();
    set(DEVICES, &devices.join("\n"))?;
    let now = space::now().to_string();
    set(SYNCED_AT, &now)?;
    set(FULL_SYNCED_AT, &now)
}

/// Keeps passwords that came in from the space and follows their accounts.
/// Each secret is confirmed via [`space_sync::confirm_secrets`] ONLY after
/// its durable keychain write succeeds (or, on Android, returned in
/// `KeptSecret` so the app confirms after writing to Android Keystore).
/// A failure writing one secret leaves it in `pending_secrets` for retry
/// on the next round instead of letting an old password overwrite the space.
fn took(secrets: Vec<SecretIn>) -> Result<Vec<KeptSecret>, EngineError> {
    let mut keep = Vec::new();
    let mut confirmed: Vec<(String, String)> = Vec::new();
    for secret in secrets {
        match secret {
            // Never a sign-in token from the space (no device sends one),
            // and never a password over an account that signs in with a
            // provider's page here: that sign-in stays.
            SecretIn::Account {
                gid,
                digest,
                value: password,
                ..
            } if Stored::is_stored(&password) => {
                confirmed.push((gid, digest));
            }
            SecretIn::Account {
                gid,
                digest,
                account: id,
                ..
            } if credentials::read(id).is_ok_and(|s| Stored::is_stored(&s)) => {
                confirmed.push((gid, digest));
            }
            SecretIn::Account {
                gid,
                digest,
                account: id,
                value: password,
            } => match credentials::save(id, &password) {
                Ok(()) => {
                    if cfg!(target_os = "android") {
                        keep.push(KeptSecret {
                            key: format!("account-{}", id.0),
                            value: password,
                            gid,
                            digest,
                        });
                    } else {
                        confirmed.push((gid, digest));
                    }
                }
                Err(e) => {
                    piuma_core::feedback::log(
                        piuma_core::feedback::Level::Warn,
                        "space",
                        &format!(
                            "failed to write synced account password to keychain; will retry: {e}"
                        ),
                    );
                }
            },
            SecretIn::Calendar {
                gid,
                digest,
                source: id,
                value: password,
            } => {
                let key = credentials::calendar_key(id);
                match credentials::save_key(&key, &password) {
                    Ok(()) => {
                        if cfg!(target_os = "android") {
                            keep.push(KeptSecret {
                                key,
                                value: password,
                                gid,
                                digest,
                            });
                        } else {
                            confirmed.push((gid, digest));
                        }
                    }
                    Err(e) => {
                        piuma_core::feedback::log(
                            piuma_core::feedback::Level::Warn,
                            "space",
                            &format!(
                                "failed to write synced calendar password to keychain; will retry: {e}"
                            ),
                        );
                    }
                }
            }
            SecretIn::Contacts {
                gid,
                digest,
                account: id,
                value: password,
            } => {
                let key = contacts_key(id.0);
                match credentials::save_key(&key, &password) {
                    Ok(()) => {
                        if cfg!(target_os = "android") {
                            keep.push(KeptSecret {
                                key,
                                value: password,
                                gid,
                                digest,
                            });
                        } else {
                            confirmed.push((gid, digest));
                        }
                    }
                    Err(e) => {
                        piuma_core::feedback::log(
                            piuma_core::feedback::Level::Warn,
                            "space",
                            &format!(
                                "failed to write synced address-book password to keychain; will retry: {e}"
                            ),
                        );
                    }
                }
            }
        }
    }
    if !confirmed.is_empty() {
        space_sync::confirm_secrets(&engine()?.store, &confirmed)?;
    }
    let accounts = reader()?.accounts()?;
    for a in accounts {
        watch_account(a)?;
    }
    Ok(keep)
}

/// Turns sync on, with the space in `account_id`'s mailbox. Returns the
/// recovery phrase, to be shown once. Unless `overwrite` is true, refuses
/// with [`ErrorKind::Taken`] if the mailbox already holds a space.
pub async fn sync_turn_on(account_id: i64, overwrite: bool) -> Result<String, EngineError> {
    let account = account(AccountId(account_id))?;
    run(async move {
        let me = me()?;
        let mut imap = connect(&account).await?;
        let mut folder = Folder::new(&mut imap, &account.email);
        let store = &engine()?.store;
        let (recovery, space) =
            space_sync::create(&mut folder, store, passwords()?, &me, overwrite).await?;
        set(HOME, &account.email)?;
        super::engine::store()?.remove_setting(SEEN)?;
        let _ = super::engine::store()?.remove_setting(IDENTITY_LOST);
        clear_error();
        clear_fingerprint();
        remember(&space)?;
        Ok(recovery.phrase())
    })
    .await
}

/// Moves the space to `account_id`'s mailbox, from Devices & sync. The
/// other devices follow on their next round; nobody pairs again.
pub async fn sync_move(account_id: i64) -> Result<(), EngineError> {
    let account = account(AccountId(account_id))?;
    run(async move {
        let me = me()?;
        let (mut from, mailbox) = home().await?;
        if mailbox.eq_ignore_ascii_case(&account.email) {
            return Ok(());
        }
        let mut to = connect(&account).await?;
        let space = space_sync::relocate(
            &mut Folder::new(&mut from, &mailbox),
            &mut Folder::new(&mut to, &account.email),
            &account.email,
            &engine()?.store,
            &me,
        )
        .await?;
        set(HOME, &account.email)?;
        clear_error();
        clear_fingerprint();
        remember(&space)
    })
    .await
}

fn asks(requests: Vec<space::PairRequest>) -> Vec<PairAsk> {
    requests
        .into_iter()
        .map(|r| PairAsk {
            id: r.id,
            name: r.device.name,
            kind: r.device.kind,
            at: r.server_at.unwrap_or(r.at),
        })
        .collect()
}

/// Turns sync off here.
fn off() -> Result<(), EngineError> {
    clear_fingerprint();
    let s = store()?;
    for key in [
        HOME,
        SEEN,
        DEVICES,
        SYNCED_AT,
        FULL_SYNCED_AT,
        LAST_ERROR,
        LAST_ERROR_AT,
        LAST_ATTEMPT,
        IDENTITY_LOST,
    ] {
        s.remove_setting(key)?;
    }
    s.space_forget()?;
    Ok(())
}

/// One round: merges this device's changes with the other devices', and
/// says who is asking to be linked. Does nothing while sync is off.
pub async fn sync_now() -> Result<SyncRound, EngineError> {
    let mut round = SyncRound {
        took: false,
        unlinked: false,
        requests: Vec::new(),
        keep: Vec::new(),
        removed: Vec::new(),
        held: Vec::new(),
        rollback: false,
        outdated: false,
        unverified: false,
        conflict: false,
        identity_lost: false,
        clock_skew: false,
    };
    if setting(HOME)?.is_none() {
        return Ok(round);
    }
    run(async move {
        if setting(IDENTITY_LOST)?.is_some() {
            round.identity_lost = true;
            return Ok(round);
        }
        let me = match me() {
            Ok(me) => me,
            Err(e) => {
                clear_fingerprint();
                record_error(e.kind);
                return Err(e);
            }
        };
        let (mut imap, mut mailbox) = match home().await {
            Ok(h) => h,
            Err(e) => {
                clear_fingerprint();
                record_error(e.kind);
                return Err(e);
            }
        };
        let store = &engine()?.store;
        let pw = passwords()?;
        // Scan local state before checking whether the fast path can skip,
        // so unscanned local edits are never missed even if `sync_dirty`
        // hasn't fired yet. Damaged sync state maps to `unverified` just
        // like `space_sync::round`.
        let is_dirty = match space_sync::dirty(store, &pw, &me) {
            Ok(d) => d,
            Err(SyncError::Store(StoreError::SpaceState(_))) => {
                clear_fingerprint();
                round.unverified = true;
                return Ok(round);
            }
            Err(e) => {
                let err: EngineError = e.into();
                clear_fingerprint();
                record_error(err.kind);
                return Err(err);
            }
        };

        // Fast-path: if this device has no unpushed changes, no pending
        // secrets, no pending removals, no clock skew, no pending pairing
        // asks, and recently completed a full round (preserving the hourly
        // `last_seen` heartbeat), check the lightweight folder fingerprint
        // BEFORE reading notes.
        let can_skip = !is_dirty && {
            let db = reader()?;
            let full_synced_at = db
                .setting(FULL_SYNCED_AT)?
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            let recent = space::now() - full_synced_at < FINGERPRINT_TOUCH_WINDOW;
            let local_clean = db.space_local().ok().is_some_and(|l| {
                l.started
                    && !l.unpushed
                    && l.pending_secrets.is_empty()
                    && l.removing.is_empty()
                    && l.trust.verified()
                    && l.conflict.is_empty()
                    && l.unlinked.is_empty()
                    && !l.identity_lost
                    && !l.clock_skew
            });
            recent && local_clean
        };
        // Capture the folder fingerprint BEFORE reading notes so a concurrent
        // remote write that lands mid-round is never cached as already seen.
        let mut pre_fp = imap.space_fingerprint().await.ok().flatten();
        let prev_fp = LAST_FINGERPRINT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if can_skip {
            if let (Some((saved_home, saved_fp, had_requests)), Some(fp)) =
                (prev_fp, pre_fp.as_deref())
            {
                if !had_requests && saved_home.eq_ignore_ascii_case(&mailbox) && fp == saved_fp {
                    let _ = set(SYNCED_AT, &space::now().to_string());
                    clear_error();
                    return Ok(round);
                }
            }
        }

        let mut done = space_sync::round(
            &mut Folder::new(&mut imap, &mailbox),
            store,
            pw,
            &me,
            Some(&mailbox),
        )
        .await;
        if let Ok(Round::Moved(to)) = done {
            // Another device moved the space: follow it there, once it is
            // seen there. A note that leads nowhere this device can go may
            // be an old one, with the space still in this mailbox.
            clear_fingerprint();
            let next = match followed(&to, &me).await {
                Ok(next) => next,
                Err(e) => {
                    record_error(e.kind);
                    return Err(e);
                }
            };
            let missing = match &next {
                Followed::NoAccount(email) => Some(email.clone()),
                _ => None,
            };
            done = if let Followed::There(there, email) = next {
                set(HOME, &email)?;
                imap = *there;
                mailbox = email;
                pre_fp = imap.space_fingerprint().await.ok().flatten();
                space_sync::round(
                    &mut Folder::new(&mut imap, &mailbox),
                    store,
                    passwords()?,
                    &me,
                    Some(&mailbox),
                )
                .await
            } else {
                space_sync::round_here(
                    &mut Folder::new(&mut imap, &mailbox),
                    store,
                    passwords()?,
                    &me,
                    Some(&mailbox),
                )
                .await
            };
            // Nothing is left here to go on with, and the account it went to
            // isn't on this device: Devices & sync asks for it. A mailbox
            // that is here and holds no space of this device's never takes
            // its place: the next round would write there.
            if let (Ok(Round::Moved(_)), Some(email)) = (&done, missing) {
                set(HOME, &email)?;
            }
        }
        match done {
            Err(SyncError::Rollback) => {
                // Only an older copy is there: nothing taken in or written.
                clear_fingerprint();
                record_error(ErrorKind::Rollback);
                round.rollback = true;
            }
            // Nothing taken or sent: Devices & sync asks the person.
            Ok(Round::Unverified) | Err(SyncError::Store(StoreError::SpaceState(_))) => {
                clear_fingerprint();
                round.unverified = true;
                return Ok(round);
            }
            Ok(Round::IdentityLost) => {
                clear_fingerprint();
                let _ = set(IDENTITY_LOST, "1");
                round.identity_lost = true;
                return Ok(round);
            }
            Err(e) => {
                let err: EngineError = e.into();
                clear_fingerprint();
                record_error(err.kind);
                return Err(err);
            }
            // Nothing taken or sent, and nothing forgotten: Devices & sync
            // says who did it, and the person links this device again or
            // turns sync off here.
            Ok(Round::Unlinked(_)) => {
                clear_fingerprint();
                round.unlinked = true;
                return Ok(round);
            }
            Ok(Round::Moved(_)) => {
                clear_fingerprint();
                record_error(ErrorKind::NoSpace);
                return Err(EngineError::new(
                    ErrorKind::NoSpace,
                    "no space to follow where the note leads",
                ));
            }
            Ok(Round::Newer) => {
                clear_fingerprint();
                record_error(ErrorKind::Outdated);
                round.outdated = true;
            }
            Ok(Round::Conflict(_)) => {
                clear_fingerprint();
                round.conflict = true;
                return Ok(round);
            }
            Ok(Round::Done(report)) => {
                // Apply secrets FIRST so a failed account removal can never
                // prevent passwords from reaching the keychain or Android
                // Keystore (`round.keep`).
                round.keep = took(report.applied.secrets)?;
                // Removed on another device and confirmed by the merged
                // state, with nothing waiting to leave with it here.
                for id in &report.applied.remove {
                    match remove_account(id.0) {
                        Ok(()) => round.removed.push(id.0),
                        Err(e) => {
                            piuma_core::feedback::log(
                                piuma_core::feedback::Level::Warn,
                                "space",
                                &format!("deferred synced removal of account {}: {e}", id.0),
                            );
                        }
                    }
                }
                round.took = report.applied.took || !round.removed.is_empty();
                round.held = report.applied.held.into_iter().map(Into::into).collect();
                round.rollback = report.refused > 0;
                round.outdated = report.outdated;
                round.clock_skew = report.clock_skew;
                // Pairing requests were already extracted from the notes
                // fetched by `space_sync::round` — no second download, and
                // no risk of dropping `round.keep` on a failed `requests()`.
                round.requests = asks(report.requests);
                remember(&report.space)?;
                clear_error();
                // Cache the pre-read folder fingerprint ONLY when this round
                // did not push: after a push, another device's concurrent
                // write could be sitting alongside ours, so leave the cache
                // clear for the next round to inspect cleanly.
                if !report.pushed {
                    if let Some(fp) = pre_fp {
                        *LAST_FINGERPRINT.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some((mailbox.clone(), fp, !round.requests.is_empty()));
                    } else {
                        clear_fingerprint();
                    }
                } else {
                    clear_fingerprint();
                }
            }
        }
        Ok(round)
    })
    .await
}

/// "Remove it here too": an account another device removed, which waited
/// here for mail, drafts or changes still to go, is removed now. Refused
/// ([ErrorKind::Unsent]) while mail written in it hasn't gone
/// (`account_unsent`): it goes on waiting.
pub async fn sync_confirm_removal(account_id: i64) -> Result<(), EngineError> {
    run(async move {
        space_sync::confirm_removal(&engine()?.store, AccountId(account_id))?;
        remove_account(account_id)
    })
    .await
}

/// "Keep it": an account another device removed stays, and comes back on
/// the other devices with the next round.
pub async fn sync_keep_account(account_id: i64) -> Result<(), EngineError> {
    run(async move {
        Ok(space_sync::keep_account(
            &engine()?.store,
            AccountId(account_id),
        )?)
    })
    .await
}

/// Who is asking to be linked, newest first. Skips polling if another
/// sync step is already in flight so polls never queue up.
pub async fn sync_requests() -> Result<Vec<PairAsk>, EngineError> {
    engine()?
        .runtime
        .spawn(async move {
            let Ok(_one) = ONE.try_lock() else {
                return Ok(Vec::new());
            };
            let (mut imap, mailbox) = home().await?;
            Ok(asks(
                space_sync::requests(&mut Folder::new(&mut imap, &mailbox)).await?,
            ))
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
}

/// Approves a new device with the 6 digits it shows.
pub async fn sync_approve(request_id: String, code: String) -> Result<(), EngineError> {
    run(async move {
        let me = me()?;
        let (mut imap, mailbox) = home().await?;
        let code: String = code.chars().filter(char::is_ascii_digit).collect();
        space_sync::approve_waiting(
            &mut Folder::new(&mut imap, &mailbox),
            &engine()?.store,
            &request_id,
            &code,
            &me,
        )
        .await?;
        Ok(())
    })
    .await
}

/// "Not me": deletes a request.
pub async fn sync_refuse(request_id: String) -> Result<(), EngineError> {
    run(async move {
        let (mut imap, mailbox) = home().await?;
        space_sync::refuse(&mut Folder::new(&mut imap, &mailbox), &request_id).await?;
        Ok(())
    })
    .await
}

/// Unlinks a device. Returns the new recovery phrase (the old one opens
/// the space no more) and the mailboxes whose passwords the device still
/// knows: a new key keeps it out of the space, not out of the mailboxes.
pub async fn sync_unlink(device_id: String) -> Result<UnlinkResult, EngineError> {
    run(async move {
        let me = me()?;
        let (mut imap, mailbox) = home().await?;
        let done = space_sync::unlink(
            &mut Folder::new(&mut imap, &mailbox),
            &engine()?.store,
            &device_id,
            &me,
        )
        .await?;
        remember(&done.space)?;
        clear_fingerprint();
        Ok(UnlinkResult {
            phrase: done.recovery.phrase(),
            exposed: done.exposed,
        })
    })
    .await
}

/// "I changed them": the passwords an unlinked device knew were changed,
/// and Devices & sync stops asking.
pub async fn sync_exposed_done() -> Result<(), EngineError> {
    run(async move { Ok(space_sync::exposed_done(&engine()?.store)?) }).await
}

/// "Turn off sync on this device": tries to notify the space (and deletes
/// it on the last device), then ALWAYS turns sync off locally even when
/// offline, signed out, or when the home account or space is unreachable.
pub async fn sync_turn_off() -> Result<TurnOffResult, EngineError> {
    run(async move {
        let mut notified_remote = false;
        let mut was_last = false;
        match me() {
            Ok(me) => match home().await {
                Ok((mut imap, mailbox)) => {
                    match space_sync::leave(
                        &mut Folder::new(&mut imap, &mailbox),
                        &engine()?.store,
                        &me,
                    )
                    .await
                    {
                        Ok(last) => {
                            notified_remote = true;
                            was_last = last;
                        }
                        Err(e) => {
                            piuma_core::feedback::log(
                                piuma_core::feedback::Level::Warn,
                                "space",
                                &format!("turning sync off locally; couldn't update space: {e}"),
                            );
                        }
                    }
                }
                Err(e) => {
                    piuma_core::feedback::log(
                        piuma_core::feedback::Level::Warn,
                        "space",
                        &format!("turning sync off locally; home mailbox unreachable: {e}"),
                    );
                }
            },
            Err(e) => {
                piuma_core::feedback::log(
                    piuma_core::feedback::Level::Warn,
                    "space",
                    &format!("turning sync off locally; device key unavailable: {e}"),
                );
            }
        }
        off()?;
        Ok(TurnOffResult {
            notified_remote,
            was_last,
        })
    })
    .await
}

/// The recovery phrase, shown again from Devices & sync.
pub async fn sync_phrase() -> Result<String, EngineError> {
    run(async move {
        let me = me()?;
        let (mut imap, mailbox) = home().await?;
        let store = &engine()?.store;
        let space = space_sync::open(&mut Folder::new(&mut imap, &mailbox), store, &me).await?;
        space_sync::recovery_seen(store)?;
        space
            .recovery()
            .map(|k| k.phrase())
            .ok_or_else(|| EngineError::new(ErrorKind::Other, "no phrase in this space"))
    })
    .await
}

/// On a new device, after signing in: whether `account_id`'s mailbox
/// holds a space, and what it says of itself.
pub async fn sync_found(account_id: i64) -> Result<Option<SpaceFound>, EngineError> {
    let account = account(AccountId(account_id))?;
    run(async move {
        let mut imap = connect(&account).await?;
        let mut folder = Folder::new(&mut imap, &account.email);
        Ok(space_sync::about(&mut folder).await?.map(|a| SpaceFound {
            accounts: a.accounts as u32,
            groups: a.groups as u32,
            signatures: a.signatures as u32,
            updated_at: a.updated_at,
            devices: a
                .devices
                .into_iter()
                .map(|d| SyncDevice {
                    id: String::new(),
                    name: d.name,
                    kind: d.kind,
                    last_seen: d.last_seen,
                    this_device: false,
                })
                .collect(),
        }))
    })
    .await
}

/// Six new digits for the new device to show.
#[frb(sync)]
pub fn sync_pair_code() -> String {
    space::pair_code()
}

/// Whether `phrase` is a recovery phrase at all (24 known words that
/// check out), before trying it.
#[frb(sync)]
pub fn sync_phrase_valid(phrase: String) -> bool {
    Key::from_phrase(&phrase).is_ok()
}

/// After a pairing or the recovery phrase: this device is in.
fn joined(mailbox: &str, report: space_sync::Report) -> Result<Joined, EngineError> {
    let keep = took(report.applied.secrets)?;
    set(HOME, mailbox)?;
    let s = store()?;
    s.remove_setting(SEEN)?;
    s.remove_setting(IDENTITY_LOST)?;
    drop(s);
    clear_error();
    clear_fingerprint();
    remember(&report.space)?;
    Ok(Joined { keep })
}

/// On a new device: asks to be linked with `code`, shown on its screen,
/// and waits until a linked device approves it, says "Not me", or five
/// minutes pass. [sync_join_cancel] stops waiting (only before applying
/// begins, so accounts are never left half-populated without passwords).
pub async fn sync_join(account_id: i64, code: String) -> Result<Joined, EngineError> {
    join(account_id, code, false).await
}

/// On a new phone, after scanning a linked device's QR code (`link`) and
/// signing in to its mailbox: asks to be linked with the invite's code,
/// which that device answers on its own. [sync_join_cancel] stops waiting.
pub async fn sync_join_invite(account_id: i64, link: String) -> Result<Joined, EngineError> {
    let invite = Invite::from_link(&link)
        .ok_or_else(|| EngineError::new(ErrorKind::WrongCode, "not an invite"))?;
    join(account_id, invite.code, true).await
}

async fn join(account_id: i64, code: String, qr: bool) -> Result<Joined, EngineError> {
    let account = account(AccountId(account_id))?;
    let (join_id, mut cancel_rx) = install_join_cancel();
    let task = engine()?.runtime.spawn(async move {
        let me = me()?;
        let mut imap = tokio::select! {
            biased;
            _ = cancel_rx.wait_for(|&c| c) => {
                return Err(EngineError::new(ErrorKind::Expired, "cancelled"));
            }
            res = connect(&account) => res?,
        };
        let mut folder = Folder::new(&mut imap, &account.email);
        let pairing: Pairing = tokio::select! {
            biased;
            _ = cancel_rx.wait_for(|&c| c) => {
                return Err(EngineError::new(ErrorKind::Expired, "cancelled"));
            }
            res = async {
                if qr {
                    space_sync::request_qr(&mut folder, &code, &me).await
                } else {
                    space_sync::request(&mut folder, &code, &me).await
                }
            } => res?,
        };
        let answer = tokio::select! {
            biased;
            _ = cancel_rx.wait_for(|&c| c) => {
                return Err(EngineError::new(ErrorKind::Expired, "cancelled"));
            }
            res = space_sync::wait_answer(&mut folder, &pairing, Duration::from_secs(2)) => res?,
        };
        // One step at a time from here on: a round that began before (this
        // device was unlinked, say) ends first, or it would write what it
        // knew over the space joined now. Waiting for the answer held
        // nobody up.
        let _one = tokio::select! {
            biased;
            _ = cancel_rx.wait_for(|&c| c) => {
                return Err(EngineError::new(ErrorKind::Expired, "cancelled"));
            }
            one = ONE.lock() => one,
        };
        // Disarm cancellation atomically once applying starts so the store,
        // keychain, and `HOME` setting always finish together.
        if !disarm_join_cancel(join_id, &cancel_rx) {
            return Err(EngineError::new(ErrorKind::Expired, "cancelled"));
        }
        let store = &engine()?.store;
        let report = space_sync::finish_join(
            &mut folder,
            pairing,
            answer,
            store,
            passwords()?,
            &me,
            Some(&account.email),
        )
        .await?;
        joined(&account.email, report)
    });
    let result = task.await;
    clear_join_cancel(join_id);
    match result {
        Ok(r) => r,
        Err(e) => Err(EngineError::new(ErrorKind::Other, e.to_string())),
    }
}

/// Stops waiting for a pairing. Sticky during connect/request/wait, and
/// ignored once the answer arrived and the apply step has started.
#[frb(sync)]
pub fn sync_join_cancel() {
    if let Some((_, tx)) = JOIN_CANCEL.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = tx.send(true);
    }
}

/// On a new device: opens the space in `account_id`'s mailbox with the
/// recovery phrase.
pub async fn sync_recover(account_id: i64, phrase: String) -> Result<Joined, EngineError> {
    let account = account(AccountId(account_id))?;
    run(async move {
        let me = me()?;
        let mut imap = connect(&account).await?;
        let store = &engine()?.store;
        let report = space_sync::recover(
            &mut Folder::new(&mut imap, &account.email),
            &phrase,
            store,
            passwords()?,
            &me,
            Some(&account.email),
        )
        .await?;
        joined(&account.email, report)
    })
    .await
}

/// The QR code "Link a new device" shows, as on `QrPairToApprove`.
#[derive(Debug, Clone)]
pub struct SyncInvite {
    /// Modules a side, without the quiet zone.
    pub width: u32,
    /// Row by row, true for dark.
    pub modules: Vec<bool>,
    /// When a new one takes its place, in Unix seconds.
    pub expires_at: i64,
}

/// What a scanned code says, before signing in.
#[derive(Debug, Clone)]
pub struct ScannedInvite {
    /// The whole code, handed back to sign in and join.
    pub link: String,
    /// The address whose mailbox holds the space.
    pub email: String,
}

/// The codes shown, each with when it was made: the panel makes a new
/// one every five minutes, and again each time it opens, while a phone
/// may still be asking with an earlier one.
static INVITES: Mutex<Vec<(String, i64)>> = Mutex::new(Vec::new());

/// How long a code shown is still answered: it can be scanned until a
/// new one takes its place, and the request made with it waits as long
/// as any.
const INVITE_ANSWERED: i64 = INVITE_TTL + space::PAIR_TTL;

/// The codes shown lately, the expired ones dropped.
fn invites() -> std::sync::MutexGuard<'static, Vec<(String, i64)>> {
    let mut codes = INVITES.lock().unwrap_or_else(|e| e.into_inner());
    let now = space::now();
    codes.retain(|(_, at)| now - at <= INVITE_ANSWERED);
    codes
}

/// A new invite for the space's mailbox, with a new code: while it shows,
/// [sync_answer_invite] answers the phones that scan it.
#[frb(sync)]
pub fn sync_invite() -> Result<SyncInvite, EngineError> {
    let db = reader()?;
    let email = db
        .setting(HOME)?
        .ok_or_else(|| EngineError::new(ErrorKind::NotLinked, "off"))?;
    let account = db
        .accounts()?
        .into_iter()
        .find(|a| a.email.eq_ignore_ascii_case(&email))
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "the space's account is gone"))?;
    let oauth = db
        .setting(&crate::login::oauth_key(account.id.0))?
        .filter(|p| !p.is_empty());
    drop(db);
    let invite = Invite::with_oauth(&account, oauth);
    let (width, modules) = pair_qr::qr_modules(&invite.to_link());
    let now = space::now();
    invites().push((invite.code, now));
    Ok(SyncInvite {
        width: width as u32,
        modules,
        expires_at: now + INVITE_TTL,
    })
}

/// "Link a new device" closed: its codes answer no one any more.
#[frb(sync)]
pub fn sync_invite_end() {
    invites().clear();
}

/// While "Link a new device" is open: answers the phones that scanned
/// one of its codes. Returns their names. Skips if another sync step is
/// already running so polls never pile up.
pub async fn sync_answer_invite() -> Result<Vec<String>, EngineError> {
    let codes: Vec<String> = invites().iter().map(|(c, _)| c.clone()).collect();
    if codes.is_empty() {
        return Ok(Vec::new());
    }
    engine()?
        .runtime
        .spawn(async move {
            let Ok(_one) = ONE.try_lock() else {
                return Ok(Vec::new());
            };
            let me = me()?;
            let (mut imap, mailbox) = home().await?;
            Ok(space_sync::answer_invite(
                &mut Folder::new(&mut imap, &mailbox),
                &engine()?.store,
                &codes,
                &me,
            )
            .await?)
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
}

/// Looks for an invite in a camera frame: one byte of light per pixel,
/// `stride` bytes a row.
#[frb(sync)]
pub fn sync_read_code(
    gray: Vec<u8>,
    width: u32,
    height: u32,
    stride: u32,
) -> Option<ScannedInvite> {
    let text = pair_qr::read_qr(&gray, width as usize, height as usize, stride as usize)?;
    let invite = Invite::from_link(&text)?;
    Some(ScannedInvite {
        link: text,
        email: invite.email,
    })
}

/// Where a scanned invite signs in, shown before the password is typed.
#[derive(Debug, Clone)]
pub struct InviteServer {
    /// The host the password goes to.
    pub host: String,
    /// It comes from the code itself, not from the address's own known or
    /// published settings: the person checks it.
    pub from_invite: bool,
    /// OAuth provider id (`microsoft`, `google`) when the space's mailbox
    /// signs in with a provider's page instead of a password.
    pub oauth: Option<String>,
}

/// The servers resolved for the last invite looked at, by its link, so
/// the sign-in uses what the person saw.
static RESOLVED: Mutex<Option<(String, AccountKind)>> = Mutex::new(None);

/// Where a scanned invite would sign in: the address's own settings when
/// it has known or published ones, the code's otherwise.
pub async fn sync_invite_server(link: String) -> Result<InviteServer, EngineError> {
    let invite = Invite::from_link(&link)
        .ok_or_else(|| EngineError::new(ErrorKind::WrongCode, "not an invite"))?;
    let resolved = engine()?
        .runtime
        .spawn(async move { pair_qr::resolve(&invite).await })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?;
    let server = InviteServer {
        host: resolved.host(),
        from_invite: resolved.from_invite,
        oauth: resolved.oauth,
    };
    *RESOLVED.lock().unwrap_or_else(|e| e.into_inner()) = Some((link, resolved.kind));
    Ok(server)
}

/// On a new phone: signs in to the mailbox a scanned invite names, with
/// the servers [sync_invite_server] showed, and adds the account.
pub async fn sync_add_invite_account(
    link: String,
    name: String,
    color: String,
    password: String,
) -> Result<AccountInfo, EngineError> {
    let invite = Invite::from_link(&link)
        .ok_or_else(|| EngineError::new(ErrorKind::WrongCode, "not an invite"))?;
    let shown = RESOLVED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .filter(|(l, _)| *l == link)
        .map(|(_, kind)| kind);
    let kind = match shown {
        Some(kind) => kind,
        None => {
            let i = invite.clone();
            engine()?
                .runtime
                .spawn(async move { pair_qr::resolve(&i).await })
                .await
                .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
                .kind
        }
    };
    let account = Account {
        id: AccountId(0),
        name,
        email: invite.email,
        sender_name: String::new(),
        color,
        kind,
    };
    add_checked_account(account, password, Vec::new()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::engine::open_engine;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    /// `sync_info` is answered on the thread that draws. On a device linked
    /// to a space it took the database twice and waited for itself forever:
    /// the app froze at its first tap, every time (Android ANR).
    #[test]
    fn sync_info_on_a_linked_device_answers() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        open_engine(":memory:".into()).unwrap();
        let email = "held.here@studio.it";
        let id = store()
            .unwrap()
            .add_account(&Account {
                id: AccountId(0),
                name: "Home".into(),
                email: email.into(),
                sender_name: "Matteo".into(),
                color: "#3451D1".into(),
                kind: AccountKind::Jmap {
                    session_url: "https://jmap.studio.invalid/session".into(),
                    username: "matteo".into(),
                },
            })
            .unwrap();
        {
            let store = store().unwrap();
            let mut local = store.space_local().unwrap();
            local.held.insert(
                piuma_core::space_merge::account_id(email),
                Default::default(),
            );
            store.set_space_local(&local).unwrap();
            store.set_setting(HOME, email).unwrap();
        }
        // On a thread of its own, so a deadlock fails the test instead of
        // hanging it.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(sync_info());
        });
        let info = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("sync_info waited for the database it held")
            .unwrap();
        assert_eq!(info.home.as_deref(), Some(email));
        let held = info
            .held
            .iter()
            .find(|h| h.account_id == id.0)
            .expect("the held account is listed");
        assert!(held.home);
        let store = store().unwrap();
        store.remove_setting(HOME).unwrap();
        store.set_space_local(&Default::default()).unwrap();
        store.remove_account(id).unwrap();
    }

    /// "Remove here" with mail still to go: refused, and the account goes
    /// on waiting for the person.
    #[test]
    fn a_removal_with_unsent_mail_is_refused_and_still_waits() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        open_engine(":memory:".into()).unwrap();
        let email = "sync.unsent.test@studio.it";
        let id = store()
            .unwrap()
            .add_account(&Account {
                id: AccountId(0),
                name: "Studio".into(),
                email: email.into(),
                sender_name: "Matteo".into(),
                color: "#3451D1".into(),
                kind: AccountKind::Jmap {
                    session_url: "https://jmap.studio.invalid/session".into(),
                    username: "matteo".into(),
                },
            })
            .unwrap();
        let draft = piuma_core::smtp::Draft {
            from_email: email.into(),
            to: vec!["luca@example.org".into()],
            subject: "Offer".into(),
            body: "Here it is.".into(),
            ..Default::default()
        };
        {
            let store = store().unwrap();
            store
                .queue_outgoing(
                    &piuma_core::outbox::Outgoing {
                        account: id,
                        ready: piuma_core::smtp::ready(&draft).unwrap(),
                        draft,
                        saved: None,
                        send_at: None,
                        undo: false,
                        redirect: false,
                    },
                    space::now(),
                )
                .unwrap();
            let mut local = store.space_local().unwrap();
            local.held.insert(
                piuma_core::space_merge::account_id(email),
                Default::default(),
            );
            store.set_space_local(&local).unwrap();
            store.set_setting(HOME, "home@studio.it").unwrap();
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let refused = rt.block_on(sync_confirm_removal(id.0)).unwrap_err();
        assert_eq!(refused.kind, ErrorKind::Unsent);
        let held = sync_info().unwrap().held;
        assert!(held.iter().any(|h| h.account_id == id.0 && h.outbox == 1));
        let store = store().unwrap();
        store.remove_setting(HOME).unwrap();
        store.set_space_local(&Default::default()).unwrap();
        store.remove_account(id).unwrap();
    }

    #[test]
    fn sync_home_cannot_be_removed_and_turn_off_works_offline() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        open_engine(":memory:".into()).unwrap();
        let email = "sync.home.test@studio.it";
        let id = store()
            .unwrap()
            .add_account(&Account {
                id: AccountId(0),
                name: "Home".into(),
                email: email.into(),
                sender_name: "Matteo".into(),
                color: "#3451D1".into(),
                kind: AccountKind::Jmap {
                    session_url: "https://jmap.studio.invalid/session".into(),
                    username: "matteo".into(),
                },
            })
            .unwrap();
        store().unwrap().set_setting(HOME, email).unwrap();

        // S4: removing the account holding the sync space is refused with SyncHome.
        let err = remove_account(id.0).unwrap_err();
        assert_eq!(err.kind, ErrorKind::SyncHome);

        // S4: home_missing is false while present, true when pointing at a missing email.
        assert!(!sync_info().unwrap().home_missing);
        store()
            .unwrap()
            .set_setting(HOME, "missing.elsewhere@studio.it")
            .unwrap();
        assert!(sync_info().unwrap().home_missing);

        // S3: turning sync off succeeds locally even when the home account is missing/offline.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let turned_off = rt.block_on(sync_turn_off()).unwrap();
        assert!(!turned_off.notified_remote);
        assert!(sync_info().unwrap().home.is_none());

        // Now that sync is off, the account can be removed cleanly.
        remove_account(id.0).unwrap();
    }

    #[test]
    fn join_cancel_is_sticky_and_does_not_clear_newer_join() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        // 1) Cancellation is sticky even when triggered before awaiting or disarming.
        let (id1, rx1) = install_join_cancel();
        sync_join_cancel();
        assert!(*rx1.borrow());
        assert!(!disarm_join_cancel(id1, &rx1));

        // 2) An exiting join calling clear_join_cancel(id1) must not clear a newer join's handle.
        let (id2, rx2) = install_join_cancel();
        clear_join_cancel(id1);
        assert!(!*rx2.borrow());
        sync_join_cancel();
        assert!(*rx2.borrow());
        clear_join_cancel(id2);

        // 3) Once disarmed before apply, a subsequent cancel is ignored.
        let (id3, rx3) = install_join_cancel();
        assert!(disarm_join_cancel(id3, &rx3));
        sync_join_cancel();
        assert!(!*rx3.borrow());
        clear_join_cancel(id3);
    }
}
