//! What the Flutter app can ask the engine. Every function here is mirrored
//! in Dart by flutter_rust_bridge (`lib/engine/`).

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use flutter_rust_bridge::frb;
use piuma_core::autoconfig::{self, Source};
use piuma_core::features;
use piuma_core::files;
use piuma_core::groups::Within;
use piuma_core::imap::{self, FolderRole, ImapError, WatchEvent};
use piuma_core::invite;
use piuma_core::jmap::{self, JmapError};
use piuma_core::newsletter;
use piuma_core::notify;
use piuma_core::original;
use piuma_core::outbox::{self, Outgoing};
use piuma_core::pending::{
    Change, ARCHIVE_READ_NEWSLETTERS, ARCHIVE_UNOPENED_NEWSLETTERS, UNOPENED_ARCHIVED,
};
use piuma_core::pop3::Pop3Error;
use piuma_core::remote::{self, Remote, RemoteError};
use piuma_core::rich;
use piuma_core::rules;
use piuma_core::signature::{self, Accent, Signature, Template};
use piuma_core::smtp::{self, Draft, SendError};
use piuma_core::store::WaitingDraft;
use piuma_core::{
    images, reading, Account, AccountId, AccountKind, Body, Folder, ListFilter, Login,
    MessageSummary, PrivacyCounts, Query, Section, Security, Server, Store, StoreError,
};

use crate::credentials;
use crate::frb_generated::StreamSink;

pub(crate) struct Engine {
    pub(crate) store: Arc<Mutex<Store>>,
    /// A connection of its own for what the app asks while it draws (the
    /// calls answered on the thread that draws), so neither a sync writing
    /// nor a long count or search ever holds up a frame; none for a
    /// database in memory.
    reader: Option<Mutex<Store>>,
    /// Connections for the longer reads, run off the thread that draws:
    /// counts, pages, search. Two, so one long count doesn't hold up the
    /// next page.
    readers: Vec<Mutex<Store>>,
    pub(crate) runtime: tokio::runtime::Runtime,
}

static ENGINE: OnceLock<Engine> = OnceLock::new();

/// How many connections [`bulk_reader`] keeps.
const BULK_READERS: usize = 2;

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
fn pick_bulk<'a>(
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
fn holds_any() -> bool {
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
fn hold(m: &Mutex<Store>) -> Result<StoreGuard<'_>, StoreError> {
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

/// What went wrong, so the app can word it in the person's language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    NotOpen,
    WrongPassword,
    Unreachable,
    InsecureConnection,
    Keychain,
    /// Linux with no Secret Service running: nowhere safe for passwords.
    NoKeyring,
    /// The server's certificate was refused; `detail` is the certificate
    /// as JSON ([`certificate_error`]), for the person to decide.
    Certificate,
    /// OAuth: this build has no client for the provider, and none was
    /// given.
    SignInUnavailable,
    /// OAuth: the person closed or cancelled the provider's page.
    SignInCancelled,
    /// OAuth: the provider refused (the person said no, the answer was
    /// forged, the client is wrong).
    SignInDenied,
    /// OAuth: new servers for an account that signs in with a provider's
    /// page that aren't that provider's, or not over TLS.
    OAuthServers,
    /// A recipient is not an email address; `detail` is the address.
    BadAddress,
    NoRecipients,
    /// The outgoing server refused the message.
    Rejected,
    /// A logo that is not a PNG or JPEG image.
    NotAnImage,
    /// A logo that stays over 40 KB even when shrunk.
    TooBig,
    /// Sync: the recovery phrase doesn't open the space.
    WrongPhrase,
    /// Sync: the recovery phrase was the space's, and was replaced since:
    /// only the newest one opens it.
    OldPhrase,
    /// Sync: the code typed on the other device wasn't the one shown.
    WrongCode,
    /// Sync: this device isn't linked, or sync is off.
    NotLinked,
    /// Sync: the mailbox holds no space.
    NoSpace,
    /// Sync: nobody answered a pairing in time, or it was cancelled.
    Expired,
    /// Sync: a linked device said "Not me".
    Refused,
    /// Sync: the mailbox to move the space to holds another one.
    Taken,
    /// Sync: only an older copy of the space was found, and left out.
    Rollback,
    /// Sync: the space was written by a newer version of Piuma.
    Outdated,
    /// Sync: two devices removed each other and nothing tells which came
    /// first: the space can't be joined until the mailbox holds only one
    /// side.
    Conflict,
    /// An account still has mail written in it that hasn't gone (see
    /// `account_unsent`): it isn't removed until that is sent or deleted.
    Unsent,
    /// Not enough free room on the disk for what was asked.
    DiskFull,
    /// An address on a server not trusted with the sign-in, or one a
    /// redirect took the sign-in away to: it wasn't followed.
    Untrusted,
    Other,
}

#[derive(Debug, Clone)]
pub struct EngineError {
    pub kind: ErrorKind,
    /// Technical detail for logs and bug reports.
    pub detail: String,
}

impl EngineError {
    pub(crate) fn new(kind: ErrorKind, detail: impl Into<String>) -> Self {
        let detail = detail.into();
        // Every error the app sees lands in the recent log a report can
        // carry (cleaned there).
        piuma_core::feedback::log(
            piuma_core::feedback::Level::Warn,
            "engine",
            &format!("{kind:?}: {detail}"),
        );
        EngineError { kind, detail }
    }
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.detail)
    }
}

impl std::error::Error for EngineError {}

impl From<piuma_core::StoreError> for EngineError {
    fn from(e: piuma_core::StoreError) -> Self {
        let kind = match e {
            piuma_core::StoreError::Unsent { .. } => ErrorKind::Unsent,
            piuma_core::StoreError::NoRoom { .. } => ErrorKind::DiskFull,
            _ => ErrorKind::Other,
        };
        EngineError::new(kind, e.to_string())
    }
}

impl From<ImapError> for EngineError {
    fn from(e: ImapError) -> Self {
        let kind = match &e {
            ImapError::Auth => ErrorKind::WrongPassword,
            ImapError::Connect { .. } | ImapError::TimedOut => ErrorKind::Unreachable,
            ImapError::Tls(_) => ErrorKind::InsecureConnection,
            ImapError::Certificate(r) => return certificate_error(r),
            ImapError::TokenUnavailable(_) => ErrorKind::Unreachable,
            _ => ErrorKind::Other,
        };
        EngineError::new(kind, e.to_string())
    }
}

/// A refused certificate, as the app shows it: `detail` is JSON with
/// `host`, `problem` (untrusted, expired, nameMismatch, changed, invalid),
/// `fingerprint`, `subject`, `issuer` and `notAfter`.
pub(crate) fn certificate_error(r: &piuma_core::tls::Refused) -> EngineError {
    EngineError::new(ErrorKind::Certificate, r.json())
}

impl From<JmapError> for EngineError {
    fn from(e: JmapError) -> Self {
        let kind = match &e {
            JmapError::Auth => ErrorKind::WrongPassword,
            JmapError::Certificate(r) => return certificate_error(r),
            JmapError::Connect { .. } => ErrorKind::Unreachable,
            JmapError::Insecure => ErrorKind::InsecureConnection,
            _ => ErrorKind::Other,
        };
        EngineError::new(kind, e.to_string())
    }
}

impl From<Pop3Error> for EngineError {
    fn from(e: Pop3Error) -> Self {
        let kind = match &e {
            Pop3Error::Auth | Pop3Error::Unsendable => ErrorKind::WrongPassword,
            Pop3Error::Connect { .. }
            | Pop3Error::TimedOut
            | Pop3Error::TokenUnavailable(_)
            | Pop3Error::Lost(_) => ErrorKind::Unreachable,
            Pop3Error::Tls(_) | Pop3Error::NoStartTls | Pop3Error::Insecure => {
                ErrorKind::InsecureConnection
            }
            Pop3Error::Certificate(r) => return certificate_error(r),
            _ => ErrorKind::Other,
        };
        EngineError::new(kind, e.to_string())
    }
}

impl From<RemoteError> for EngineError {
    fn from(e: RemoteError) -> Self {
        match e {
            RemoteError::Imap(e) => e.into(),
            RemoteError::Jmap(e) => e.into(),
            RemoteError::Pop3(e) => e.into(),
            RemoteError::Store(e) => e.into(),
        }
    }
}

impl From<SendError> for EngineError {
    fn from(e: SendError) -> Self {
        match e {
            SendError::Address(a) => EngineError::new(ErrorKind::BadAddress, a),
            SendError::NoRecipients => EngineError::new(ErrorKind::NoRecipients, e.to_string()),
            SendError::Auth => EngineError::new(ErrorKind::WrongPassword, e.to_string()),
            SendError::Certificate(r) => certificate_error(&r),
            SendError::Connect { .. } => EngineError::new(ErrorKind::Unreachable, e.to_string()),
            SendError::Rejected(_) => EngineError::new(ErrorKind::Rejected, e.to_string()),
            // The server will take it later; the outbox retries, so no
            // user action is implied.
            SendError::Deferred(_) => EngineError::new(ErrorKind::Other, e.to_string()),
            SendError::Build(_) => EngineError::new(ErrorKind::Other, e.to_string()),
            SendError::Uncertain(_) => EngineError::new(ErrorKind::Other, e.to_string()),
            SendError::Tls { .. } => EngineError::new(ErrorKind::InsecureConnection, e.to_string()),
            SendError::Protocol(_) => EngineError::new(ErrorKind::Other, e.to_string()),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum ConnectionSecurity {
    Tls,
    StartTls,
    None,
}

impl From<ConnectionSecurity> for Security {
    fn from(s: ConnectionSecurity) -> Self {
        match s {
            ConnectionSecurity::Tls => Security::Tls,
            ConnectionSecurity::StartTls => Security::StartTls,
            ConnectionSecurity::None => Security::None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AccountInfo {
    pub id: i64,
    pub name: String,
    pub email: String,
    /// The person's name in From; may be empty.
    pub sender_name: String,
    /// "#RRGGBB".
    pub color: String,
}

impl From<&Account> for AccountInfo {
    fn from(a: &Account) -> Self {
        AccountInfo {
            id: a.id.0,
            name: a.name.clone(),
            email: a.email.clone(),
            sender_name: a.sender_name.clone(),
            color: a.color.clone(),
        }
    }
}

/// One row of the unified inbox.
#[derive(Debug, Clone)]
pub struct InboxRow {
    /// Server copies, populated only for a combined row across accounts.
    pub copies: Vec<MessageRef>,
    pub account_id: i64,
    pub mailbox: String,
    pub uid: u32,
    pub from_name: String,
    pub from_email: String,
    pub subject: String,
    pub preview: String,
    /// Seconds since the Unix epoch.
    pub received_at: i64,
    pub seen: bool,
    pub flagged: bool,
    /// Message-ID, for replies; may be empty.
    pub message_id: String,
    /// References, space separated.
    pub references: String,
    /// Reply-To when it differs from the sender; may be empty.
    pub reply_to: String,
    /// Who it went to, names or addresses, comma separated.
    pub to: String,
    /// The conversation it belongs to; empty for a single message.
    pub thread: String,
    /// How many messages that conversation has (1 for a single message).
    pub messages: u32,
    /// The folder it is in, when that folder has a job.
    pub folder: Option<MailFolder>,
    /// How many files are attached, and how many of them are pictures,
    /// as far as this device has listed them; 0 in lists that don't say.
    pub files: u32,
    pub pictures: u32,
    /// It carries an invite, as far as its cached body says.
    pub invite: bool,
    /// Its labels' keywords (`LabelsToApprove`).
    pub labels: Vec<String>,
}

/// A list of every account's messages with the same job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailFolder {
    Inbox,
    Sent,
    Archive,
    Drafts,
    Newsletters,
    Snoozed,
}

/// A half of the inbox, as its tabs show it; `All` for the whole list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxTab {
    All,
    People,
    Notifications,
}

impl From<InboxTab> for Section {
    fn from(t: InboxTab) -> Self {
        match t {
            InboxTab::All => Section::All,
            InboxTab::People => Section::People,
            InboxTab::Notifications => Section::Notifications,
        }
    }
}

/// What a list keeps: [tab], and with [unread] only the conversations
/// with something unread; sorted, and grouped in conversations or not, as
/// the person set the lists (see [`crate::api::mailbox::list_settings`]).
pub(crate) fn filter(store: &Store, tab: Option<InboxTab>, unread: bool) -> ListFilter {
    let view = store.list_settings().unwrap_or_default();
    ListFilter {
        section: tab.map_or(Section::All, Section::from),
        unread,
        order: view.order,
        flat: !view.threads,
    }
}

impl From<MailFolder> for Folder {
    fn from(f: MailFolder) -> Self {
        match f {
            MailFolder::Inbox => Folder::Inbox,
            MailFolder::Sent => Folder::Sent,
            MailFolder::Archive => Folder::Archive,
            MailFolder::Drafts => Folder::Drafts,
            MailFolder::Newsletters => Folder::Newsletters,
            MailFolder::Snoozed => Folder::Snoozed,
        }
    }
}

impl From<Folder> for MailFolder {
    fn from(f: Folder) -> Self {
        match f {
            Folder::Inbox => MailFolder::Inbox,
            Folder::Sent => MailFolder::Sent,
            Folder::Archive => MailFolder::Archive,
            Folder::Drafts => MailFolder::Drafts,
            Folder::Newsletters => MailFolder::Newsletters,
            Folder::Snoozed => MailFolder::Snoozed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncEventKind {
    /// Downloading: `done` of `total` new messages.
    Progress,
    /// In line with the server; `added` and `removed` say what changed.
    Synced,
    /// The server can't be reached right now; retrying on its own.
    Offline,
    /// The password stopped working; the account needs attention.
    SignInFailed,
    /// Mail waiting in the outbox went out; `added` says how many.
    OutboxSent,
    /// Changes made here (a move, read or unread, a label) that the server
    /// kept refusing were given up; `removed` says how many. Their
    /// messages are back as the server has them.
    ChangesDropped,
    /// Android: the engine got a secret for the Keystore (a renewed
    /// sign-in): `take_new_secrets` has it, to keep at once.
    SecretsChanged,
}

#[derive(Debug, Clone)]
pub struct SyncEvent {
    pub kind: SyncEventKind,
    pub account_id: i64,
    pub done: u32,
    pub total: u32,
    pub added: u32,
    pub removed: u32,
    pub reason: String,
    /// With [SyncEventKind::Synced]: what deserves a notification.
    pub notices: Vec<MailNotice>,
}

/// One notification: a sender's newest message, and how many came.
#[derive(Debug, Clone)]
pub struct MailNotice {
    pub account_id: i64,
    pub mailbox: String,
    pub uid: u32,
    pub sender: String,
    pub sender_email: String,
    pub subject: String,
    pub preview: String,
    pub count: u32,
    /// Set for a Vault notice, which the app and the service put in words.
    pub reminder: Option<VaultReminder>,
    /// Written by a person, not a machine.
    pub people: bool,
    /// Shown without a sound (quiet hours); set by [`quiet_notices`].
    pub silent: bool,
    /// Set for "While you were away", once quiet hours that held notices
    /// back are over; the app and the service put it in words.
    pub away: Option<AwayInfo>,
    /// Set for "Remind me if nobody replies": sent mail back at the top
    /// of the inbox. `sender` is who it waits on.
    pub no_reply: Option<NoReplyInfo>,
}

/// Sent mail nobody has replied to, back as its reminder asked.
#[derive(Debug, Clone)]
pub struct NoReplyInfo {
    /// Whole days, by the calendar, since it was sent.
    pub sent_days_ago: u32,
}

/// What came while quiet hours held notices back.
#[derive(Debug, Clone)]
pub struct AwayInfo {
    pub emails: u32,
    /// Of those, written by people.
    pub people: u32,
    /// Who, newest first, at most three.
    pub names: Vec<String>,
}

/// A Vault notice (`Notifications`): a parcel arriving today, or a bill
/// due soon. Its message is the card's newest email.
#[derive(Debug, Clone)]
pub struct VaultReminder {
    /// None for a parcel; days left for a bill (0: due today).
    pub due_in: Option<u32>,
    pub merchant: String,
    /// The item or the bill.
    pub title: String,
    /// "HH:MM" when the email gives one.
    pub time: String,
    /// In cents, with its ISO currency.
    pub amount: Option<i64>,
    pub currency: String,
    /// The card's key, for one notice per card.
    pub key: String,
}

impl From<notify::Notice> for MailNotice {
    fn from(n: notify::Notice) -> Self {
        MailNotice {
            account_id: n.account.0,
            mailbox: n.mailbox,
            uid: n.uid,
            sender: n.sender,
            sender_email: n.sender_email,
            subject: n.subject,
            preview: n.preview,
            count: n.count,
            reminder: None,
            people: n.people,
            silent: false,
            away: None,
            no_reply: None,
        }
    }
}

impl SyncEvent {
    fn new(kind: SyncEventKind, account_id: i64) -> Self {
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

#[frb(init)]
pub fn init_app() {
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

/// Opens (or creates) the local database. Call once at startup, and wait
/// for it: when the app was updated, the database is copied
/// (`piuma.db.before-update`) and its schema brought up to date first,
/// which on a big mailbox takes a while ("Updating your mail"). Work on
/// many messages is then done in the background, a step at a time
/// ([`Store::maintain`]).
pub fn open_engine(db_path: String) -> Result<(), EngineError> {
    if ENGINE.get().is_some() {
        return Ok(());
    }
    piuma_core::tls::use_one_crypto_provider();
    piuma_core::guard::install();
    // Before the database: a failure opening it is kept for a report.
    super::feedback::opened(&db_path);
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
    super::feedback::opened(&db_path);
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

/// Firefox's translation models, kept next to the database.
static TRANSLATOR: OnceLock<piuma_core::translate::Translator> = OnceLock::new();
static TRANSLATE_PROGRESS: Mutex<Option<StreamSink<f64>>> = Mutex::new(None);

fn translator() -> Result<&'static piuma_core::translate::Translator, EngineError> {
    TRANSLATOR
        .get()
        .ok_or_else(|| EngineError::new(ErrorKind::NotOpen, "engine not open"))
}

/// Runs `f` on a thread that may wait on the network.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, EngineError> {
    engine()?
        .runtime
        .spawn_blocking(f)
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))
}

/// Whether `from`→`to` translates on this device with Firefox's models:
/// "installed", "supported" (downloaded first) or "unsupported".
pub async fn translate_status(from: String, to: String) -> Result<String, EngineError> {
    use piuma_core::translate::PairStatus;
    let t = translator()?;
    Ok(match blocking(move || t.status(&from, &to)).await? {
        PairStatus::Ready => "installed",
        PairStatus::Download => "supported",
        PairStatus::Unsupported => "unsupported",
    }
    .to_owned())
}

/// About how many bytes `from`→`to` still downloads.
pub async fn translate_download_size(from: String, to: String) -> Result<Option<u64>, EngineError> {
    let t = translator()?;
    blocking(move || t.download_size(&from, &to)).await
}

/// How far a pair's download is, 0 to 1, while [translate_texts] waits.
pub fn watch_translate_progress(sink: StreamSink<f64>) -> Result<(), EngineError> {
    *TRANSLATE_PROGRESS.lock().unwrap_or_else(|e| e.into_inner()) = Some(sink);
    Ok(())
}

/// A language pair downloaded for translation, as "de-en".
pub struct TranslatePair {
    pub name: String,
    pub bytes: u64,
}

/// The pairs downloaded for translation, for Settings › Appearance.
pub async fn translate_pairs() -> Result<Vec<TranslatePair>, EngineError> {
    let t = translator()?;
    Ok(blocking(move || t.downloaded_pairs())
        .await?
        .into_iter()
        .map(|(name, bytes)| TranslatePair { name, bytes })
        .collect())
}

/// Deletes a downloaded pair ("de-en"); it downloads again when used.
pub async fn remove_translate_pair(name: String) -> Result<(), EngineError> {
    let t = translator()?;
    blocking(move || t.remove(&name))
        .await?
        .map_err(|e| EngineError::new(ErrorKind::Other, e))
}

/// `texts` in `to`, one for one, downloading the pair first if needed.
pub async fn translate_texts(
    texts: Vec<String>,
    from: String,
    to: String,
) -> Result<Vec<String>, EngineError> {
    let t = translator()?;
    blocking(move || {
        t.translate(
            texts,
            &from,
            &to,
            Arc::new(|p| {
                if let Some(sink) = TRANSLATE_PROGRESS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                {
                    let _ = sink.add(p);
                }
            }),
        )
    })
    .await?
    .map_err(|e| EngineError::new(ErrorKind::Unreachable, e))
}

#[frb(sync)]
pub fn accounts() -> Result<Vec<AccountInfo>, EngineError> {
    Ok(reader()?
        .accounts()?
        .iter()
        .map(AccountInfo::from)
        .collect())
}

impl From<Security> for ConnectionSecurity {
    fn from(s: Security) -> Self {
        match s {
            Security::Tls => ConnectionSecurity::Tls,
            Security::StartTls => ConnectionSecurity::StartTls,
            Security::None => ConnectionSecurity::None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsSource {
    /// A provider the engine knows.
    Known,
    /// Published by the mail domain.
    Published,
    /// Usual host names that answered.
    Guessed,
}

/// Server settings found from an email address.
#[derive(Debug, Clone)]
pub struct FoundSettings {
    pub imap_host: String,
    pub imap_port: u16,
    pub imap_security: ConnectionSecurity,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_security: ConnectionSecurity,
    pub username: String,
    pub source: SettingsSource,
    /// The JMAP session, when the domain serves JMAP: the account then
    /// uses it in place of IMAP and SMTP.
    pub jmap_url: Option<String>,
    /// The provider (`microsoft`, `google`) whose own sign-in page these
    /// servers want, in place of a password.
    pub oauth: Option<String>,
}

/// Looks for the server settings of an address. None means the person
/// has to enter them.
pub async fn discover_settings(email: String) -> Result<Option<FoundSettings>, EngineError> {
    let engine = engine()?;
    let (found, jmap_url) = engine
        .runtime
        .spawn(async move {
            // A provider the engine knows is set up the way it knows.
            if let Some(known) = autoconfig::known(&email) {
                return (Some(known), None);
            }
            let (found, jmap_url) =
                tokio::join!(autoconfig::discover(&email), jmap::discover(&email));
            let found = found.or_else(|| {
                let domain = email.rsplit_once('@')?.1.to_owned();
                jmap_url.as_ref().map(|_| autoconfig::Settings {
                    imap: Server {
                        host: format!("imap.{domain}"),
                        port: 993,
                        security: Security::Tls,
                    },
                    smtp: Server {
                        host: format!("smtp.{domain}"),
                        port: 465,
                        security: Security::Tls,
                    },
                    username: email.clone(),
                    source: Source::Published,
                    oauth: None,
                })
            });
            (found, jmap_url)
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?;
    Ok(found.map(|s| FoundSettings {
        jmap_url,
        imap_host: s.imap.host,
        imap_port: s.imap.port,
        imap_security: s.imap.security.into(),
        smtp_host: s.smtp.host,
        smtp_port: s.smtp.port,
        smtp_security: s.smtp.security.into(),
        username: s.username,
        oauth: s.oauth,
        source: match s.source {
            Source::Known => SettingsSource::Known,
            Source::Published => SettingsSource::Published,
            Source::Guessed => SettingsSource::Guessed,
        },
    }))
}

/// An outgoing server. Left out, the engine guesses `smtp.<domain>:465`.
#[derive(Debug, Clone)]
pub struct OutgoingServer {
    pub host: String,
    pub port: u16,
    pub security: ConnectionSecurity,
}

/// A server certificate the person chose to trust, by its SHA-256
/// fingerprint (`AB:CD:…`), for the server `host`.
#[derive(Debug, Clone)]
pub struct TrustedCertificate {
    pub host: String,
    pub fingerprint: String,
}

pub(crate) fn pins_of(trusted: &[TrustedCertificate]) -> Vec<piuma_core::tls::Pin> {
    trusted
        .iter()
        // Never for a big provider's server (the engine refuses those).
        .filter(|t| piuma_core::tls::can_pin(&t.host))
        .filter_map(|t| {
            Some(piuma_core::tls::Pin {
                host: t.host.trim().to_owned(),
                sha256: piuma_core::cert::parse_fingerprint(&t.fingerprint)?,
            })
        })
        .collect()
}

/// Checks the settings against the server, saves the password in the
/// system keychain and adds the account. `trusted` are certificates the
/// person chose to trust for its servers, after a [ErrorKind::Certificate].
#[allow(clippy::too_many_arguments)]
pub async fn add_imap_account(
    name: String,
    email: String,
    sender_name: String,
    color: String,
    host: String,
    port: u16,
    security: ConnectionSecurity,
    username: String,
    password: String,
    smtp: Option<OutgoingServer>,
    trusted: Vec<TrustedCertificate>,
) -> Result<AccountInfo, EngineError> {
    let domain = email
        .rsplit_once('@')
        .map(|(_, d)| d.to_owned())
        .unwrap_or_else(|| host.clone());
    let account = Account {
        id: AccountId(0),
        name,
        email: email.clone(),
        sender_name: sender_name.trim().to_owned(),
        color,
        kind: AccountKind::Imap {
            imap: Server {
                host,
                port,
                security: security.into(),
            },
            smtp: match smtp {
                Some(s) => Server {
                    host: s.host,
                    port: s.port,
                    security: s.security.into(),
                },
                None => Server {
                    host: format!("smtp.{domain}"),
                    port: 465,
                    security: Security::Tls,
                },
            },
            username,
        },
    };
    add_checked_account(account, password, trusted).await
}

/// Checks the login against a JMAP server, saves the password in the
/// system keychain and adds the account.
#[allow(clippy::too_many_arguments)]
pub async fn add_jmap_account(
    name: String,
    email: String,
    sender_name: String,
    color: String,
    session_url: String,
    password: String,
    api_token: bool,
    trusted: Vec<TrustedCertificate>,
) -> Result<AccountInfo, EngineError> {
    // An API token signs in on its own, without the address.
    let username = if api_token {
        String::new()
    } else {
        email.clone()
    };
    let account = Account {
        id: AccountId(0),
        name,
        email,
        sender_name: sender_name.trim().to_owned(),
        color,
        kind: AccountKind::Jmap {
            session_url,
            username,
        },
    };
    add_checked_account(account, password, trusted).await
}

/// Checks that an account signs in, then keeps it and its password, and
/// the certificates in `trusted` that are for its servers.
pub(crate) async fn add_checked_account(
    account: Account,
    password: String,
    trusted: Vec<TrustedCertificate>,
) -> Result<AccountInfo, EngineError> {
    let engine = engine()?;
    let pins = crate::login::for_hosts(pins_of(&trusted), &crate::login::hosts_of(&account));
    let checked = account.clone();
    let login = Login::password(&password).with_pins(pins.clone());
    engine
        .runtime
        .spawn(async move { remote::check_login(&checked, &login).await })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))??;
    let id = keep_account(&account, &pins, |id| credentials::save(id, &password))?;
    let added = store()?.account(id)?.expect("just added");
    Ok(AccountInfo::from(&added))
}

/// Adds a checked account, with its secret (`save`) and the certificates
/// trusted for its servers (`pins`, any other left out): all of it, or,
/// when one of them can't be kept, none.
pub(crate) fn keep_account(
    account: &Account,
    pins: &[piuma_core::tls::Pin],
    save: impl FnOnce(AccountId) -> Result<(), EngineError>,
) -> Result<AccountId, EngineError> {
    let hosts = crate::login::hosts_of(account);
    let pins = crate::login::for_hosts(pins.to_vec(), &hosts);
    let id = store()?.add_account(account)?;
    let kept = save(id).and_then(|()| crate::login::trust_all(id, &pins));
    if let Err(e) = kept {
        // Half an account would sign in with nothing, or trust a
        // certificate for an account that isn't there.
        let _ = crate::login::untrust(id, &hosts);
        let _ = store()?.set_setting(&crate::login::oauth_key(id.0), "");
        credentials::forget(id);
        store()?.remove_account(id)?;
        return Err(e);
    }
    Ok(id)
}

/// Whose mail a list shows: one [address] of a [group], the group, one
/// [account], or everyone's.
fn within(account: Option<i64>, group: Option<i64>, address: Option<String>) -> Within {
    match (group, address) {
        (Some(group), Some(email)) => Within::Address { group, email },
        (Some(g), None) => Within::Group(g),
        _ => account.map(AccountId).into(),
    }
}

/// How many conversations a unified folder lists; [account] keeps one
/// account's, all when None, [group] and [address] one group's or one of
/// its addresses', [tab] one half of the inbox, and [unread] only the
/// conversations with something unread.
pub fn folder_count(
    folder: MailFolder,
    account: Option<i64>,
    group: Option<i64>,
    address: Option<String>,
    tab: Option<InboxTab>,
    unread: bool,
) -> Result<u32, EngineError> {
    let store = bulk_reader()?;
    Ok(store.conversation_count(
        folder.into(),
        within(account, group, address),
        filter(&store, tab, unread),
    )?)
}

pub fn folder_unread(
    folder: MailFolder,
    account: Option<i64>,
    group: Option<i64>,
    address: Option<String>,
    tab: Option<InboxTab>,
) -> Result<u32, EngineError> {
    Ok(bulk_reader()?.unread_count(
        folder.into(),
        within(account, group, address),
        tab.map_or(Section::All, Section::from),
    )?)
}

/// Rows `offset..offset+limit` of a unified folder, newest first: one per
/// conversation, showing its newest message there. [account] keeps one
/// account's, all when None; [unread] only conversations with something
/// unread.
#[allow(clippy::too_many_arguments)]
pub fn folder_page(
    folder: MailFolder,
    account: Option<i64>,
    group: Option<i64>,
    address: Option<String>,
    tab: Option<InboxTab>,
    unread: bool,
    offset: u32,
    limit: u32,
) -> Result<Vec<InboxRow>, EngineError> {
    // The reader: paging never waits on a sync's write, nor holds it up.
    let store = bulk_reader()?;
    let scope = within(account, group, address);
    let view = filter(&store, tab, unread);
    store
        .conversations_page(folder.into(), scope.clone(), view, offset, limit)?
        .into_iter()
        .map(|mut c| {
            let copies = store.combined_copies(&c.latest, folder.into(), &scope)?;
            let seen = copies.iter().all(|m| m.flags.seen);
            if !copies.is_empty() {
                c.latest = copies[store.reply_copy(&copies)?].clone();
                c.thread = store.thread_of(c.latest.account, &c.latest.mailbox, c.latest.uid)?;
                c.messages = store
                    .conversation(c.latest.account, &c.thread)?
                    .len()
                    .max(1) as u32;
            }
            let refs = copies
                .iter()
                .map(|m| MessageRef {
                    account_id: m.account.0,
                    mailbox: m.mailbox.clone(),
                    uid: m.uid,
                })
                .collect();
            let mut row = with_files(
                &store,
                InboxRow {
                    thread: c.thread,
                    messages: c.messages,
                    folder: Some(folder),
                    ..inbox_row(&store, c.latest)
                },
            );
            if !copies.is_empty() {
                row.seen = seen;
            }
            if view.flat {
                row.thread.clear();
                row.messages = 1;
            }
            row.copies = refs;
            Ok(row)
        })
        .collect::<Result<Vec<_>, EngineError>>()
}

/// Every message of a conversation, oldest first.
pub fn conversation(account_id: i64, thread: String) -> Result<Vec<InboxRow>, EngineError> {
    let store = store()?;
    let messages = store.conversation(AccountId(account_id), &thread)?;
    let count = messages.len() as u32;
    Ok(messages
        .into_iter()
        .map(|(m, folder)| InboxRow {
            thread: thread.clone(),
            messages: count,
            folder: folder.map(MailFolder::from),
            ..inbox_row(&store, m)
        })
        .collect())
}

/// "In short" over a long conversation, as in `FeatureSummary`: found on
/// this device from the messages already here.
#[derive(Debug, Clone)]
pub struct ThreadBrief {
    pub points: Vec<String>,
    /// What the last message asks of you, in its own words.
    pub your_turn: Option<String>,
    /// Who asks it.
    pub asked_by: String,
    /// The messages' own words, for the device's own model to rewrite
    /// [points] from where it has one.
    pub transcript: String,
}

/// The gist of a conversation; None when it is short or plain. Messages
/// not downloaded yet count with their preview.
pub fn thread_brief(account_id: i64, thread: String) -> Result<Option<ThreadBrief>, EngineError> {
    let store = store()?;
    let messages = store.conversation(AccountId(account_id), &thread)?;
    let mine: Vec<String> = store
        .accounts()?
        .into_iter()
        .map(|a| a.email.to_lowercase())
        .collect();
    let mut notes = Vec::new();
    let mut lines = Vec::new();
    for (m, _) in &messages {
        let text = match store.full_body(m.account, &m.mailbox, m.uid)? {
            Some(body) => {
                piuma_core::brief::own_words(&reading::readable(&body.text, body.html.as_deref()))
            }
            None => m.preview.clone(),
        };
        let own = mine.contains(&m.from_email.to_lowercase());
        let who = if own {
            "You"
        } else {
            first_name(&m.from_name, &m.from_email)
        };
        lines.push((who.to_owned(), text.clone()));
        notes.push(piuma_core::brief::Note { mine: own, text });
    }
    let Some(brief) = piuma_core::brief::thread(&notes) else {
        return Ok(None);
    };
    let last = &messages[messages.len() - 1].0;
    Ok(Some(ThreadBrief {
        points: brief.points,
        your_turn: brief.your_turn,
        asked_by: first_name(&last.from_name, &last.from_email).to_owned(),
        transcript: piuma_core::brief::transcript(&lines, TRANSCRIPT_CHARS),
    }))
}

/// About 2,500 tokens: room for the instructions and the answer within
/// the 4,000 Gemini Nano and Apple's model take.
const TRANSCRIPT_CHARS: usize = 9000;

fn first_name<'a>(name: &'a str, email: &'a str) -> &'a str {
    if name.is_empty() {
        email.split('@').next().unwrap_or_default()
    } else {
        name.split_whitespace().next().unwrap_or_default()
    }
}

/// "In short" on a sender's card; None for someone who wrote once.
#[derive(Debug, Clone)]
pub struct SenderBriefInfo {
    pub recent: u32,
    pub topic: Option<String>,
    pub waiting: bool,
}

#[frb(sync)]
pub fn sender_brief(email: String) -> Result<Option<SenderBriefInfo>, EngineError> {
    let store = reader()?;
    let mail = store.from_sender(&email, 20)?;
    // Only a person waits for a reply: not a booking, a list, a no-reply.
    let person = match mail.first() {
        Some(m) => store.by_person(m.account, &m.mailbox, m.uid)?,
        None => false,
    };
    // One letter per message: Gmail lists the same one in the inbox and
    // in All Mail, which would count an old thread twice.
    let mut seen = std::collections::HashSet::new();
    let letters: Vec<piuma_core::brief::Letter> = mail
        .into_iter()
        .filter(|m| m.reply.message_id.is_empty() || seen.insert(m.reply.message_id.clone()))
        .map(|m| piuma_core::brief::Letter {
            subject: m.subject,
            received_at: m.received_at,
            answered: m.flags.answered,
        })
        .collect();
    let last = store.last_sent_to(&email)?;
    Ok(
        piuma_core::brief::sender(&letters, last, now_secs()).map(|b| SenderBriefInfo {
            recent: b.recent,
            topic: b.topic,
            waiting: b.waiting && person,
        }),
    )
}

/// How much a sender writes, for a newsletter's card.
#[derive(Debug, Clone)]
pub struct SenderStats {
    /// Emails in the last [SENDER_STATS_DAYS] days.
    pub recent: u32,
    /// Of those, opened.
    pub opened: u32,
    /// Their mail goes to Newsletters.
    pub in_newsletters: bool,
}

/// The days [sender_stats] looks back.
pub const SENDER_STATS_DAYS: u32 = 56;

#[frb(sync)]
pub fn sender_stats(email: String) -> Result<SenderStats, EngineError> {
    let since = now_secs() - SENDER_STATS_DAYS as i64 * 86_400;
    let (recent, opened, in_newsletters) = reader()?.sender_stats(&email, since)?;
    Ok(SenderStats {
        recent,
        opened,
        in_newsletters,
    })
}

/// One message as a list row, with its conversation, e.g. to open it from
/// a notification. None when it is gone.
pub fn message_row(
    account_id: i64,
    mailbox: String,
    uid: u32,
) -> Result<Option<InboxRow>, EngineError> {
    let store = store()?;
    let account = AccountId(account_id);
    let Some(m) = store.message(account, &mailbox, uid)? else {
        return Ok(None);
    };
    Ok(Some(in_conversation(&store, inbox_row(&store, m))?))
}

/// [row] with the conversation and the folder it belongs to, so it opens
/// with the rest and with that folder's actions (no Reply in Sent).
pub(crate) fn in_conversation(store: &Store, row: InboxRow) -> Result<InboxRow, EngineError> {
    let account = AccountId(row.account_id);
    let folder = store
        .folder_of(account, &row.mailbox, row.uid)?
        .map(MailFolder::from)
        .or(row.folder);
    let thread = store.thread_of(account, &row.mailbox, row.uid)?;
    let messages = if thread.is_empty() {
        1
    } else {
        store.conversation(account, &thread)?.len().max(1) as u32
    };
    Ok(InboxRow {
        thread,
        messages,
        folder,
        ..row
    })
}

pub(crate) fn inbox_row(store: &Store, m: MessageSummary) -> InboxRow {
    let labels = store
        .message_labels(m.account, &m.mailbox, m.uid)
        .unwrap_or_default();
    InboxRow {
        copies: Vec::new(),
        labels,
        account_id: m.account.0,
        mailbox: m.mailbox,
        uid: m.uid,
        from_name: m.from_name,
        from_email: m.from_email,
        subject: m.subject,
        preview: m.preview,
        received_at: m.received_at,
        seen: m.flags.seen,
        flagged: m.flags.flagged,
        message_id: m.reply.message_id,
        references: m.reply.references,
        reply_to: m.reply.reply_to,
        to: m.to,
        thread: String::new(),
        messages: 1,
        folder: None,
        files: 0,
        pictures: 0,
        invite: false,
    }
}

/// Unpaged combined views (labels, snoozed and waiting) use the same
/// identity rule; pagination for the large inbox stays in SQLite.
#[frb(ignore)]
pub(crate) trait CombinedRow {
    fn row(&mut self) -> &mut InboxRow;
}
#[frb(ignore)]
impl CombinedRow for InboxRow {
    fn row(&mut self) -> &mut InboxRow {
        self
    }
}
#[frb(ignore)]
impl CombinedRow for SnoozedRow {
    fn row(&mut self) -> &mut InboxRow {
        &mut self.row
    }
}
#[frb(ignore)]
impl CombinedRow for WaitingRow {
    fn row(&mut self) -> &mut InboxRow {
        &mut self.row
    }
}

pub(crate) fn combine_rows<T: CombinedRow>(
    store: &Store,
    rows: Vec<T>,
) -> Result<Vec<T>, EngineError> {
    let mut rows: Vec<Option<T>> = rows.into_iter().map(Some).collect();
    let mut groups: std::collections::HashMap<String, Vec<usize>> = Default::default();
    for (i, item) in rows.iter_mut().enumerate() {
        let row = item.as_mut().unwrap().row();
        if !row.message_id.is_empty() {
            groups.entry(row.message_id.clone()).or_default().push(i);
        }
    }
    for indices in groups.values() {
        let mut copies = Vec::new();
        for &i in indices {
            let row = rows[i].as_mut().unwrap().row();
            if let Some(m) = store.message(AccountId(row.account_id), &row.mailbox, row.uid)? {
                copies.push(m);
            }
        }
        if copies.len() != indices.len() || !copies.iter().any(|m| m.account != copies[0].account) {
            continue;
        }
        let chosen = indices[store.reply_copy(&copies)?];
        let mut kept = rows[chosen].take().unwrap();
        let row = kept.row();
        row.seen = copies.iter().all(|m| m.flags.seen);
        row.copies = copies
            .iter()
            .map(|m| MessageRef {
                account_id: m.account.0,
                mailbox: m.mailbox.clone(),
                uid: m.uid,
            })
            .collect();
        for &i in indices {
            rows[i] = None;
        }
        rows[indices[0]] = Some(kept);
    }
    Ok(rows.into_iter().flatten().collect())
}

/// [row] with the files attached to its message, and its invite.
pub(crate) fn with_files(store: &Store, row: InboxRow) -> InboxRow {
    let account = AccountId(row.account_id);
    let (files, pictures) = store
        .file_count(account, &row.mailbox, row.uid)
        .unwrap_or_default();
    let invite = store
        .has_invite(account, &row.mailbox, row.uid)
        .unwrap_or_default();
    InboxRow {
        files,
        pictures,
        invite,
        ..row
    }
}

/// Conversations per period, for the list's section headers. `edges` are
/// descending timestamps; the result has one count per pair of edges.
pub fn folder_counts_between(
    folder: MailFolder,
    account: Option<i64>,
    group: Option<i64>,
    address: Option<String>,
    tab: Option<InboxTab>,
    unread: bool,
    edges: Vec<i64>,
) -> Result<Vec<u32>, EngineError> {
    let store = bulk_reader()?;
    let within = within(account, group, address);
    let section = filter(&store, tab, unread);
    edges
        .windows(2)
        .map(|w| {
            Ok(store.conversation_count_between(
                folder.into(),
                within.clone(),
                section,
                w[1],
                w[0],
            )?)
        })
        .collect()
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

fn emit(event: SyncEvent) {
    let sink = SYNC_SINK.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(sink) = sink {
        let _ = sink.add(event);
    }
}

/// Follows every account not followed yet, and sends what happens to
/// this stream from now on. Safe to call again, after adding an account.
pub fn start_sync(sink: StreamSink<SyncEvent>) -> Result<(), EngineError> {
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

/// The `reason` of a [SyncEventKind::SignInFailed] for a server
/// certificate that was refused, rather than the password.
pub const CERTIFICATE_REFUSED: &str = "certificate";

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
            super::away::keep_on_time(outbox_account.clone(), outbox_password.clone());
            super::contacts::after_mail_check(outbox_account.clone(), outbox_password.clone());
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
            WatchEvent::Offline { reason, .. } => SyncEvent {
                reason,
                ..SyncEvent::new(SyncEventKind::Offline, id.0)
            },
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
mod seen_rollback_tests {
    use super::*;
    use piuma_core::model::ReplyInfo;
    use piuma_core::{Flags, ListInfo, Security, Server};

    fn message(account: AccountId, mailbox: &str, uid: u32) -> MessageSummary {
        MessageSummary {
            account,
            mailbox: mailbox.into(),
            uid,
            from_name: "Julia".into(),
            from_email: "julia@example.org".into(),
            to: String::new(),
            subject: format!("Message {uid}"),
            preview: String::new(),
            received_at: 1_000 + uid as i64,
            flags: Flags::default(),
            reply: ReplyInfo::default(),
            list: ListInfo::default(),
        }
    }

    /// Marked read in two folders; the server took the first and refused
    /// the second: only the second goes back to unread and leaves the
    /// queue.
    #[test]
    fn a_failed_push_undoes_only_the_folders_the_server_did_not_take() {
        let mut store = Store::open_in_memory().unwrap();
        let server = Server {
            host: "127.0.0.1".into(),
            port: 1,
            security: Security::None,
        };
        let id = store
            .add_account(&Account {
                id: AccountId(0),
                name: "Test".into(),
                email: "me@example.org".into(),
                sender_name: String::new(),
                color: "#2F8F83".into(),
                kind: AccountKind::Imap {
                    imap: server.clone(),
                    smtp: server,
                    username: "me".into(),
                },
            })
            .unwrap();
        store
            .upsert_messages(&[message(id, "INBOX", 1), message(id, "Work", 2)])
            .unwrap();
        let list = vec![("INBOX".to_owned(), 1), ("Work".to_owned(), 2)];
        for (mailbox, uid) in &list {
            store.set_seen(id, mailbox, *uid, true).unwrap();
            store
                .queue_change(id, mailbox, *uid, Change::Seen(true))
                .unwrap();
        }
        // The inbox went through and was settled, as the push does.
        store.settle_seen(id, "INBOX", &[1], true).unwrap();
        undo_seen(&store, id, &list, &["INBOX".to_owned()], true).unwrap();
        let seen = |m: &str, u| store.message(id, m, u).unwrap().unwrap().flags.seen;
        assert!(seen("INBOX", 1), "delivered: stays read");
        assert!(!seen("Work", 2), "not delivered: back to unread");
        assert!(store.pending_changes(id).unwrap().is_empty());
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

/// What new mail deserves a notification, by the person's settings.
pub(crate) fn notices_for(arrived: &[notify::Arrival], store: &Mutex<Store>) -> Vec<MailNotice> {
    if arrived.is_empty() {
        return Vec::new();
    }
    let Ok(store) = hold(store) else {
        return Vec::new();
    };
    let settings = notify::Settings::load(&store).unwrap_or_default();
    // Groups with notices off stay quiet, and so do muted conversations.
    let mut arrived: Vec<notify::Arrival> = arrived
        .iter()
        .filter(|a| {
            store
                .notifies(a.summary.account, &a.summary.reply.recipients)
                .unwrap_or(true)
                && !store
                    .thread_muted(a.summary.account, &a.summary.mailbox, a.summary.uid)
                    .unwrap_or(false)
        })
        .cloned()
        .collect();
    // Senders written to, conversations replied to and the person's own
    // addresses are people.
    let _ = notify::known_people(&store, &mut arrived);
    notify::notices(&arrived, &settings, now_secs())
        .into_iter()
        .filter(|n| !store.is_muted(&n.sender_email).unwrap_or(false))
        .map(Into::into)
        .collect()
}

/// The reminders due now, each given once: sent mail nobody has replied
/// to, back as "Remind me" asked; and the Vault's, a parcel on its
/// delivery day, a bill within three days of its due date, as the
/// switches in Settings › Notifications allow. None before 8:00 or in the
/// night's quiet hours. First, once quiet hours that held notices back are
/// over, "While you were away". `utc_offset_minutes` says where "today"
/// is.
pub fn vault_reminders(utc_offset_minutes: i32) -> Result<Vec<MailNotice>, EngineError> {
    let now = now_secs();
    let week_minute = notify::week_minute_at(now, utc_offset_minutes);
    let store = store()?;
    let settings = notify::Settings::load(&store)?;
    let mut notices = Vec::new();
    if let Some(away) = notify::take_away(&store, &settings, week_minute)? {
        notices.push(MailNotice {
            account_id: 0,
            mailbox: "INBOX".into(),
            uid: 0,
            sender: String::new(),
            sender_email: String::new(),
            subject: String::new(),
            preview: String::new(),
            count: away.emails,
            reminder: None,
            people: false,
            silent: false,
            away: Some(AwayInfo {
                emails: away.emails,
                people: away.people,
                names: away.names,
            }),
            no_reply: None,
        });
    }
    if settings.mode == notify::Mode::Off || !settings.reminders_at(week_minute) {
        return Ok(notices);
    }
    let day = |at: i64| (at + i64::from(utc_offset_minutes) * 60).div_euclid(86_400);
    for (m, _) in store.take_reminded(now)? {
        notices.push(MailNotice {
            account_id: m.account.0,
            mailbox: m.mailbox,
            uid: m.uid,
            sender: waits_on(&m.to),
            sender_email: String::new(),
            subject: m.subject,
            preview: String::new(),
            count: 1,
            reminder: None,
            people: false,
            silent: false,
            away: None,
            no_reply: Some(NoReplyInfo {
                sent_days_ago: (day(now) - day(m.received_at)).max(0) as u32,
            }),
        });
    }
    if !(settings.parcels || settings.due) {
        return Ok(notices);
    }
    let today = piuma_core::vault::Day::local(now, utc_offset_minutes);
    for (m, _, card) in store.vault_cards(None, now - piuma_core::store::VAULT_SPAN)? {
        let Some(remind) = piuma_core::vault::remind(&card, today) else {
            continue;
        };
        let due_in = match remind {
            piuma_core::vault::Remind::Parcel if settings.parcels => None,
            piuma_core::vault::Remind::Due(days) if settings.due => Some(days as u32),
            _ => continue,
        };
        if !store.take_vault_notice(&card.key, remind.tag(), now)? {
            continue;
        }
        notices.push(MailNotice {
            account_id: m.account.0,
            mailbox: m.mailbox,
            uid: m.uid,
            sender: card.merchant.clone(),
            sender_email: String::new(),
            subject: card.title.clone(),
            preview: String::new(),
            count: 1,
            people: false,
            silent: false,
            away: None,
            no_reply: None,
            reminder: Some(VaultReminder {
                due_in,
                merchant: card.merchant,
                title: card.title,
                time: card.time,
                amount: card.amount,
                currency: card.currency,
                key: card.key,
            }),
        });
    }
    Ok(notices)
}

/// Who sent mail waits on, as a notice names them: the first person it
/// went to, by first name ("Luca" for "Luca Bianchi, Sara Conti"), or the
/// address when that is all there is.
fn waits_on(to: &str) -> String {
    let first = to.split(',').next().unwrap_or("").trim();
    if first.contains('@') {
        return first.to_owned();
    }
    first.split_whitespace().next().unwrap_or(first).to_owned()
}

/// True while Android's background service shows the notifications, so
/// the app does not show them twice.
#[frb(sync)]
pub fn native_notices() -> bool {
    crate::background::enabled()
}

/// Android only, where the app keeps passwords in the Android Keystore:
/// hands one over at start, before [`start_sync`]. Elsewhere it does
/// nothing; the engine reads the system keychain itself.
#[frb(sync)]
pub fn remember_password(account_id: i64, password: String) {
    #[cfg(target_os = "android")]
    credentials::remember(AccountId(account_id), &password);
    #[cfg(not(target_os = "android"))]
    let _ = (account_id, password);
}

/// Checks a new password for an account whose sign-in failed, saves it in
/// the system keychain and follows the account again. `trusted` are
/// certificates the person chose to trust for its servers, after a
/// [ErrorKind::Certificate]: kept only once the check went through, and
/// only for the account's own servers.
pub async fn sign_in_again(
    account_id: i64,
    password: String,
    trusted: Vec<TrustedCertificate>,
) -> Result<(), EngineError> {
    let engine = engine()?;
    let id = AccountId(account_id);
    let account = store()?
        .account(id)?
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "no such account"))?;
    let hosts = crate::login::hosts_of(&account);
    let new_pins = crate::login::for_hosts(pins_of(&trusted), &hosts);
    let checked = account.clone();
    let login = Login::password(&password).with_pins(crate::login::with_new(id, &hosts, &new_pins));
    engine
        .runtime
        .spawn(async move { remote::check_login(&checked, &login).await })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))??;
    credentials::save(id, &password)?;
    // Only now: the sign-in went through with them.
    crate::login::trust_all(id, &new_pins)?;
    crate::login::forget_session(id);
    // A watcher still waiting for the missing password starts over now,
    // not at its next look.
    stop_watching(id);
    watch_account(account)
}

/// The readable text of a message. Downloads it the first time.
pub async fn message_body(
    account_id: i64,
    mailbox: String,
    uid: u32,
) -> Result<String, EngineError> {
    let id = AccountId(account_id);
    if let Some(text) = store()?.body(id, &mailbox, uid)? {
        return Ok(text);
    }
    Ok(full_body(id, mailbox, uid).await?.text)
}

/// Text and HTML, from the cache or the server.
async fn full_body(id: AccountId, mailbox: String, uid: u32) -> Result<Body, EngineError> {
    let engine = engine()?;
    if let Some(body) = store()?.full_body(id, &mailbox, uid)? {
        return Ok(body);
    }
    let account = store()?
        .account(id)?
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "unknown account"))?;
    let password = crate::login::load(id)?;
    let store = engine.store.clone();
    engine
        .runtime
        .spawn(async move {
            let mut conn = Remote::open(&account, &password).await?;
            let body = conn.full_body(&store, id, &mailbox, uid).await?;
            conn.close().await;
            Ok::<_, RemoteError>(body)
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
        .map_err(EngineError::from)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Paragraph,
    Heading,
    ListItem,
    Image,
    Rule,
    Code,
}

/// A run of text with one look.
#[derive(Debug, Clone)]
pub struct TextSpan {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    /// Already cleaned of tracking parameters. http, https or mailto.
    pub link: Option<String>,
    /// The text shows a different address than where the link goes.
    pub suspicious: bool,
}

#[derive(Debug, Clone)]
pub struct BodyImage {
    /// Remote address, empty when the image is in `data`.
    pub url: String,
    pub data: Option<Vec<u8>>,
    pub alt: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub link: Option<String>,
}

#[derive(Debug, Clone)]
pub struct BodyBlock {
    pub kind: BlockKind,
    /// Heading level (1 large, 2 small) or list depth.
    pub level: u8,
    /// Quote depth, 0 when not quoted.
    pub quote: u8,
    pub marker: String,
    pub spans: Vec<TextSpan>,
    pub image: Option<BodyImage>,
    /// The direction the email's markup sets (`dir`): true right to left,
    /// false left to right, none when it leaves it to the text.
    pub rtl: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackerKind {
    Pixel,
    Font,
    Style,
}

#[derive(Debug, Clone)]
pub struct StoppedTracker {
    pub kind: TrackerKind,
    pub host: String,
    pub count: u32,
}

/// A message made safe to read: see `piuma_core::reading`.
/// A file attached to a message.
#[derive(Debug, Clone)]
pub struct AttachmentInfo {
    /// Where it is in the message, to fetch it with [save_attachment].
    pub part_id: u32,
    pub name: String,
    pub mime: String,
    pub size: u64,
    /// Why it deserves a word before it opens, from its name.
    pub risk: Option<FileRisk>,
}

/// Why a file deserves a word before it opens (`ProtectionToApprove`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileRisk {
    /// A program or a script.
    Program,
    /// A program named like a document ("invoice.pdf.exe").
    Disguised,
    /// An Office file with macros.
    Macros,
    /// An archive locked with a password.
    Locked,
    /// A web page, which opens in the browser.
    Web,
}

impl From<files::FileRisk> for FileRisk {
    fn from(r: files::FileRisk) -> Self {
        match r {
            files::FileRisk::Program => FileRisk::Program,
            files::FileRisk::Disguised => FileRisk::Disguised,
            files::FileRisk::Macros => FileRisk::Macros,
            files::FileRisk::Locked => FileRisk::Locked,
            files::FileRisk::Web => FileRisk::Web,
        }
    }
}

/// Why a file deserves a word before it opens, from its name.
pub(crate) fn file_risk(name: &str) -> Option<FileRisk> {
    files::file_risk(name).map(Into::into)
}

/// Whether a saved file is an archive locked with a password, which no
/// scanner can look into: opening it asks first.
pub async fn locked_archive(path: String) -> bool {
    std::fs::read(&path).is_ok_and(|data| files::locked_archive(&data))
}

#[derive(Debug, Clone)]
pub struct ReadableMessage {
    pub blocks: Vec<BodyBlock>,
    pub attachments: Vec<AttachmentInfo>,
    pub remote_images: u32,
    pub trackers: Vec<StoppedTracker>,
    pub links_cleaned: u32,
    /// The sender is trusted: their images load on their own.
    pub trusted: bool,
    /// Remote images wait for consent (the default).
    pub block_images: bool,
    /// The calendar invite it carries, if any.
    pub invite: Option<InviteInfo>,
    /// Days with a time in its words, offered for a calendar.
    pub dates: Vec<super::calendars::FoundDateInfo>,
    /// It was built as a layout: its original is worth a look.
    pub layout: bool,
    /// The language it is written in ("de"), when sure, for Translate.
    pub language: Option<String>,
}

/// An email as it was sent, made safe for the web view.
#[derive(Debug, Clone)]
pub struct OriginalMessage {
    pub html: String,
    /// Links whose text shows another site: the link, and that text.
    pub suspicious: Vec<SuspiciousLink>,
}

#[derive(Debug, Clone)]
pub struct SuspiciousLink {
    pub link: String,
    pub shown: String,
}

/// How many remote images an original fetches at most.
const ORIGINAL_IMAGES: usize = 60;

/// The message's original layout (`OriginalToApprove`). With
/// `load_images`, its remote images come in too, fetched by the engine.
pub async fn message_original(
    account_id: i64,
    mailbox: String,
    uid: u32,
    load_images: bool,
) -> Result<OriginalMessage, EngineError> {
    let id = AccountId(account_id);
    let body = full_body(id, mailbox.clone(), uid).await?;
    let Some(html) = body.html.filter(|h| !h.trim().is_empty()) else {
        return Err(EngineError::new(ErrorKind::Other, "no HTML to show"));
    };
    let settings = privacy_settings()?;
    let options = reading::Options {
        stop_pixels: settings.stop_pixels,
        clean_links: settings.clean_links,
        warn_links: settings.warn_links,
    };
    let mut loaded = original::Loaded::new();
    if load_images {
        let mut urls = original::remote_images(&html, options);
        urls.dedup();
        urls.truncate(ORIGINAL_IMAGES);
        // All at once, each on its own; one that fails stays a placeholder.
        let runtime = &engine()?.runtime;
        let tasks: Vec<_> = urls
            .into_iter()
            .map(|u| runtime.spawn(async move { (images::fetch(&u).await.ok(), u) }))
            .collect();
        for task in tasks {
            if let Ok((Some(bytes), url)) = task.await {
                loaded.insert(url, bytes);
            }
        }
    }
    let store = store()?;
    let made = original::original(
        &html,
        options,
        &|cid| store.inline_image(id, &mailbox, uid, cid).ok().flatten(),
        &loaded,
    );
    Ok(OriginalMessage {
        html: made.html,
        suspicious: made
            .suspicious
            .into_iter()
            .map(|(link, shown)| SuspiciousLink { link, shown })
            .collect(),
    })
}

const BLOCK_IMAGES: &str = "privacy.block_remote_images";
const STOP_PIXELS: &str = "privacy.stop_pixels";
const CLEAN_LINKS: &str = "privacy.clean_links";
const WARN_LINKS: &str = "privacy.warn_links";
const VERIFIED_SENDER: &str = "privacy.verified_sender";
pub(crate) const SENDER_PICTURES: &str = "privacy.sender_pictures";
const WEBSITE_ICONS: &str = "privacy.website_icons";

/// The switches of Privacy & security. All on unless turned off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrivacySettings {
    pub block_images: bool,
    pub stop_pixels: bool,
    pub clean_links: bool,
    pub warn_links: bool,
    /// "Show verified sender": the mark of DKIM, SPF and DMARC.
    pub verified_sender: bool,
    /// "Sender pictures": contact photos and verified company logos.
    pub sender_pictures: bool,
    /// "Website icons": for companies without a logo.
    pub website_icons: bool,
}

pub(crate) fn switch(store: &Store, key: &str) -> Result<bool, EngineError> {
    Ok(store.setting(key)?.as_deref() != Some("false"))
}

pub fn privacy_settings() -> Result<PrivacySettings, EngineError> {
    let store = store()?;
    Ok(PrivacySettings {
        block_images: switch(&store, BLOCK_IMAGES)?,
        stop_pixels: switch(&store, STOP_PIXELS)?,
        clean_links: switch(&store, CLEAN_LINKS)?,
        warn_links: switch(&store, WARN_LINKS)?,
        verified_sender: switch(&store, VERIFIED_SENDER)?,
        sender_pictures: switch(&store, SENDER_PICTURES)?,
        website_icons: switch(&store, WEBSITE_ICONS)?,
    })
}

/// Whether the sender of a message read here is verified: the account's
/// server vouched for its From. False while "Show verified sender" is off.
#[frb(sync)]
pub fn sender_verified(account_id: i64, mailbox: String, uid: u32) -> Result<bool, EngineError> {
    let store = reader()?;
    Ok(switch(&store, VERIFIED_SENDER)?
        && store.sender_verified(AccountId(account_id), &mailbox, uid)?)
}

/// Why a message's sender isn't who they say, for the reader's warning
/// band (`ProtectionToApprove` section 2).
#[derive(Debug, Clone)]
pub struct SenderWarning {
    pub kind: SenderWarningKind,
    /// The domain in From.
    pub domain: String,
    /// The domain it looks like, and how many emails came from that one.
    pub like: Option<String>,
    pub like_count: u32,
    /// The company its name claims.
    pub brand: Option<String>,
    pub dmarc_failed: bool,
    pub signed_by: Option<String>,
    pub sent_by: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SenderWarningKind {
    LooksLike,
    Brand,
    DmarcFailed,
}

/// The warning for a message's sender, or None when nothing is wrong or
/// its body isn't kept yet.
pub fn sender_warning(
    account_id: i64,
    mailbox: String,
    uid: u32,
) -> Result<Option<SenderWarning>, EngineError> {
    use piuma_core::store::WarningKind;
    let store = bulk_reader()?;
    Ok(store
        .sender_warning(AccountId(account_id), &mailbox, uid)?
        .map(|w| {
            let (kind, like, like_count, brand) = match w.kind {
                WarningKind::LooksLike { like, count } => {
                    (SenderWarningKind::LooksLike, Some(like), count, None)
                }
                WarningKind::Brand { brand } => (SenderWarningKind::Brand, None, 0, Some(brand)),
                WarningKind::DmarcFailed => (SenderWarningKind::DmarcFailed, None, 0, None),
            };
            SenderWarning {
                kind,
                domain: w.domain,
                like,
                like_count,
                brand,
                dmarc_failed: w.dmarc_failed,
                signed_by: w.signed_by,
                sent_by: w.sent_by,
            }
        }))
}

pub fn set_privacy_settings(settings: PrivacySettings) -> Result<(), EngineError> {
    let store = store()?;
    for (key, on) in [
        (BLOCK_IMAGES, settings.block_images),
        (STOP_PIXELS, settings.stop_pixels),
        (CLEAN_LINKS, settings.clean_links),
        (WARN_LINKS, settings.warn_links),
        (VERIFIED_SENDER, settings.verified_sender),
        (SENDER_PICTURES, settings.sender_pictures),
        (WEBSITE_ICONS, settings.website_icons),
    ] {
        store.set_setting(key, if on { "true" } else { "false" })?;
    }
    Ok(())
}

/// The switches of Settings › Features. All on unless turned off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeatureSettings {
    pub newsletters: bool,
    pub vault: bool,
    pub attachments: bool,
    /// "In short" above long conversations.
    pub in_short: bool,
    pub translate: bool,
    /// "Add to calendar" for dates found in the text.
    pub found_dates: bool,
}

const FEATURES: [&str; 6] = [
    features::NEWSLETTERS,
    features::VAULT,
    features::ATTACHMENTS,
    features::IN_SHORT,
    features::TRANSLATE,
    features::FOUND_DATES,
];

#[frb(sync)]
pub fn feature_settings() -> Result<FeatureSettings, EngineError> {
    let store = reader()?;
    let [newsletters, vault, attachments, in_short, translate, found_dates] = FEATURES.map(|key| {
        store
            .setting(key)
            .map(|v| v.as_deref() != Some(features::OFF))
    });
    Ok(FeatureSettings {
        newsletters: newsletters?,
        vault: vault?,
        attachments: attachments?,
        in_short: in_short?,
        translate: translate?,
        found_dates: found_dates?,
    })
}

pub fn set_feature_settings(settings: FeatureSettings) -> Result<(), EngineError> {
    let before = feature_settings()?;
    let store = store()?;
    let pairs = [
        (before.newsletters, settings.newsletters),
        (before.vault, settings.vault),
        (before.attachments, settings.attachments),
        (before.in_short, settings.in_short),
        (before.translate, settings.translate),
        (before.found_dates, settings.found_dates),
    ];
    for (key, (was, on)) in FEATURES.into_iter().zip(pairs) {
        if was != on {
            store.set_feature(key, on)?;
        }
    }
    Ok(())
}

/// Settings › Rules & folders: read newsletters more than a week old leave
/// for Archive with the next sync. On unless turned off.
pub fn archive_read_newsletters() -> Result<bool, EngineError> {
    Ok(store()?.setting(ARCHIVE_READ_NEWSLETTERS)?.as_deref() != Some("off"))
}

pub fn set_archive_read_newsletters(on: bool) -> Result<(), EngineError> {
    store()?.set_setting(ARCHIVE_READ_NEWSLETTERS, if on { "on" } else { "off" })?;
    Ok(())
}

/// The nightly built-in rule of Settings › Rules & folders: newsletters
/// left unopened for 30 days leave for Archive. Off unless turned on.
pub struct UnopenedNewsletters {
    pub on: bool,
    /// How many it archived on this device, every account.
    pub archived: u32,
}

pub fn unopened_newsletters() -> Result<UnopenedNewsletters, EngineError> {
    let store = store()?;
    Ok(UnopenedNewsletters {
        on: store.setting(ARCHIVE_UNOPENED_NEWSLETTERS)?.as_deref() == Some("on"),
        archived: store
            .setting(UNOPENED_ARCHIVED)?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0),
    })
}

pub fn set_unopened_newsletters(on: bool) -> Result<(), EngineError> {
    store()?.set_setting(ARCHIVE_UNOPENED_NEWSLETTERS, if on { "on" } else { "off" })?;
    Ok(())
}

/// "Notify me about" in Settings › Notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyMode {
    People,
    All,
    Off,
}

/// Settings › Notifications. Times are minutes after local midnight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotifySettings {
    pub mode: NotifyMode,
    pub quiet: bool,
    pub quiet_from: u16,
    pub quiet_to: u16,
    /// Quiet all day on Saturday and Sunday.
    pub weekends: bool,
    /// While quiet: no notices (summed up at the end), not just no sound.
    pub hold: bool,
    /// Vault: parcels on their delivery day, bills three days ahead.
    pub parcels: bool,
    pub due: bool,
}

impl From<notify::Settings> for NotifySettings {
    fn from(s: notify::Settings) -> Self {
        NotifySettings {
            mode: match s.mode {
                notify::Mode::People => NotifyMode::People,
                notify::Mode::All => NotifyMode::All,
                notify::Mode::Off => NotifyMode::Off,
            },
            quiet: s.quiet,
            quiet_from: s.quiet_from,
            quiet_to: s.quiet_to,
            weekends: s.weekends,
            hold: s.hold,
            parcels: s.parcels,
            due: s.due,
        }
    }
}

impl NotifySettings {
    fn to_core(self) -> notify::Settings {
        notify::Settings {
            mode: match self.mode {
                NotifyMode::People => notify::Mode::People,
                NotifyMode::All => notify::Mode::All,
                NotifyMode::Off => notify::Mode::Off,
            },
            quiet: self.quiet,
            quiet_from: self.quiet_from,
            quiet_to: self.quiet_to,
            weekends: self.weekends,
            hold: self.hold,
            parcels: self.parcels,
            due: self.due,
        }
    }
}

#[frb(sync)]
pub fn notify_settings() -> Result<NotifySettings, EngineError> {
    Ok(notify::Settings::load(&*reader()?)?.into())
}

#[frb(sync)]
pub fn set_notify_settings(settings: NotifySettings) -> Result<(), EngineError> {
    Ok(settings.to_core().save(&*store()?)?)
}

/// Set once the phone inbox has shown how a row swipes.
const SWIPE_HINT: &str = "hint.swipe_played";

/// Whether the phone's swipe hint is still to play. The first ask says
/// yes and marks it played, so it plays once on this device.
#[frb(sync)]
pub fn take_swipe_hint() -> Result<bool, EngineError> {
    let store = store()?;
    if store.setting(SWIPE_HINT)?.is_some() {
        return Ok(false);
    }
    store.set_setting(SWIPE_HINT, "true")?;
    Ok(true)
}

const THEME: &str = "appearance.theme";
const COMPACT: &str = "appearance.compact";
const PREVIEW_LINES: &str = "appearance.preview_lines";
const TRANSLATE_INTO: &str = "appearance.translate_into";
const LANGUAGE: &str = "appearance.language";
const OPEN_IN: &str = "appearance.open_in";

/// Settings › Appearance: light, dark, or as the system is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeChoice {
    Light,
    Dark,
    Automatic,
}

/// Settings › Appearance. Automatic, comfortable rows, two lines of
/// preview until changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppearanceSettings {
    pub theme: ThemeChoice,
    pub compact: bool,
    pub preview_lines: u8,
    /// Translate's target language ("it"); None follows the app's.
    pub translate_into: Option<String>,
    /// The app's language ("it"); None follows the device's.
    pub language: Option<String>,
    /// An email built as a layout opens as it was sent (true) or in the
    /// clean reading view (false, the default). Remote images wait for
    /// consent either way.
    pub open_original: bool,
}

#[frb(sync)]
pub fn appearance_settings() -> Result<AppearanceSettings, EngineError> {
    let store = reader()?;
    Ok(AppearanceSettings {
        theme: match store.setting(THEME)?.as_deref() {
            Some("light") => ThemeChoice::Light,
            Some("dark") => ThemeChoice::Dark,
            _ => ThemeChoice::Automatic,
        },
        compact: store.setting(COMPACT)?.as_deref() == Some("true"),
        preview_lines: if store.setting(PREVIEW_LINES)?.as_deref() == Some("1") {
            1
        } else {
            2
        },
        translate_into: store.setting(TRANSLATE_INTO)?.filter(|l| !l.is_empty()),
        language: store.setting(LANGUAGE)?.filter(|l| !l.is_empty()),
        // Only an explicit "original" opens as sent: unset (never chosen,
        // or set before this setting existed) and unknown values are clean.
        open_original: store.setting(OPEN_IN)?.as_deref() == Some("original"),
    })
}

#[frb(sync)]
pub fn set_appearance_settings(settings: AppearanceSettings) -> Result<(), EngineError> {
    let store = store()?;
    let theme = match settings.theme {
        ThemeChoice::Light => "light",
        ThemeChoice::Dark => "dark",
        ThemeChoice::Automatic => "automatic",
    };
    store.set_setting(THEME, theme)?;
    store.set_setting(COMPACT, if settings.compact { "true" } else { "false" })?;
    let lines = if settings.preview_lines == 1 {
        "1"
    } else {
        "2"
    };
    store.set_setting(PREVIEW_LINES, lines)?;
    store.set_setting(
        TRANSLATE_INTO,
        settings.translate_into.as_deref().unwrap_or_default(),
    )?;
    store.set_setting(LANGUAGE, settings.language.as_deref().unwrap_or_default())?;
    let open_in = if settings.open_original {
        "original"
    } else {
        "clean"
    };
    store.set_setting(OPEN_IN, open_in)?;
    Ok(())
}

/// `notices` as quiet hours leave them at `week_minute` (minutes since
/// Monday 00:00, local time): those of covered accounts lose their sound,
/// or, with "No notices", are kept for "While you were away" and left out.
/// Reminders (the Vault's and "Remind me"'s) are never held, only silent.
#[frb(sync)]
pub fn quiet_notices(
    notices: Vec<MailNotice>,
    week_minute: u16,
) -> Result<Vec<MailNotice>, EngineError> {
    let store = reader()?;
    let settings = notify::Settings::load(&store)?;
    let mut out = Vec::new();
    for mut n in notices {
        // Reminders came at their hour already: quiet hours only take
        // their sound.
        if n.reminder.is_some() || n.away.is_some() || n.no_reply.is_some() {
            n.silent = n.away.is_none() && settings.quiet_at(week_minute);
            out.push(n);
            continue;
        }
        let covered = notify::covers(&store, AccountId(n.account_id))?;
        match settings.quiet(week_minute, covered) {
            notify::Quiet::Ring => out.push(n),
            notify::Quiet::Silent => {
                n.silent = true;
                out.push(n);
            }
            notify::Quiet::Hold => notify::hold(
                &store,
                &notify::Notice {
                    account: AccountId(n.account_id),
                    mailbox: n.mailbox,
                    uid: n.uid,
                    sender: n.sender,
                    sender_email: n.sender_email,
                    subject: n.subject,
                    preview: n.preview,
                    count: n.count,
                    people: n.people,
                },
            )?,
        }
    }
    Ok(out)
}

/// Whether `week_minute` (minutes since Monday 00:00, local time) falls
/// in the quiet hours.
#[frb(sync)]
pub fn notify_quiet_at(week_minute: u16) -> Result<bool, EngineError> {
    Ok(notify::Settings::load(&*reader()?)?.quiet_at(week_minute))
}

/// The local week minute now, for [`quiet_notices`].
#[frb(sync)]
pub fn week_minute_now(utc_offset_minutes: i32) -> u16 {
    notify::week_minute_at(now_secs(), utc_offset_minutes)
}

/// Whether quiet hours cover an account; one switched off rings as usual.
#[frb(sync)]
pub fn notify_covers(account_id: i64) -> Result<bool, EngineError> {
    Ok(notify::covers(&*reader()?, AccountId(account_id))?)
}

#[frb(sync)]
pub fn set_notify_covers(account_id: i64, covered: bool) -> Result<(), EngineError> {
    Ok(notify::set_covers(
        &*store()?,
        AccountId(account_id),
        covered,
    )?)
}

/// What was stopped in the messages first read in the last `days` days.
#[derive(Debug, Clone, Copy)]
pub struct PrivacyStats {
    /// Every tracker, pixels included.
    pub trackers: u32,
    pub pixels: u32,
    pub links_cleaned: u32,
    pub suspicious_links: u32,
}

pub fn privacy_stats(days: u32) -> Result<PrivacyStats, EngineError> {
    let t = store()?.privacy_totals(now_secs() - i64::from(days) * 86_400)?;
    Ok(PrivacyStats {
        trackers: t.trackers,
        pixels: t.pixels,
        links_cleaned: t.links,
        suspicious_links: t.suspicious,
    })
}

#[derive(Debug, Clone)]
pub struct TrustedSenderInfo {
    pub email: String,
    /// The name in their latest message; may be empty.
    pub name: String,
    /// When they were trusted, in seconds since the epoch.
    pub since: i64,
}

pub(crate) fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// The message as blocks the app draws. Downloads it the first time.
/// `utc_offset_minutes` is where you are, to read days like "Friday".
pub async fn message_readable(
    account_id: i64,
    mailbox: String,
    uid: u32,
    utc_offset_minutes: i32,
) -> Result<ReadableMessage, EngineError> {
    let id = AccountId(account_id);
    let body = full_body(id, mailbox.clone(), uid).await?;
    let settings = privacy_settings()?;
    let mut r = reading::readable_with(
        &body.text,
        body.html.as_deref(),
        reading::Options {
            stop_pixels: settings.stop_pixels,
            clean_links: settings.clean_links,
            warn_links: settings.warn_links,
        },
    );
    let store = store()?;
    // Pictures inside the message come from its cached parts; one that
    // isn't there is left out.
    r.blocks.retain_mut(|b| {
        let Some(image) = b.image.as_mut() else {
            return true;
        };
        let Some(cid) = image.cid.take() else {
            return true;
        };
        image.data = store.inline_image(id, &mailbox, uid, &cid).ok().flatten();
        image.data.is_some()
    });
    let count = |only: Option<reading::TrackerKind>| -> u32 {
        r.trackers
            .iter()
            .filter(|t| only.is_none_or(|k| t.kind == k))
            .map(|t| t.count)
            .sum()
    };
    store.log_privacy(
        id,
        &mailbox,
        uid,
        now_secs(),
        PrivacyCounts {
            trackers: count(None),
            pixels: count(Some(reading::TrackerKind::Pixel)),
            links: r.links_cleaned,
            suspicious: r.suspicious_links,
        },
    )?;
    let message = store.message(id, &mailbox, uid)?;
    let sender = message
        .as_ref()
        .map(|m| m.from_email.clone())
        .unwrap_or_default();
    let parsed = body.calendar.as_deref().and_then(invite::parse);
    let dates = match &message {
        Some(m) => super::calendars::found_dates(
            &store,
            m,
            &r.blocks,
            parsed.as_ref().filter(|i| !i.all_day).map(|i| {
                i.start
                    + if i.floating {
                        0
                    } else {
                        i64::from(utc_offset_minutes) * 60
                    }
            }),
            utc_offset_minutes,
        )?,
        None => Vec::new(),
    };
    let invite = match parsed {
        Some(i) => Some(invite_info(&store, id, i)?),
        None => None,
    };
    Ok(ReadableMessage {
        language: piuma_core::language::of_readable(&r).map(str::to_owned),
        layout: body.html.as_deref().is_some_and(original::is_layout),
        invite,
        dates,
        trusted: !sender.is_empty() && store.is_trusted(&sender)?,
        block_images: settings.block_images,
        remote_images: r.remote_images,
        links_cleaned: r.links_cleaned,
        trackers: r
            .trackers
            .into_iter()
            .map(|t| StoppedTracker {
                kind: match t.kind {
                    reading::TrackerKind::Pixel => TrackerKind::Pixel,
                    reading::TrackerKind::Font => TrackerKind::Font,
                    reading::TrackerKind::Style => TrackerKind::Style,
                },
                host: t.host,
                count: t.count,
            })
            .collect(),
        blocks: r.blocks.into_iter().map(body_block).collect(),
        attachments: body
            .attachments
            .into_iter()
            .map(|a| AttachmentInfo {
                part_id: a.part,
                risk: file_risk(&a.name),
                name: a.name,
                mime: a.mime,
                size: a.size,
            })
            .collect(),
    })
}

/// Fetches one attachment and saves it in `folder` under a name no other
/// file there has. Returns the saved file's path.
pub async fn save_attachment(
    account_id: i64,
    mailbox: String,
    uid: u32,
    part_id: u32,
    name: String,
    folder: String,
) -> Result<String, EngineError> {
    let engine = engine()?;
    let id = AccountId(account_id);
    let account = store()?
        .account(id)?
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "unknown account"))?;
    let password = crate::login::load(id)?;
    let store = engine.store.clone();
    let data = engine
        .runtime
        .spawn(async move {
            let mut conn = Remote::open(&account, &password).await?;
            let data = conn.attachment(&store, id, &mailbox, uid, part_id).await?;
            conn.close().await;
            Ok::<_, RemoteError>(data)
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))??;
    let path = files::save_new(std::path::Path::new(&folder), &name, &data)
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?;
    Ok(path.to_string_lossy().into_owned())
}

pub(crate) fn body_block(b: reading::Block) -> BodyBlock {
    BodyBlock {
        kind: match b.kind {
            reading::BlockKind::Paragraph => BlockKind::Paragraph,
            reading::BlockKind::Heading => BlockKind::Heading,
            reading::BlockKind::ListItem => BlockKind::ListItem,
            reading::BlockKind::Image => BlockKind::Image,
            reading::BlockKind::Rule => BlockKind::Rule,
            reading::BlockKind::Code => BlockKind::Code,
        },
        level: b.level,
        quote: b.quote,
        marker: b.marker,
        rtl: b.rtl,
        spans: b
            .spans
            .into_iter()
            .map(|s| TextSpan {
                text: s.text,
                bold: s.bold,
                italic: s.italic,
                code: s.code,
                link: s.link,
                suspicious: s.suspicious,
            })
            .collect(),
        image: b.image.map(|i| BodyImage {
            url: i.url,
            data: i.data,
            alt: i.alt,
            width: i.width,
            height: i.height,
            link: i.link,
        }),
    }
}

/// A remote image, once the person allowed it.
pub async fn fetch_image(url: String) -> Result<Vec<u8>, EngineError> {
    engine()?
        .runtime
        .spawn(async move { images::fetch(&url).await })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
        .map_err(|e| EngineError::new(ErrorKind::Unreachable, e.to_string()))
}

/// Domains being looked up now, so a list of rows asks once.
static PICTURES_LOOKING: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// A few lookups at a time, so a full inbox doesn't flood the network.
static PICTURES_AT_ONCE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);

/// The picture of a company sender (`PicturesToApprove`): its brand logo,
/// or its website's icon, as a square PNG; none for people at mail
/// providers, while "Sender pictures" is off, or when there is nothing. A
/// photo in one of the person's address books comes before any of these.
///
/// A logo is only for the message [account_id], [mailbox], [uid], and only
/// when that message's own DMARC check passed (`Store::logo_allowed`):
/// never for a domain because some other message of it was verified. It
/// is looked up only when [opened] (the person is reading that message),
/// and kept per organization; a list shows it once it is kept. Icons are
/// looked up once per domain, as before, when "Website icons" is on.
pub async fn sender_picture(
    email: String,
    account_id: Option<i64>,
    mailbox: Option<String>,
    uid: Option<u32>,
    opened: bool,
) -> Result<Option<Vec<u8>>, EngineError> {
    use piuma_core::pictures::{self, Kind};
    // A photo in one of the person's address books comes first.
    {
        let store = reader()?;
        if !switch(&store, SENDER_PICTURES)? {
            return Ok(None);
        }
        if let Some(photo) = store.contact_photo(&email)? {
            return Ok(Some(photo));
        }
    }
    let Some(domain) = pictures::domain_for(&email) else {
        return Ok(None);
    };
    let fresh = |kept: &Option<(pictures::Picture, i64)>| {
        let now = now_secs();
        kept.as_ref().is_some_and(|(p, at)| {
            let keep = if p.kind == Kind::None {
                pictures::RETRY_SECS
            } else {
                pictures::KEEP_SECS
            };
            now - at < keep
        })
    };
    let logo_key = pictures::logo_key(&domain);
    let (icons, look_for_logo) = {
        let store = store()?;
        if !switch(&store, SENDER_PICTURES)? {
            return Ok(None);
        }
        let icons = switch(&store, WEBSITE_ICONS)?;
        let proven = match (account_id, mailbox.as_deref(), uid) {
            (Some(a), Some(m), Some(u)) => store.logo_allowed(AccountId(a), m, u, opened)?,
            _ => false,
        };
        let mut look_for_logo = false;
        if proven {
            let kept = store.sender_picture(&logo_key)?;
            if fresh(&kept) {
                if let Some((p, _)) = &kept {
                    if p.kind == Kind::Logo {
                        return Ok(Some(p.png.clone()));
                    }
                }
            } else if opened {
                look_for_logo = true;
            }
        }
        if !look_for_logo {
            let kept = store.sender_picture(&domain)?;
            // Only icons are kept under the domain itself.
            let shown =
                |p: &pictures::Picture| (p.kind == Kind::Icon && icons).then(|| p.png.clone());
            if fresh(&kept) || !icons {
                return Ok(kept.as_ref().and_then(|(p, _)| shown(p)));
            }
        }
        (icons, look_for_logo)
    };
    let key = if look_for_logo {
        logo_key
    } else {
        domain.clone()
    };
    {
        let mut looking = PICTURES_LOOKING.lock().unwrap_or_else(|e| e.into_inner());
        if looking.contains(&key) {
            return Ok(None);
        }
        looking.push(key.clone());
    }
    let looked = {
        let domain = domain.clone();
        engine()?
            .runtime
            .spawn(async move {
                let _turn = PICTURES_AT_ONCE.acquire().await;
                if look_for_logo {
                    pictures::look_up_logo(&domain).await
                } else {
                    pictures::look_up_icon(&domain, icons).await
                }
            })
            .await
    };
    PICTURES_LOOKING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|d| d != &key);
    let picture = looked.map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?;
    store()?.set_sender_picture(&key, &picture, now_secs())?;
    Ok(match picture.kind {
        Kind::None => None,
        _ => Some(picture.png),
    })
}

/// Always load a sender's images, or stop.
pub fn set_sender_trusted(email: String, trusted: bool) -> Result<(), EngineError> {
    Ok(store()?.set_trusted(&email, trusted, now_secs())?)
}

/// Whether a sender's new mail makes no notification.
#[frb(sync)]
pub fn sender_muted(email: String) -> Result<bool, EngineError> {
    Ok(reader()?.is_muted(&email)?)
}

/// Mute a sender's notifications, or let them come again.
pub fn set_sender_muted(email: String, muted: bool) -> Result<(), EngineError> {
    Ok(store()?.set_muted(&email, muted)?)
}

/// Whether a sender's new mail goes straight to Trash.
#[frb(sync)]
pub fn sender_blocked(email: String) -> Result<bool, EngineError> {
    Ok(reader()?.is_blocked(&email)?)
}

/// Block a sender (their new mail goes to Trash, with no notice), or
/// let their mail in again.
pub fn set_sender_blocked(email: String, blocked: bool) -> Result<(), EngineError> {
    Ok(store()?.set_blocked(&email, blocked)?)
}

pub fn trusted_senders() -> Result<Vec<TrustedSenderInfo>, EngineError> {
    Ok(store()?
        .trusted_senders()?
        .into_iter()
        .map(|t| TrustedSenderInfo {
            email: t.email,
            name: t.name,
            since: t.since,
        })
        .collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureTemplate {
    Minimal,
    Classic,
    Monogram,
    Logo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureAccent {
    Blue,
    Black,
    Terracotta,
}

/// A signature, as the Signatures screen edits it.
#[derive(Debug, Clone)]
pub struct SignatureInfo {
    /// 0 for a new one.
    pub id: i64,
    pub account_id: i64,
    pub label: String,
    pub template: SignatureTemplate,
    pub name: String,
    pub role: String,
    pub company: String,
    pub phone: String,
    pub website: String,
    pub accent: SignatureAccent,
    /// PNG or JPEG, already shrunk with `shrink_signature_logo`.
    pub logo: Option<Vec<u8>>,
    pub for_new: bool,
    pub for_replies: bool,
}

impl From<Signature> for SignatureInfo {
    fn from(s: Signature) -> Self {
        SignatureInfo {
            id: s.id,
            account_id: s.account.0,
            label: s.label,
            template: match s.template {
                Template::Minimal => SignatureTemplate::Minimal,
                Template::Classic => SignatureTemplate::Classic,
                Template::Monogram => SignatureTemplate::Monogram,
                Template::Logo => SignatureTemplate::Logo,
            },
            name: s.name,
            role: s.role,
            company: s.company,
            phone: s.phone,
            website: s.website,
            accent: match s.accent {
                Accent::Blue => SignatureAccent::Blue,
                Accent::Black => SignatureAccent::Black,
                Accent::Terracotta => SignatureAccent::Terracotta,
            },
            logo: s.logo.map(|l| l.data),
            for_new: s.for_new,
            for_replies: s.for_replies,
        }
    }
}

impl SignatureInfo {
    fn to_core(&self) -> Signature {
        Signature {
            id: self.id,
            account: AccountId(self.account_id),
            label: self.label.clone(),
            template: match self.template {
                SignatureTemplate::Minimal => Template::Minimal,
                SignatureTemplate::Classic => Template::Classic,
                SignatureTemplate::Monogram => Template::Monogram,
                SignatureTemplate::Logo => Template::Logo,
            },
            name: self.name.clone(),
            role: self.role.clone(),
            company: self.company.clone(),
            phone: self.phone.clone(),
            website: self.website.clone(),
            accent: match self.accent {
                SignatureAccent::Blue => Accent::Blue,
                SignatureAccent::Black => Accent::Black,
                SignatureAccent::Terracotta => Accent::Terracotta,
            },
            logo: self
                .logo
                .as_deref()
                .and_then(|data| signature::shrink_logo(data).ok()),
            for_new: self.for_new,
            for_replies: self.for_replies,
        }
    }
}

/// Every signature, by account, oldest first.
#[frb(sync)]
pub fn signatures() -> Result<Vec<SignatureInfo>, EngineError> {
    Ok(reader()?
        .signatures()?
        .into_iter()
        .map(Into::into)
        .collect())
}

/// Stores a signature (new when its id is 0) and returns its id.
#[frb(sync)]
pub fn save_signature(signature: SignatureInfo) -> Result<i64, EngineError> {
    Ok(store()?.save_signature(&signature.to_core())?)
}

#[frb(sync)]
pub fn delete_signature(id: i64) -> Result<(), EngineError> {
    Ok(store()?.delete_signature(id)?)
}

/// A logo picked from disk, made small enough for every email.
#[frb(sync)]
pub fn shrink_signature_logo(data: Vec<u8>) -> Result<Vec<u8>, EngineError> {
    signature::shrink_logo(&data)
        .map(|l| l.data)
        .map_err(|e| match e {
            signature::LogoError::NotAnImage => {
                EngineError::new(ErrorKind::NotAnImage, e.to_string())
            }
            signature::LogoError::TooBig => EngineError::new(ErrorKind::TooBig, e.to_string()),
        })
}

/// The lines a signature shows, name first, as the email will have them.
#[frb(sync)]
pub fn signature_lines(signature: SignatureInfo) -> Vec<String> {
    signature.to_core().lines()
}

/// The plain-text version of a signature, "-- " line included.
#[frb(sync)]
pub fn signature_text(signature: SignatureInfo) -> String {
    signature.to_core().text()
}

/// A message ready to go.
#[derive(Debug, Clone)]
pub struct OutgoingMessage {
    pub account_id: i64,
    /// One of the account's aliases to send from; None (or an address that
    /// isn't the account's) sends from the account's own.
    pub from_email: Option<String>,
    pub files: Vec<OutgoingFile>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub body: String,
    /// Message-ID being answered, for replies.
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    /// The signature to add, if any.
    pub signature_id: Option<i64>,
    /// [signature_id] was picked by hand (None: "No signature"), so a saved
    /// draft keeps it rather than going back to the account's own.
    pub signature_picked: bool,
    /// Its saved copy in Drafts, deleted once it is sent or saved again.
    pub draft: Option<MessageRef>,
    /// "Remind me if nobody replies": once sent, it comes back to the top
    /// of the inbox at this time (Unix seconds) if nobody has replied.
    pub remind_at: Option<i64>,
    /// Bold, italic and links over [body].
    pub marks: Vec<BodyMark>,
    /// Pictures inside the text, one for each U+FFFC in [body], in order.
    pub images: Vec<InlineImageData>,
    /// Goes as plain text only (`format=flowed`).
    pub plain_text: bool,
    /// Asks for a read receipt.
    pub read_receipt: bool,
    /// Marked important.
    pub high_priority: bool,
}

/// A picture inside a message being written.
#[derive(Debug, Clone)]
pub struct InlineImageData {
    pub name: String,
    pub mime: String,
    pub data: Vec<u8>,
}

fn core_images(images: Vec<InlineImageData>) -> Vec<piuma_core::compose_image::InlineImage> {
    images
        .into_iter()
        .map(|i| piuma_core::compose_image::InlineImage {
            cid: String::new(),
            name: i.name,
            mime: i.mime,
            data: i.data,
        })
        .collect()
}

fn image_data(images: Vec<piuma_core::compose_image::InlineImage>) -> Vec<InlineImageData> {
    images
        .into_iter()
        .map(|i| InlineImageData {
            name: i.name,
            mime: i.mime,
            data: i.data,
        })
        .collect()
}

/// Bold, italic or a link over the characters `start..end` of a body
/// (counted in characters, as `String.runes` counts them).
#[derive(Debug, Clone)]
pub struct BodyMark {
    pub kind: BodyMarkKind,
    pub start: u32,
    pub end: u32,
    /// A link's address; empty for the others.
    pub url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyMarkKind {
    Bold,
    Italic,
    Link,
}

fn core_marks(marks: Vec<BodyMark>) -> Vec<rich::Mark> {
    marks
        .into_iter()
        .map(|m| rich::Mark {
            kind: match m.kind {
                BodyMarkKind::Bold => rich::MarkKind::Bold,
                BodyMarkKind::Italic => rich::MarkKind::Italic,
                BodyMarkKind::Link => rich::MarkKind::Link(m.url),
            },
            start: m.start as usize,
            end: m.end as usize,
        })
        .collect()
}

fn body_marks(marks: Vec<rich::Mark>) -> Vec<BodyMark> {
    marks
        .into_iter()
        .map(|m| {
            let (kind, url) = match m.kind {
                rich::MarkKind::Bold => (BodyMarkKind::Bold, String::new()),
                rich::MarkKind::Italic => (BodyMarkKind::Italic, String::new()),
                rich::MarkKind::Link(url) => (BodyMarkKind::Link, url),
            };
            BodyMark {
                kind,
                start: m.start as u32,
                end: m.end as u32,
                url,
            }
        })
        .collect()
}

/// Where the signature picked for a saved draft is kept, on this device.
fn draft_signature_key(draft: &MessageRef) -> String {
    format!(
        "draft.signature.{}.{}.{}",
        draft.account_id, draft.mailbox, draft.uid
    )
}

#[derive(Debug, Clone)]
pub struct OutgoingFile {
    pub name: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct SentMessage {
    pub message_id: String,
    /// False when the copy is not in Sent yet (the outbox files it later).
    pub filed: bool,
    /// It waits in the outbox: the server could not be reached, or it may
    /// have gone and the person is to check.
    pub queued: bool,
}

/// Sends a message from one of the accounts and files a copy in Sent.
/// It is kept in the outbox first, so it is never lost; when the server
/// can't be reached it waits there instead.
pub async fn send_message(message: OutgoingMessage) -> Result<SentMessage, EngineError> {
    let queued = queue_message(message, None, false)?;
    let delivery = deliver_outgoing(queued.id).await?;
    match delivery.kind {
        DeliveryKind::Sent => Ok(SentMessage {
            message_id: queued.message_id,
            filed: delivery.filed,
            queued: false,
        }),
        DeliveryKind::WrongPassword => {
            Err(EngineError::new(ErrorKind::WrongPassword, delivery.detail))
        }
        DeliveryKind::Waiting | DeliveryKind::MaybeSent | DeliveryKind::Gone => Ok(SentMessage {
            message_id: queued.message_id,
            filed: false,
            queued: true,
        }),
        DeliveryKind::Refused => Err(EngineError::new(ErrorKind::Rejected, delivery.detail)),
        DeliveryKind::Insecure => Err(EngineError::new(
            ErrorKind::InsecureConnection,
            delivery.detail,
        )),
    }
}

/// Keeps a message in the outbox to send once its Undo window
/// (`undo_seconds`) has passed: from that moment it is on disk, and goes
/// even if the app closes in the window (at the next start). Returns its
/// outbox id, to take it back ([reopen_outgoing]) or to wait for it
/// ([deliver_outgoing]).
pub fn send_with_undo(message: OutgoingMessage, undo_seconds: u32) -> Result<i64, EngineError> {
    let send_at = now_secs() + i64::from(undo_seconds);
    let queued = queue_message(message, Some(send_at), true)?;
    // The app waits for it with [deliver_outgoing]; this goes too, should
    // the app not be there to (the claim keeps it from going twice).
    send_outbox_at(queued.account, send_at)?;
    Ok(queued.id)
}

/// Keeps a message to send at `send_at` (Unix seconds), from this
/// device: it waits in the outbox and goes at that time, or as soon as
/// the app runs again after it, dated when it goes. Returns its outbox id.
pub fn schedule_message(message: OutgoingMessage, send_at: i64) -> Result<i64, EngineError> {
    let queued = queue_message(message, Some(send_at), false)?;
    send_outbox_at(queued.account, send_at)?;
    Ok(queued.id)
}

/// Sends an account's outbox at `send_at`, on time while the app runs;
/// the watchers also wait for it.
pub(crate) fn send_outbox_at(id: AccountId, send_at: i64) -> Result<(), EngineError> {
    engine()?.runtime.spawn(async move {
        let wait = (send_at - now_secs()).max(0) as u64;
        tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
        if let Ok((account, password)) = signed_in(id) {
            send_outbox(account, password);
        }
    });
    Ok(())
}

/// A message just kept in the outbox.
struct Queued {
    id: i64,
    account: AccountId,
    message_id: String,
}

/// Every way of sending starts here: the message is built and written to
/// the outbox, and only then goes, from there.
fn queue_message(
    message: OutgoingMessage,
    send_at: Option<i64>,
    undo: bool,
) -> Result<Queued, EngineError> {
    let id = AccountId(message.account_id);
    let account = store()?
        .account(id)?
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "unknown account"))?;
    let saved = message.draft.clone();
    let remind_at = message.remind_at;
    let draft = core_draft(&account, message)?;
    let queued = queue_draft(id, draft, saved, send_at, undo)?;
    remind_sent(id, &queued.message_id, remind_at)?;
    Ok(queued)
}

fn queue_draft(
    account: AccountId,
    draft: Draft,
    saved: Option<MessageRef>,
    send_at: Option<i64>,
    undo: bool,
) -> Result<Queued, EngineError> {
    let ready = smtp::ready(&draft)?;
    let message_id = ready.message_id.clone();
    // The copy waiting on this device goes; the server copy is erased
    // once the message is sent.
    let saved = settle_waiting(saved)?.map(|d| (d.mailbox, d.uid));
    let out = Outgoing {
        account,
        draft,
        ready,
        saved,
        send_at,
        undo,
        redirect: false,
    };
    let id = store()?.queue_outgoing(&out, now_secs())?;
    Ok(Queued {
        id,
        account,
        message_id,
    })
}

/// Keeps the reminder picked in compose, by the Message-ID the mail goes
/// with.
fn remind_sent(account: AccountId, message_id: &str, at: Option<i64>) -> Result<(), EngineError> {
    if let Some(at) = at.filter(|_| !message_id.is_empty()) {
        store()?.set_reply_reminder(account, message_id, Some(at))?;
    }
    Ok(())
}

/// What became of a message of the outbox ([deliver_outgoing]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryKind {
    /// The server took it.
    Sent,
    /// It waits in the outbox: the server can't be reached, or deferred it.
    Waiting,
    /// It waits in the outbox: the server refused the password.
    WrongPassword,
    /// The server refused it; it stays in the outbox with the reason.
    Refused,
    /// The connection could not be made secure (a certificate that
    /// doesn't check out); it stays in the outbox with the reason.
    Insecure,
    /// The server may have taken it; it stays in the outbox, marked so.
    MaybeSent,
    /// Not in the outbox: taken back or deleted meanwhile.
    Gone,
}

#[derive(Debug, Clone)]
pub struct Delivery {
    pub kind: DeliveryKind,
    /// With [DeliveryKind::Sent]: whether its copy is in Sent already.
    pub filed: bool,
    /// The server's words, for Refused, Insecure and MaybeSent.
    pub detail: String,
}

impl Delivery {
    fn of(kind: DeliveryKind) -> Self {
        Delivery {
            kind,
            filed: false,
            detail: String::new(),
        }
    }
}

/// Outcomes of messages sent by this process, kept a moment for whoever
/// waits for them ([deliver_outgoing]) while another task sent them.
static OUTCOMES: Mutex<Vec<(i64, Delivery)>> = Mutex::new(Vec::new());
static OUTCOME_NEWS: tokio::sync::Notify = tokio::sync::Notify::const_new();

fn keep_outcome(id: i64, delivery: Delivery) {
    let mut outcomes = OUTCOMES.lock().unwrap_or_else(|e| e.into_inner());
    outcomes.retain(|(i, _)| *i != id);
    outcomes.push((id, delivery));
    let extra = outcomes.len().saturating_sub(64);
    outcomes.drain(..extra);
    drop(outcomes);
    OUTCOME_NEWS.notify_waiters();
}

fn kept_outcome(id: i64) -> Option<Delivery> {
    OUTCOMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(i, _)| *i == id)
        .map(|(_, d)| d.clone())
}

fn delivery_of(outcome: &outbox::Outcome) -> Delivery {
    match outcome {
        outbox::Outcome::Sent(s) => Delivery {
            kind: DeliveryKind::Sent,
            filed: s.filed.done(),
            detail: String::new(),
        },
        outbox::Outcome::Waiting(e) => Delivery {
            detail: e.to_string(),
            ..Delivery::of(if matches!(e, SendError::Auth) {
                DeliveryKind::WrongPassword
            } else {
                DeliveryKind::Waiting
            })
        },
        outbox::Outcome::Refused(r) => Delivery {
            detail: r.clone(),
            ..Delivery::of(DeliveryKind::Refused)
        },
        outbox::Outcome::Insecure(r) => Delivery {
            detail: r.clone(),
            ..Delivery::of(DeliveryKind::Insecure)
        },
        outbox::Outcome::Unknown(d) => Delivery {
            detail: d.clone(),
            ..Delivery::of(DeliveryKind::MaybeSent)
        },
        outbox::Outcome::Busy => Delivery::of(DeliveryKind::Waiting),
        outbox::Outcome::Gone => Delivery::of(DeliveryKind::Gone),
    }
}

/// Sends one message of the outbox once its time has come (waiting for
/// it: the end of an Undo window) and says what became of it. Taken back
/// meanwhile, it doesn't go ([DeliveryKind::Gone]). Safe beside every
/// other sender: whoever claims it first sends it, and the others learn
/// what happened.
pub async fn deliver_outgoing(id: i64) -> Result<Delivery, EngineError> {
    let engine = engine()?;
    engine
        .runtime
        .spawn(async move { deliver(id).await })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
}

async fn deliver(id: i64) -> Result<Delivery, EngineError> {
    let engine = engine()?;
    let Some(out) = store()?.outgoing(id)? else {
        return Ok(kept_outcome(id).unwrap_or_else(|| Delivery::of(DeliveryKind::Gone)));
    };
    if let Some(at) = out.send_at {
        let wait = (at - now_secs()).max(0) as u64;
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
    let (account, password) = signed_in(out.account)?;
    let shared = engine.store.clone();
    let mut courier = remote::AccountCourier::new(&account, &password);
    let outcome = outbox::send_one(&shared, id, &mut courier, outbox_sender()).await?;
    if let outbox::Outcome::Sent(sent) = &outcome {
        let delivery = delivery_of(&outcome);
        keep_outcome(id, delivery.clone());
        after_sent(account.clone(), password.clone(), vec![sent.clone()]);
        return Ok(delivery);
    }
    let busy = matches!(outcome, outbox::Outcome::Busy);
    if !busy && !matches!(outcome, outbox::Outcome::Gone) {
        // Its row changed (waiting, refused, may have gone): the list shows it.
        emit(SyncEvent::new(SyncEventKind::Synced, account.id.0));
        return Ok(delivery_of(&outcome));
    }
    // Another sender has it, or had it: wait for its word, a while.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
    loop {
        if let Some(d) = kept_outcome(id) {
            return Ok(d);
        }
        // Read first: a guard in the match's scrutinee would be held through
        // the arms, which ask for the database again.
        let state = store()?.outgoing_state(id)?;
        match state.as_deref() {
            None | Some("unfiled") => {
                // Sent by another process, or taken back.
                return Ok(Delivery::of(if busy {
                    DeliveryKind::Sent
                } else {
                    DeliveryKind::Gone
                }));
            }
            // Settled by the other sender: its words are kept in the row.
            Some("unknown") => {
                return Ok(Delivery {
                    detail: store()?.outgoing_error(id)?.unwrap_or_default(),
                    ..Delivery::of(DeliveryKind::MaybeSent)
                })
            }
            Some("refused") => {
                let detail = store()?.outgoing_error(id)?.unwrap_or_default();
                return Ok(Delivery {
                    kind: if smtp::insecure_reason(&detail) {
                        DeliveryKind::Insecure
                    } else {
                        DeliveryKind::Refused
                    },
                    filed: false,
                    detail,
                });
            }
            Some("queued") => return Ok(Delivery::of(DeliveryKind::Waiting)),
            _ => {}
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(Delivery::of(DeliveryKind::Waiting));
        }
        let _ = tokio::time::timeout(Duration::from_millis(500), OUTCOME_NEWS.notified()).await;
    }
}

/// This process's name as a sender of the outbox: rows it claims carry
/// it, so another process (or this one after a crash) tells its claims
/// from others'.
pub(crate) fn outbox_sender() -> &'static str {
    static ME: OnceLock<String> = OnceLock::new();
    ME.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        format!("{}-{nanos:x}", std::process::id())
    })
}

/// A message waiting in the outbox.
#[derive(Debug, Clone)]
pub struct OutboxItem {
    pub id: i64,
    pub account_id: i64,
    pub to: Vec<String>,
    pub subject: String,
    pub body: String,
    pub queued_at: i64,
    /// Why the server refused it, or why it may have gone; None while it
    /// only waits.
    pub error: Option<String>,
    /// When it goes, in Unix seconds, for mail sent later.
    pub send_at: Option<i64>,
    pub state: OutboxState,
    /// Sent with Undo: [send_at] ends the Undo window.
    pub undo: bool,
    /// A Redirect: the message as it came, with nothing of its own to
    /// edit. It is never reopened ([reopen_outgoing] refuses it), only
    /// deleted ([delete_outgoing]) or tried again ([retry_outgoing]).
    pub redirect: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboxState {
    /// Waits for its time or for the server.
    Waiting,
    /// On its way now.
    Sending,
    /// The server refused it; [OutboxItem::error] says why.
    Refused,
    /// The server may have taken it: the person checks Sent.
    MaybeSent,
}

/// The outbox, oldest first: one account's, or every account's.
pub fn outbox(account_id: Option<i64>) -> Result<Vec<OutboxItem>, EngineError> {
    Ok(store()?
        .outbox(account_id.map(AccountId))?
        .into_iter()
        .map(|w| OutboxItem {
            id: w.id,
            account_id: w.account.0,
            to: w.to,
            subject: w.subject,
            body: w.body,
            queued_at: w.queued_at,
            error: w.error,
            send_at: w.send_at,
            state: match w.state {
                outbox::State::Waiting => OutboxState::Waiting,
                outbox::State::Sending => OutboxState::Sending,
                outbox::State::Refused => OutboxState::Refused,
                outbox::State::Unknown => OutboxState::MaybeSent,
            },
            undo: w.undo,
            redirect: w.redirect,
        })
        .collect())
}

/// Takes a message out of the outbox, if nobody is sending it: an error
/// says "being sent" or "already sent".
fn take_outgoing(id: i64) -> Result<Outgoing, EngineError> {
    let store = store()?;
    if let Some(out) = store.take_outgoing(id)? {
        return Ok(out);
    }
    Err(EngineError::new(
        ErrorKind::Other,
        match store.outgoing_state(id)?.as_deref() {
            Some("sending") => "being sent",
            _ => "already sent",
        },
    ))
}

/// Takes a message back out of the outbox to edit it: it no longer goes
/// on its own. Not while it is being sent, and never a Redirect, which has
/// no body or files of its own to edit: it stays where it is.
pub fn reopen_outgoing(id: i64) -> Result<OutgoingMessage, EngineError> {
    if store()?.outgoing(id)?.is_some_and(|o| o.redirect) {
        return Err(EngineError::new(ErrorKind::Other, "a redirect"));
    }
    let out = take_outgoing(id)?;
    let d = out.draft;
    Ok(OutgoingMessage {
        account_id: out.account.0,
        from_email: Some(d.from_email.clone()),
        files: d
            .files
            .into_iter()
            .map(|f| OutgoingFile {
                name: f.name,
                data: f.data,
            })
            .collect(),
        to: d.to,
        cc: d.cc,
        bcc: d.bcc,
        subject: d.subject,
        body: d.body,
        in_reply_to: d.in_reply_to,
        references: d.references,
        signature_id: d.signature.map(|s| s.id),
        signature_picked: false,
        remind_at: None,
        marks: body_marks(d.marks),
        images: image_data(d.images),
        plain_text: d.plain_text,
        read_receipt: d.read_receipt,
        high_priority: d.high_priority,
        draft: out.saved.map(|(mailbox, uid)| MessageRef {
            account_id: out.account.0,
            mailbox,
            uid,
        }),
    })
}

/// Tries the outbox of every account now, e.g. a while after a message
/// was queued, when no new mail woke the watchers.
pub fn send_outbox_now() -> Result<(), EngineError> {
    // The accounts first: reading a login looks at the store again.
    let accounts = store()?.accounts()?;
    for account in accounts {
        if let Ok(password) = crate::login::load(account.id) {
            save_waiting_drafts(account.clone(), password.clone());
            send_outbox(account, password);
        }
    }
    Ok(())
}

/// Deletes a message from the outbox without sending it. Not while it is
/// being sent.
pub fn delete_outgoing(id: i64) -> Result<(), EngineError> {
    take_outgoing(id).map(|_| ())
}

/// Sends a message of the outbox again now: one that waits (for its
/// time or the server), or that the server refused or may have taken,
/// when the person says so. Then [deliver_outgoing] says what became of
/// it. Not while it is being sent.
pub fn retry_outgoing(id: i64) -> Result<(), EngineError> {
    let store = store()?;
    let Some(out) = store.outgoing(id)? else {
        return Err(EngineError::new(ErrorKind::Other, "already sent"));
    };
    if !store.retry_outgoing(id)? {
        return Err(EngineError::new(ErrorKind::Other, "being sent"));
    }
    drop(store);
    send_outbox_at(out.account, now_secs())
}

/// Accounts whose outbox is being sent by this process: one batch at a
/// time each. Claims in the database keep every message from going twice,
/// across tasks and processes; this only spares a second connection.
static SENDING: Mutex<Vec<i64>> = Mutex::new(Vec::new());

/// Sends an account's outbox, if it has anything to do, in the
/// background (see [deliver_outbox]).
fn send_outbox(account: Account, password: Login) {
    let Ok(engine) = engine() else { return };
    engine.runtime.spawn(async move {
        deliver_outbox(&account, &password).await;
    });
}

/// Sends an account's outbox, and says so with
/// [SyncEventKind::OutboxSent] when something went. The one way the
/// outbox is sent, from the app and from the background service.
pub(crate) async fn deliver_outbox(account: &Account, password: &Login) {
    let Ok(engine) = engine() else { return };
    let id = account.id;
    {
        let mut sending = SENDING.lock().unwrap_or_else(|e| e.into_inner());
        if sending.contains(&id.0) {
            return;
        }
        sending.push(id.0);
    }
    let shared = engine.store.clone();
    let mut courier = remote::AccountCourier::new(account, password);
    let sent = outbox::send(&shared, account, &mut courier, outbox_sender()).await;
    SENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|a| *a != id.0);
    let sent = sent.unwrap_or_default();
    for s in &sent {
        keep_outcome(
            s.id,
            Delivery {
                kind: DeliveryKind::Sent,
                filed: s.filed.done(),
                detail: String::new(),
            },
        );
    }
    if !sent.is_empty() {
        after_sent(account.clone(), password.clone(), sent);
    }
}

/// After the server took messages: their copies in Drafts go, Sent is
/// looked at again, and the app hears of it. In the background; a failure
/// changes nothing about the send (left behind, a draft is only an extra
/// draft, and the next look at Sent picks the copy up).
fn after_sent(account: Account, password: Login, sent: Vec<outbox::Sent>) {
    let Ok(engine) = engine() else { return };
    let shared = engine.store.clone();
    let id = account.id;
    engine.runtime.spawn(async move {
        if let Ok(mut conn) = Remote::open(&account, &password).await {
            for s in &sent {
                if let Some((mailbox, uid)) = &s.saved {
                    conn.erase(&shared, id, mailbox, &[*uid]).await.ok();
                }
            }
            conn.sync_folders(&shared, id).await.ok();
            conn.close().await;
        }
        emit(SyncEvent {
            added: sent.len() as u32,
            ..SyncEvent::new(SyncEventKind::OutboxSent, id.0)
        });
    });
}

/// The engine's draft for a message being written from `account`.
fn core_draft(account: &Account, message: OutgoingMessage) -> Result<Draft, EngineError> {
    let from_email = match &message.from_email {
        Some(e) => store()?
            .own_addresses(account.id)?
            .into_iter()
            .find(|own| own.eq_ignore_ascii_case(e.trim()))
            .unwrap_or_else(|| account.email.clone()),
        None => account.email.clone(),
    };
    Ok(Draft {
        from_name: account.sender_name.clone(),
        from_email,
        to: message.to,
        cc: message.cc,
        bcc: message.bcc,
        subject: message.subject,
        body: message.body,
        in_reply_to: message.in_reply_to,
        references: message.references,
        signature: match message.signature_id {
            Some(sid) => store()?.signature(sid)?,
            None => None,
        },
        files: message
            .files
            .into_iter()
            .map(|f| smtp::OutgoingFile {
                mime: files::mime_for(&f.name).to_owned(),
                name: f.name,
                data: f.data,
            })
            .collect(),
        date: None,
        calendar: None,
        marks: core_marks(message.marks),
        images: core_images(message.images),
        plain_text: message.plain_text,
        read_receipt: message.read_receipt,
        high_priority: message.high_priority,
    })
}

/// An account and its password, to reach its server.
pub(crate) fn signed_in(id: AccountId) -> Result<(Account, Login), EngineError> {
    let account = store()?
        .account(id)?
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "unknown account"))?;
    let password = crate::login::load(id)?;
    Ok((account, password))
}

/// Keeps what is being written in its account's Drafts folder, in place of
/// its earlier copy (`message.draft`), even one in another account.
/// Returns where the new copy is. Offline, the draft waits on this device
/// and goes up at the next sync; the copy returned then has no mailbox.
pub async fn save_draft(message: OutgoingMessage) -> Result<MessageRef, EngineError> {
    let engine = engine()?;
    let id = AccountId(message.account_id);
    let (account, password) = signed_in(id)?;
    let waiting = message.draft.as_ref().and_then(waiting_id);
    let earlier = match waiting {
        Some(w) => store()?.waiting_draft(w)?.and_then(|d| {
            d.earlier.map(|(a, mailbox, uid)| MessageRef {
                account_id: a.0,
                mailbox,
                uid,
            })
        }),
        None => message.draft.clone(),
    };
    let picked = message.signature_picked.then(|| {
        message
            .signature_id
            .map_or_else(|| "none".to_owned(), |s| s.to_string())
    });
    let raw = smtp::build_unsent(&core_draft(&account, message)?)?;
    let message_id = raw
        .headers()
        .get_raw("Message-ID")
        .unwrap_or_default()
        .trim()
        .to_owned();
    let raw = raw.formatted();
    let shared = engine.store.clone();
    let earlier_here = earlier.as_ref().filter(|e| e.account_id == id.0).cloned();
    let (to_append, wanted) = (raw.clone(), message_id.clone());
    let saved = engine
        .runtime
        .spawn(async move {
            let mut conn = Remote::open(&account, &password).await?;
            conn.learn_roles(&shared, id)?;
            let folder = conn.append_draft(&to_append).await?;
            if let Some(e) = &earlier_here {
                conn.erase(&shared, id, &e.mailbox, &[e.uid]).await?;
            }
            hold(&shared)?.set_folder_role(id, Folder::Drafts, &folder)?;
            conn.sync_mailbox(&shared, id, &folder).await?;
            conn.close().await;
            let uid = hold(&shared)?.uid_of(id, &folder, &wanted)?;
            Ok::<_, RemoteError>((folder, uid))
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?;
    let saved = match saved {
        Err(e) if e.is_offline() => {
            let kept = store()?.keep_waiting_draft(
                &WaitingDraft {
                    id: 0,
                    account: id,
                    raw,
                    message_id,
                    earlier: earlier.map(|e| (AccountId(e.account_id), e.mailbox, e.uid)),
                    signature: picked,
                },
                waiting,
                now_secs(),
            )?;
            return Ok(MessageRef {
                account_id: id.0,
                mailbox: String::new(),
                uid: kept as u32,
            });
        }
        other => other?,
    };
    if let Some(w) = waiting {
        store()?.drop_waiting_draft(w)?;
    }
    if let Some(e) = &earlier {
        store()?.remove_setting(&draft_signature_key(e))?;
    }
    if let Some(e) = earlier.filter(|e| e.account_id != id.0) {
        erase_draft(e).await.ok();
    }
    match saved {
        (mailbox, Some(uid)) => {
            let copy = MessageRef {
                account_id: id.0,
                mailbox,
                uid,
            };
            if let Some(picked) = picked {
                store()?.set_setting(&draft_signature_key(&copy), &picked)?;
            }
            Ok(copy)
        }
        _ => Err(EngineError::new(
            ErrorKind::Other,
            "the saved draft is not on the server",
        )),
    }
}

/// The waiting draft a copy names: it has no mailbox, and its uid is the
/// waiting row.
fn waiting_id(draft: &MessageRef) -> Option<i64> {
    draft.mailbox.is_empty().then_some(draft.uid as i64)
}

/// Forgets a draft waiting on this device, when the copy names one, and
/// gives the server copy it was to replace. Other copies come back as they are.
fn settle_waiting(draft: Option<MessageRef>) -> Result<Option<MessageRef>, EngineError> {
    let Some(draft) = draft else { return Ok(None) };
    let Some(w) = waiting_id(&draft) else {
        return Ok(Some(draft));
    };
    let store = store()?;
    let earlier = store.waiting_draft(w)?.and_then(|d| d.earlier);
    store.drop_waiting_draft(w)?;
    Ok(earlier.map(|(a, mailbox, uid)| MessageRef {
        account_id: a.0,
        mailbox,
        uid,
    }))
}

/// Accounts whose waiting drafts are going up, so nothing goes twice.
static SAVING: Mutex<Vec<i64>> = Mutex::new(Vec::new());

/// Puts the drafts that waited on this device in the account's Drafts
/// folder, each in place of its earlier copy, and says so with
/// [SyncEventKind::Synced].
pub(crate) fn save_waiting_drafts(account: Account, password: Login) {
    let Ok(engine) = engine() else { return };
    let id = account.id;
    let waiting = hold(&engine.store)
        .and_then(|s| s.waiting_drafts(id))
        .unwrap_or_default();
    {
        let mut saving = SAVING.lock().unwrap_or_else(|e| e.into_inner());
        if waiting.is_empty() || saving.contains(&id.0) {
            return;
        }
        saving.push(id.0);
    }
    let shared = engine.store.clone();
    engine.runtime.spawn(async move {
        let mut elsewhere = Vec::new();
        let saved = async {
            let mut conn = Remote::open(&account, &password).await?;
            conn.learn_roles(&shared, id)?;
            let mut folder = None;
            for d in &waiting {
                let into = conn.append_draft(&d.raw).await?;
                match &d.earlier {
                    Some((a, mailbox, uid)) if *a == id => {
                        conn.erase(&shared, id, mailbox, &[*uid]).await.ok();
                    }
                    Some((a, mailbox, uid)) => elsewhere.push(MessageRef {
                        account_id: a.0,
                        mailbox: mailbox.clone(),
                        uid: *uid,
                    }),
                    None => {}
                }
                hold(&shared)?.drop_waiting_draft(d.id)?;
                folder = Some(into);
            }
            if let Some(folder) = &folder {
                hold(&shared)?.set_folder_role(id, Folder::Drafts, folder)?;
                conn.sync_mailbox(&shared, id, folder).await?;
                let store = hold(&shared)?;
                for d in &waiting {
                    let (Some(picked), Ok(Some(uid))) =
                        (&d.signature, store.uid_of(id, folder, &d.message_id))
                    else {
                        continue;
                    };
                    let copy = MessageRef {
                        account_id: id.0,
                        mailbox: folder.clone(),
                        uid,
                    };
                    store.set_setting(&draft_signature_key(&copy), picked).ok();
                }
            }
            conn.close().await;
            Ok::<_, RemoteError>(())
        }
        .await;
        SAVING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|a| *a != id.0);
        for e in elsewhere {
            erase_draft(e).await.ok();
        }
        if saved.is_ok() {
            emit(SyncEvent::new(SyncEventKind::Synced, id.0));
        }
    });
}

/// Deletes a saved copy of a draft for good, without Trash.
/// Throws a draft away for good, as "Discard" says, rather than to Trash:
/// an autosaved copy nobody finished is no mail to keep.
pub async fn discard_draft(draft: MessageRef) -> Result<(), EngineError> {
    erase_draft(draft).await
}

async fn erase_draft(draft: MessageRef) -> Result<(), EngineError> {
    let Some(draft) = settle_waiting(Some(draft))? else {
        return Ok(());
    };
    let engine = engine()?;
    store()?.remove_setting(&draft_signature_key(&draft))?;
    let id = AccountId(draft.account_id);
    let (account, password) = signed_in(id)?;
    let shared = engine.store.clone();
    engine
        .runtime
        .spawn(async move {
            let mut conn = Remote::open(&account, &password).await?;
            conn.erase(&shared, id, &draft.mailbox, &[draft.uid])
                .await?;
            conn.close().await;
            Ok::<_, RemoteError>(())
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
        .map_err(EngineError::from)
}

/// A saved draft, to go on writing it.
pub async fn open_draft(draft: MessageRef) -> Result<OutgoingMessage, EngineError> {
    let engine = engine()?;
    let id = AccountId(draft.account_id);
    let (account, password) = signed_in(id)?;
    let (mailbox, uid) = (draft.mailbox.clone(), draft.uid);
    let shared = engine.store.clone();
    let here = match waiting_id(&draft) {
        Some(w) => store()?.waiting_draft(w)?,
        None => None,
    };
    let (raw, picked) = match here {
        Some(d) => (d.raw, d.signature),
        None => {
            let raw = engine
                .runtime
                .spawn(async move {
                    let mut conn = Remote::open(&account, &password).await?;
                    let raw = conn.raw(&shared, id, &mailbox, uid).await?;
                    conn.close().await;
                    Ok::<_, RemoteError>(raw)
                })
                .await
                .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))??;
            (raw, store()?.setting(&draft_signature_key(&draft))?)
        }
    };
    let d = imap::parse_draft(&raw);
    Ok(OutgoingMessage {
        account_id: draft.account_id,
        from_email: Some(d.from_email.clone()).filter(|e| !e.is_empty()),
        files: d
            .files
            .into_iter()
            .map(|f| OutgoingFile {
                name: f.name,
                data: f.data,
            })
            .collect(),
        to: d.to,
        cc: d.cc,
        bcc: d.bcc,
        subject: d.subject,
        body: d.body,
        in_reply_to: d.in_reply_to,
        references: d.references,
        signature_id: picked.as_deref().and_then(|v| v.parse().ok()),
        signature_picked: picked.is_some(),
        remind_at: None,
        marks: body_marks(d.marks),
        images: image_data(d.images),
        plain_text: d.plain_text,
        read_receipt: d.read_receipt,
        high_priority: d.high_priority,
        draft: Some(draft),
    })
}

/// Hides a message from the lists while its action can be undone, or
/// shows it again after Undo. Not on the thread that draws: a sync writing
/// a batch holds the database for a moment.
pub fn set_message_hidden(
    account_id: i64,
    mailbox: String,
    uid: u32,
    hidden: bool,
) -> Result<(), EngineError> {
    Ok(store()?.set_hidden(AccountId(account_id), &mailbox, uid, hidden)?)
}

/// One message, as the store names it.
#[derive(Debug, Clone)]
pub struct MessageRef {
    pub account_id: i64,
    pub mailbox: String,
    pub uid: u32,
}

/// Marks messages read or unread on this device. Call
/// [`push_messages_seen`] next to tell their servers. Off the app's
/// thread: opening an email never waits for a sync writing.
pub fn set_messages_seen(messages: Vec<MessageRef>, seen: bool) -> Result<(), EngineError> {
    let store = store()?;
    store.set_copies_seen(
        &messages
            .iter()
            .map(|m| (AccountId(m.account_id), m.mailbox.clone(), m.uid))
            .collect::<Vec<_>>(),
        seen,
    )?;
    Ok(())
}

/// Tells the servers which messages were marked read or unread. The
/// change is queued first, so a sync whose flags were read before it
/// reached the server doesn't put the old state back meanwhile; it leaves
/// the queue once the server has it. When a server can't be reached the
/// change waits and goes out once it can; on any other failure they go
/// back to how they were here, and this fails.
pub async fn push_messages_seen(messages: Vec<MessageRef>, seen: bool) -> Result<(), EngineError> {
    let engine = engine()?;
    {
        let store = store()?;
        for m in &messages {
            store.queue_change(
                AccountId(m.account_id),
                &m.mailbox,
                m.uid,
                Change::Seen(seen),
            )?;
        }
    }
    let mut by_account: std::collections::BTreeMap<i64, Vec<(String, u32)>> = Default::default();
    for m in &messages {
        by_account
            .entry(m.account_id)
            .or_default()
            .push((m.mailbox.clone(), m.uid));
    }
    let mut result = Ok(());
    for (account_id, list) in by_account {
        let id = AccountId(account_id);
        // Folders whose server took the change, in case a later one fails.
        let mut delivered: Vec<String> = Vec::new();
        let pushed = async {
            let (account, password) = signed_in(id)?;
            let shared = engine.store.clone();
            let list = list.clone();
            let (done, sent) = engine
                .runtime
                .spawn(async move {
                    let mut by_folder: std::collections::BTreeMap<String, Vec<u32>> =
                        Default::default();
                    for (mailbox, uid) in list {
                        by_folder.entry(mailbox).or_default().push(uid);
                    }
                    let mut done = Vec::new();
                    let pushed = async {
                        let mut conn = Remote::open(&account, &password).await?;
                        for (mailbox, uids) in &by_folder {
                            conn.set_seen(&shared, id, mailbox, uids, seen).await?;
                            let store = hold(&shared)?;
                            store.settle_seen(id, mailbox, uids, seen)?;
                            done.push(mailbox.clone());
                        }
                        conn.close().await;
                        Ok::<_, RemoteError>(())
                    }
                    .await;
                    let pushed = match pushed {
                        // Queued already: it goes out once the server can
                        // be reached.
                        Err(e) if e.is_offline() => Ok(()),
                        other => other,
                    };
                    (done, pushed)
                })
                .await
                .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?;
            delivered = done;
            sent.map_err(EngineError::from)
        }
        .await;
        if let Err(e) = pushed {
            let store = store()?;
            undo_seen(&store, id, &list, &delivered, seen)?;
            result = Err(e);
        }
    }
    result
}

/// A read or unread change that didn't reach the server: out of the queue,
/// and back as it was here, for every message but those in `delivered`,
/// folders whose server already took it.
fn undo_seen(
    store: &Store,
    id: AccountId,
    list: &[(String, u32)],
    delivered: &[String],
    seen: bool,
) -> Result<(), piuma_core::StoreError> {
    for (mailbox, uid) in list.iter().filter(|(m, _)| !delivered.contains(m)) {
        store.settle_seen(id, mailbox, &[*uid], seen)?;
        store.set_seen(id, mailbox, *uid, !seen)?;
    }
    Ok(())
}

/// Where a message goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageAction {
    Archive,
    Delete,
    /// Report spam: to the account's spam folder, which is never made.
    Junk,
    /// Not spam: from the spam folder back to the inbox.
    NotJunk,
}

/// Moves messages to Archive, Trash or spam on their servers, one command per
/// folder. When a server can't be reached the move waits, the messages
/// stay hidden, and it goes out once it can; on any other failure the
/// messages of that account are shown again.
pub async fn apply_message_action(
    messages: Vec<MessageRef>,
    action: MessageAction,
) -> Result<(), EngineError> {
    let engine = engine()?;
    // Not spam goes to the inbox by name; the rest to a folder by role.
    let role = match action {
        MessageAction::Archive => Some(FolderRole::Archive),
        MessageAction::Delete => Some(FolderRole::Trash),
        MessageAction::Junk => Some(FolderRole::Junk),
        MessageAction::NotJunk => None,
    };
    let junk = match action {
        MessageAction::Junk => Some(true),
        MessageAction::NotJunk => Some(false),
        _ => None,
    };
    // A draft still waiting on this device is simply forgotten; the
    // server copy it was to replace goes in its place.
    let mut on_server = Vec::new();
    for m in messages {
        if waiting_id(&m).is_some() {
            on_server.extend(settle_waiting(Some(m))?);
        } else {
            on_server.push(m);
        }
    }
    // Delete in Trash or spam is for good, and only ever after the person
    // confirmed it, through `delete_forever`: here such messages are left
    // where they are and shown again, never deleted silently.
    if action == MessageAction::Delete {
        let kept;
        (kept, on_server) = crate::api::mailbox::split_for_good(on_server)?;
        let store = store()?;
        for m in &kept {
            store.set_hidden(AccountId(m.account_id), &m.mailbox, m.uid, false)?;
        }
    }
    let mut by_account: std::collections::BTreeMap<i64, Vec<(String, u32)>> = Default::default();
    for m in on_server {
        by_account
            .entry(m.account_id)
            .or_default()
            .push((m.mailbox, m.uid));
    }
    let mut result = Ok(());
    for (account_id, list) in by_account {
        let id = AccountId(account_id);
        let moved = async {
            let (account, password) = signed_in(id)?;
            let shared = engine.store.clone();
            let list = list.clone();
            engine
                .runtime
                .spawn(async move {
                    let mut by_folder: std::collections::BTreeMap<String, Vec<u32>> =
                        Default::default();
                    for (mailbox, uid) in list {
                        by_folder.entry(mailbox).or_default().push(uid);
                    }
                    let moved = async {
                        let mut conn = Remote::open(&account, &password).await?;
                        let mut target = None;
                        for (mailbox, uids) in &by_folder {
                            if let Some(junk) = junk {
                                // Teaching the filter is a bonus: a server
                                // that refuses it still gets the move.
                                let _ = conn.mark_junk(&shared, id, mailbox, uids, junk).await;
                            }
                            target = Some(match role {
                                Some(role) => {
                                    conn.move_messages(&shared, id, mailbox, uids, role).await?
                                }
                                None => {
                                    conn.move_to(&shared, id, mailbox, uids, "INBOX").await?;
                                    "INBOX".to_owned()
                                }
                            });
                        }
                        if let (Some(FolderRole::Archive), Some(target)) = (role, target) {
                            // Show them in Archive right away, not at the next look.
                            hold(&shared)?.set_folder_role(id, Folder::Archive, &target)?;
                            conn.sync_mailbox(&shared, id, &target).await?;
                        }
                        conn.close().await;
                        Ok::<_, RemoteError>(())
                    }
                    .await;
                    match moved {
                        // Messages already moved are gone from the store,
                        // so only the rest wait.
                        Err(e) if e.is_offline() => {
                            let store = hold(&shared)?;
                            for (mailbox, uids) in &by_folder {
                                for uid in uids {
                                    if store.message(id, mailbox, *uid)?.is_some() {
                                        let change = match role {
                                            Some(role) => Change::Move(role),
                                            None => Change::MoveTo("INBOX".to_owned()),
                                        };
                                        store.queue_change(id, mailbox, *uid, change)?;
                                    }
                                }
                            }
                            Ok(())
                        }
                        other => other,
                    }
                })
                .await
                .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
                .map_err(EngineError::from)
        }
        .await;
        if let Err(e) = moved {
            let store = store()?;
            for (mailbox, uid) in &list {
                store.set_hidden(id, mailbox, *uid, false)?;
            }
            result = Err(e);
        }
    }
    result
}

/// The account's spam folder, by its server name, once a sync found one:
/// Report spam is offered only then.
#[frb(sync)]
pub fn junk_mailbox(account_id: i64) -> Result<Option<String>, EngineError> {
    Ok(reader()?.junk_mailbox(AccountId(account_id))?)
}

/// One of an account's own folders, in tree order.
#[derive(Debug, Clone)]
pub struct AccountFolderInfo {
    /// What the server calls it: pass it back to open or move to it.
    pub mailbox: String,
    pub name: String,
    pub depth: u32,
    /// False for a folder that only holds other folders.
    pub selectable: bool,
    pub unread: u32,
    /// How many emails it holds on the server.
    pub total: u32,
    /// Subscribed: shown in the lists; the others show on demand.
    pub subscribed: bool,
}

/// An account's own folders (not Inbox, Sent, Archive, Drafts, Trash or
/// spam), as last seen on its server.
pub fn account_folders(account_id: i64) -> Result<Vec<AccountFolderInfo>, EngineError> {
    Ok(store()?
        .account_folders(AccountId(account_id))?
        .into_iter()
        .map(|f| AccountFolderInfo {
            mailbox: f.mailbox,
            name: f.name,
            depth: f.depth,
            selectable: f.selectable,
            unread: f.unread,
            total: f.total,
            subscribed: f.subscribed,
        })
        .collect())
}

/// Keeps the order the person dragged some sibling folders into, first
/// to last; every list of the account's folders follows it.
pub fn set_folder_order(account_id: i64, mailboxes: Vec<String>) -> Result<(), EngineError> {
    store()?.set_folder_order(AccountId(account_id), &mailboxes)?;
    Ok(())
}

/// Makes a folder of the account's own, at the top of its list, on the
/// server. Returns its server name.
pub async fn create_folder(account_id: i64, name: String) -> Result<String, EngineError> {
    let engine = engine()?;
    let id = AccountId(account_id);
    if name.trim().is_empty() {
        return Err(EngineError::new(ErrorKind::Other, "empty folder name"));
    }
    let account = store()?
        .account(id)?
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "unknown account"))?;
    let password = crate::login::load(id)?;
    let store = engine.store.clone();
    engine
        .runtime
        .spawn(async move {
            let mut conn = Remote::open(&account, &password).await?;
            let made = conn.create_folder(&store, id, &name).await;
            conn.close().await;
            made
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
        .map_err(EngineError::from)
}

/// Asks the server for the account's folders now, without downloading
/// messages, and keeps them for [`account_folders`]: "Move to…" calls it
/// when it opens, so a folder made elsewhere a moment ago is there
/// without waiting for the next look (every few minutes).
pub async fn refresh_account_folders(account_id: i64) -> Result<(), EngineError> {
    let engine = engine()?;
    let id = AccountId(account_id);
    let account = store()?
        .account(id)?
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "unknown account"))?;
    let password = crate::login::load(id)?;
    let store = engine.store.clone();
    engine
        .runtime
        .spawn(async move {
            let mut conn = Remote::open(&account, &password).await?;
            let listed = conn.refresh_folder_list(&store, id).await;
            conn.close().await;
            listed
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
        .map_err(EngineError::from)
}

/// How many conversations one of an account's folders lists here.
pub fn mailbox_count(account_id: i64, mailbox: String) -> Result<u32, EngineError> {
    let store = store()?;
    let view = filter(&store, None, false);
    Ok(store.mailbox_count(AccountId(account_id), &mailbox, view)?)
}

/// Rows `offset..offset+limit` of one of an account's folders, newest
/// first, one per conversation.
pub fn mailbox_page(
    account_id: i64,
    mailbox: String,
    offset: u32,
    limit: u32,
) -> Result<Vec<InboxRow>, EngineError> {
    let store = store()?;
    Ok(store
        .mailbox_page(
            AccountId(account_id),
            &mailbox,
            filter(&store, None, false),
            offset,
            limit,
        )?
        .into_iter()
        .map(|c| {
            with_files(
                &store,
                InboxRow {
                    thread: c.thread,
                    messages: c.messages,
                    ..inbox_row(&store, c.latest)
                },
            )
        })
        .collect())
}

/// Conversations per period in one of an account's folders, like
/// [`folder_counts_between`].
pub fn mailbox_counts_between(
    account_id: i64,
    mailbox: String,
    edges: Vec<i64>,
) -> Result<Vec<u32>, EngineError> {
    let store = bulk_reader()?;
    let account = AccountId(account_id);
    edges
        .windows(2)
        .map(|w| {
            Ok(store.mailbox_count_between(
                account,
                &mailbox,
                filter(&store, None, false),
                w[1],
                w[0],
            )?)
        })
        .collect()
}

/// Brings one of an account's folders up to date, the newest
/// [`imap::ROUND`] messages at a time. Returns how many are left; call
/// again while it is more than 0.
pub async fn sync_mailbox_now(account_id: i64, mailbox: String) -> Result<u32, EngineError> {
    let engine = engine()?;
    let id = AccountId(account_id);
    let (account, password) = signed_in(id)?;
    let shared = engine.store.clone();
    engine
        .runtime
        .spawn(async move {
            let mut conn = Remote::open(&account, &password).await?;
            let more = conn.sync_round(&shared, id, &mailbox, imap::ROUND).await?;
            conn.close().await;
            Ok::<_, RemoteError>(more as u32)
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
        .map_err(EngineError::from)
}

/// Moves messages of one account to one of its own folders. When the
/// server can't be reached the move waits, the messages stay hidden, and
/// it goes out once it can; on any other failure they are shown again.
pub async fn move_messages_to(
    messages: Vec<MessageRef>,
    target: String,
) -> Result<(), EngineError> {
    let engine = engine()?;
    // A draft still waiting on this device is simply forgotten; the
    // server copy it was to replace goes in its place.
    let mut on_server = Vec::new();
    for m in messages {
        if waiting_id(&m).is_some() {
            on_server.extend(settle_waiting(Some(m))?);
        } else {
            on_server.push(m);
        }
    }
    log_moves(&on_server, &target)?;
    let mut by_account: std::collections::BTreeMap<i64, Vec<(String, u32)>> = Default::default();
    for m in on_server {
        by_account
            .entry(m.account_id)
            .or_default()
            .push((m.mailbox, m.uid));
    }
    let mut result = Ok(());
    for (account_id, list) in by_account {
        let id = AccountId(account_id);
        let moved = async {
            let (account, password) = signed_in(id)?;
            let shared = engine.store.clone();
            let (list, target) = (list.clone(), target.clone());
            engine
                .runtime
                .spawn(async move {
                    let mut by_folder: std::collections::BTreeMap<String, Vec<u32>> =
                        Default::default();
                    for (mailbox, uid) in list {
                        by_folder.entry(mailbox).or_default().push(uid);
                    }
                    let moved = async {
                        let mut conn = Remote::open(&account, &password).await?;
                        for (mailbox, uids) in &by_folder {
                            conn.move_to(&shared, id, mailbox, uids, &target).await?;
                        }
                        conn.close().await;
                        Ok::<_, RemoteError>(())
                    }
                    .await;
                    match moved {
                        Err(e) if e.is_offline() => {
                            let store = hold(&shared)?;
                            for (mailbox, uids) in &by_folder {
                                for uid in uids {
                                    if store.message(id, mailbox, *uid)?.is_some() {
                                        let change = Change::MoveTo(target.clone());
                                        store.queue_change(id, mailbox, *uid, change)?;
                                    }
                                }
                            }
                            Ok(())
                        }
                        other => other,
                    }
                })
                .await
                .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
                .map_err(EngineError::from)
        }
        .await;
        if let Err(e) = moved {
            let store = store()?;
            for (mailbox, uid) in &list {
                store.set_hidden(id, mailbox, *uid, false)?;
            }
            result = Err(e);
        }
    }
    result
}

/// A snoozed message, and when it comes back (Unix seconds; None when
/// no device of the person's knows, e.g. snoozed in another app).
pub struct SnoozedRow {
    pub row: InboxRow,
    pub until: Option<i64>,
}

/// Snoozed mail of every account (or one), the soonest back first.
pub fn snoozed(account: Option<i64>) -> Result<Vec<SnoozedRow>, EngineError> {
    let store = store()?;
    let rows = store
        .snoozed(account.map(AccountId))?
        .into_iter()
        .map(|(m, until)| SnoozedRow {
            row: InboxRow {
                folder: Some(MailFolder::Snoozed),
                ..inbox_row(&store, m)
            },
            until,
        })
        .collect();
    if account.is_none() {
        combine_rows(&store, rows)
    } else {
        Ok(rows)
    }
}

/// Sent mail nobody has answered yet, and who it waits on.
pub struct WaitingRow {
    pub row: InboxRow,
    /// The people it went to, by address (not yourself, lists or
    /// machines): who Write again goes to.
    pub to: Vec<String>,
    /// "Remind me if nobody replies": when it comes back to the top of
    /// the inbox (Unix seconds), if it still waits then.
    pub remind_at: Option<i64>,
}

fn waiting_row(store: &Store, m: MessageSummary, remind_at: Option<i64>) -> WaitingRow {
    WaitingRow {
        to: m
            .reply
            .recipients
            .split_whitespace()
            .map(String::from)
            .collect(),
        remind_at,
        row: InboxRow {
            folder: Some(MailFolder::Sent),
            ..inbox_row(store, m)
        },
    }
}

/// Waiting: mail you sent to people in the last 30 days that nobody has
/// answered yet, newest first, of every account (or one).
pub fn waiting(account: Option<i64>) -> Result<Vec<WaitingRow>, EngineError> {
    let store = store()?;
    let account = account.map(AccountId);
    let times = store.reply_reminders(account)?;
    let rows = store
        .waiting(account, now_secs())?
        .into_iter()
        .map(|m| {
            let at = times.get(&(m.account, m.reply.message_id.clone())).copied();
            waiting_row(&store, m, at)
        })
        .collect();
    if account.is_none() {
        combine_rows(&store, rows)
    } else {
        Ok(rows)
    }
}

/// Mail of Waiting whose reminder has come: back at the top of the inbox,
/// the latest back first, of every account (or one).
pub fn reminded(account: Option<i64>) -> Result<Vec<WaitingRow>, EngineError> {
    let store = store()?;
    let rows = store
        .reminded(account.map(AccountId), now_secs())?
        .into_iter()
        .map(|(m, at)| waiting_row(&store, m, Some(at)))
        .collect();
    if account.is_none() {
        combine_rows(&store, rows)
    } else {
        Ok(rows)
    }
}

/// "Remind me if nobody replies" for sent mail: back at the top of the
/// inbox at `at` (Unix seconds) if nobody has replied by then; None
/// ("Don't remind me") forgets it. Kept on this device.
pub fn remind_me(message: MessageRef, at: Option<i64>) -> Result<(), EngineError> {
    let store = store()?;
    let id = AccountId(message.account_id);
    if let Some(m) = store.message(id, &message.mailbox, message.uid)? {
        store.set_reply_reminder(id, &m.reply.message_id, at)?;
    }
    Ok(())
}

/// Leaves sent mail out of Waiting; it stays in Sent.
pub fn stop_waiting(message: MessageRef) -> Result<(), EngineError> {
    let store = store()?;
    let id = AccountId(message.account_id);
    if let Some(m) = store.message(id, &message.mailbox, message.uid)? {
        store.stop_waiting(id, &m.reply.message_id)?;
    }
    Ok(())
}

/// Snoozes messages until `until` (Unix seconds): they leave the list at
/// once, wait in the account's Snoozed folder and come back to the inbox,
/// unread, at that time. When the server can't be reached the move waits
/// and goes out once it can; on any other failure they are shown again.
/// With `unless_reply` ("If nobody replies") they also come back as soon
/// as someone else writes in their thread.
pub async fn snooze_messages(
    messages: Vec<MessageRef>,
    until: i64,
    unless_reply: bool,
) -> Result<(), EngineError> {
    {
        let store = store()?;
        let now = now_secs();
        for m in &messages {
            let id = AccountId(m.account_id);
            store.snooze(id, &m.mailbox, &[m.uid], until)?;
            if unless_reply {
                store.snooze_unless_reply(id, &m.mailbox, &[m.uid], now)?;
            }
        }
    }
    let result = put_away(messages.clone(), Change::Snooze(until)).await;
    if result.is_err() {
        let store = store()?;
        for m in &messages {
            let id = AccountId(m.account_id);
            store.forget_snoozes(id, &m.mailbox, &[m.uid])?;
            store.set_snooze_times(id, &m.mailbox, &[(m.uid, None)])?;
            store.set_hidden(id, &m.mailbox, m.uid, false)?;
        }
    }
    result
}

/// Brings snoozed messages back to the inbox now, unread.
pub async fn wake_messages(messages: Vec<MessageRef>) -> Result<(), EngineError> {
    let mut by_until: std::collections::BTreeMap<i64, Vec<MessageRef>> = Default::default();
    {
        let store = store()?;
        for m in messages {
            let id = AccountId(m.account_id);
            let until = store
                .snooze_until(id, &m.mailbox, m.uid)?
                .unwrap_or_default();
            store.set_hidden(id, &m.mailbox, m.uid, true)?;
            by_until.entry(until).or_default().push(m);
        }
    }
    let mut result = Ok(());
    for (until, list) in by_until {
        if let Err(e) = put_away(list, Change::Wake(until)).await {
            result = Err(e);
        }
    }
    result
}

/// Sends a snooze or a wake for messages already hidden here, one account
/// at a time; offline, it waits in the queue. On any other failure the
/// account's messages are shown again and this fails.
async fn put_away(messages: Vec<MessageRef>, change: Change) -> Result<(), EngineError> {
    let engine = engine()?;
    // A draft still waiting on this device is simply forgotten; the
    // server copy it was to replace goes in its place.
    let mut on_server = Vec::new();
    for m in messages {
        if waiting_id(&m).is_some() {
            on_server.extend(settle_waiting(Some(m))?);
        } else {
            on_server.push(m);
        }
    }
    let mut by_account: std::collections::BTreeMap<i64, Vec<(String, u32)>> = Default::default();
    for m in on_server {
        by_account
            .entry(m.account_id)
            .or_default()
            .push((m.mailbox, m.uid));
    }
    let mut result = Ok(());
    for (account_id, list) in by_account {
        let id = AccountId(account_id);
        let sent = async {
            let (account, password) = signed_in(id)?;
            let shared = engine.store.clone();
            let (list, change) = (list.clone(), change.clone());
            engine
                .runtime
                .spawn(async move {
                    let mut by_folder: std::collections::BTreeMap<String, Vec<u32>> =
                        Default::default();
                    for (mailbox, uid) in list {
                        by_folder.entry(mailbox).or_default().push(uid);
                    }
                    let sent = async {
                        let mut conn = Remote::open(&account, &password).await?;
                        for (mailbox, uids) in &by_folder {
                            match change {
                                Change::Snooze(until) => {
                                    conn.snooze(&shared, id, mailbox, uids, until).await?
                                }
                                Change::Wake(until) => {
                                    conn.wake(&shared, id, mailbox, uids, until).await?
                                }
                                _ => {}
                            }
                        }
                        conn.close().await;
                        Ok::<_, RemoteError>(())
                    }
                    .await;
                    match sent {
                        Err(e) if e.is_offline() => {
                            let store = hold(&shared)?;
                            for (mailbox, uids) in &by_folder {
                                for uid in uids {
                                    if store.message(id, mailbox, *uid)?.is_some() {
                                        store.queue_change(id, mailbox, *uid, change.clone())?;
                                    }
                                }
                            }
                            Ok(())
                        }
                        other => other,
                    }
                })
                .await
                .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
                .map_err(EngineError::from)
        }
        .await;
        if let Err(e) = sent {
            let store = store()?;
            for (mailbox, uid) in &list {
                store.set_hidden(id, mailbox, *uid, false)?;
            }
            result = Err(e);
        }
    }
    result
}

/// A message found by a search.
pub struct SearchHit {
    pub row: InboxRow,
    /// Where the body matched, each match between U+0002 and U+0003; empty
    /// when the body didn't match.
    pub snippet: String,
    /// Whether it came with files.
    pub files: bool,
}

/// Someone who wrote to the person.
pub struct Contact {
    pub name: String,
    pub email: String,
    /// How many of their messages are on this device.
    pub messages: u32,
}

pub struct SearchResult {
    /// How many messages match in all; `hits` holds the newest of them.
    pub total: u32,
    pub hits: Vec<SearchHit>,
    /// Senders matching the words, most frequent first.
    pub people: Vec<Contact>,
    /// The files of the newest messages found.
    pub files: Vec<AttachedFile>,
    /// How many messages the search looked through.
    pub searched: u32,
    pub millis: u32,
}

/// Files listed under Attachments in search results at most.
const SEARCH_FILES: u32 = 6;

/// Searches every message on this device. `query` is what the person
/// typed, operators included (`from:`, `account:`, `is:unread`, `after:`,
/// `before:`, `has:attachment`, `in:vault`, `in:newsletter`,
/// `from:people`).
pub fn search(query: String, limit: u32) -> Result<SearchResult, EngineError> {
    let start = std::time::Instant::now();
    let query = Query::parse(&query);
    let store = bulk_reader()?;
    let found = store.search(&query, limit)?;
    let people = store.search_people(&query, 3)?;
    let files = store.search_files(&query, SEARCH_FILES)?;
    let searched = store.indexed(&query)?;
    Ok(SearchResult {
        total: found.total,
        hits: found
            .hits
            .into_iter()
            .map(|h| {
                Ok(SearchHit {
                    row: in_conversation(&store, inbox_row(&store, h.message))?,
                    snippet: h.snippet,
                    files: h.files,
                })
            })
            .collect::<Result<_, EngineError>>()?,
        people: people
            .into_iter()
            .map(|p| Contact {
                name: p.name,
                email: p.email,
                messages: p.messages,
            })
            .collect(),
        files: files
            .into_iter()
            .map(|(m, a)| {
                Ok(AttachedFile {
                    row: in_conversation(&store, inbox_row(&store, m))?,
                    part_id: a.part,
                    risk: file_risk(&a.name),
                    name: a.name,
                    mime: a.mime,
                    size: a.size,
                })
            })
            .collect::<Result<_, EngineError>>()?,
        searched,
        millis: start.elapsed().as_millis().min(u32::MAX as u128) as u32,
    })
}

/// Someone who writes often, for "Frequent contacts".
pub struct FrequentContact {
    pub name: String,
    pub email: String,
    /// The account their newest message came to, for its dot.
    pub account_id: i64,
}

/// What an empty search shows (`SearchEmpty`).
pub struct SearchStart {
    /// The people who wrote most in the last six months.
    pub frequent: Vec<FrequentContact>,
    /// What was searched lately, newest first.
    pub recent: Vec<String>,
    /// How many messages search looks through on this device.
    pub indexed: u32,
}

/// The start of an empty search: frequent contacts, recent searches and
/// how much is indexed.
pub fn search_start() -> Result<SearchStart, EngineError> {
    const HALF_YEAR: i64 = 183 * 86_400;
    let store = store()?;
    Ok(SearchStart {
        frequent: store
            .frequent_people(now_secs() - HALF_YEAR, 8)?
            .into_iter()
            .map(|(p, account)| FrequentContact {
                name: p.name,
                email: p.email,
                account_id: account.0,
            })
            .collect(),
        recent: store.recent_searches()?,
        indexed: store.indexed(&Query::default())?,
    })
}

/// Someone suggested while an address is typed in compose.
pub struct RecipientSuggestion {
    pub name: String,
    pub email: String,
    /// Written to ("Wrote to"), or only wrote ("Wrote to you").
    pub written_to: bool,
    /// In one of the account's address books ("Contact").
    pub from_contacts: bool,
    /// The address book's label for the address ("work", "home"), or
    /// empty.
    pub label: String,
}

/// The people to suggest while an address is typed in compose: first those
/// written to, then the address books' contacts, then those who wrote.
pub fn suggest_recipients(
    typed: String,
    limit: u32,
) -> Result<Vec<RecipientSuggestion>, EngineError> {
    Ok(store()?
        .suggest_recipients(&typed, limit as usize)?
        .into_iter()
        .map(|p| RecipientSuggestion {
            name: p.name,
            email: p.email,
            written_to: p.written_to,
            from_contacts: p.from_contacts,
            label: p.label,
        })
        .collect())
}

/// Keeps a search among the recent ones, or with `forget` removes it.
pub fn note_search(query: String, forget: bool) -> Result<(), EngineError> {
    Ok(store()?.note_search(&query, forget)?)
}

/// Forgets every recent search.
pub fn clear_searches() -> Result<(), EngineError> {
    Ok(store()?.clear_searches()?)
}

/// A newsletter in the Newsletters list.
#[derive(Debug, Clone)]
pub struct NewsletterRow {
    pub row: InboxRow,
    /// Minutes to read it; 0 until its body is known.
    pub minutes: u32,
}

/// Rows `offset..offset+limit` of Newsletters, newest first. [account]
/// keeps one account's, all when None.
pub fn newsletters_page(
    account: Option<i64>,
    offset: u32,
    limit: u32,
) -> Result<Vec<NewsletterRow>, EngineError> {
    let store = store()?;
    Ok(store
        .newsletters_page(account.map(AccountId), offset, limit)?
        .into_iter()
        .map(|(m, minutes)| NewsletterRow {
            row: InboxRow {
                folder: Some(MailFolder::Newsletters),
                ..inbox_row(&store, m)
            },
            minutes,
        })
        .collect())
}

/// The address of a newsletter issue's cover: its first photo, when the
/// sender's images may load (trusted, or remote images not blocked) and
/// its body is already here. Nothing is fetched to find it.
pub async fn newsletter_cover(
    account_id: i64,
    mailbox: String,
    uid: u32,
) -> Result<Option<String>, EngineError> {
    let id = AccountId(account_id);
    let store = bulk_reader()?;
    let Some(message) = store.message(id, &mailbox, uid)? else {
        return Ok(None);
    };
    let allowed = !switch(&store, BLOCK_IMAGES)?
        || (!message.from_email.is_empty() && store.is_trusted(&message.from_email)?);
    if !allowed {
        return Ok(None);
    }
    let Some(html) = store.full_body(id, &mailbox, uid)?.and_then(|b| b.html) else {
        return Ok(None);
    };
    Ok(reading::cover(&html))
}

/// How a newsletter can be left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsubscribeKind {
    /// Its headers give no way.
    None,
    /// One request, nothing to open.
    OneClick,
    /// A message to the list's address.
    Mail,
    /// A page of the sender's, in the browser.
    Page,
}

#[derive(Debug, Clone)]
pub struct Unsubscribe {
    pub kind: UnsubscribeKind,
    /// The page, or the address the message goes to.
    pub address: String,
    /// For [UnsubscribeKind::Mail]: the subject and text of the message
    /// the list's header asks for, shown before it is sent from the
    /// person's account.
    pub subject: String,
    pub body: String,
}

/// The list info of a message, with one-click left on only where a DKIM
/// signature of the From domain covers its list headers (RFC 8058 section
/// 4; a DMARC pass alone may rest on SPF or on a signature that leaves
/// them out), as `newsletter::one_click_allowed` says.
fn checked_list(
    store: &piuma_core::store::Store,
    account: AccountId,
    mailbox: &str,
    uid: u32,
) -> Result<piuma_core::model::ListInfo, EngineError> {
    let mut list = store.list_info(account, mailbox, uid)?;
    let (_, list_signed) = store.sender_proofs(account, mailbox, uid)?;
    list.one_click = newsletter::one_click_allowed(&list, list_signed);
    Ok(list)
}

/// How the list a message came from can be left.
pub fn unsubscribe_info(
    account_id: i64,
    mailbox: String,
    uid: u32,
) -> Result<Unsubscribe, EngineError> {
    let list = checked_list(&*store()?, AccountId(account_id), &mailbox, uid)?;
    let link = list.unsubscribe;
    let plain = |kind, address| Unsubscribe {
        kind,
        address,
        subject: String::new(),
        body: String::new(),
    };
    Ok(if list.one_click {
        plain(UnsubscribeKind::OneClick, link)
    } else if let Some(mail) = newsletter::mailto(&link) {
        Unsubscribe {
            kind: UnsubscribeKind::Mail,
            address: mail.to,
            subject: mail.subject,
            body: mail.body,
        }
    } else if link.is_empty() {
        plain(UnsubscribeKind::None, link)
    } else {
        plain(UnsubscribeKind::Page, link)
    })
}

/// Leaves the list a message came from, with one request or a message
/// to its address (the one [unsubscribe_info] showed). A page to open is
/// the app's to open.
pub async fn unsubscribe(account_id: i64, mailbox: String, uid: u32) -> Result<(), EngineError> {
    let list = checked_list(&*store()?, AccountId(account_id), &mailbox, uid)?;
    if list.one_click {
        let link = list.unsubscribe.clone();
        return engine()?
            .runtime
            .spawn(async move { newsletter::one_click(&link).await })
            .await
            .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
            .map_err(|e| EngineError::new(ErrorKind::Unreachable, e.to_string()));
    }
    let Some(mail) = newsletter::mailto(&list.unsubscribe) else {
        return Err(EngineError::new(ErrorKind::Other, "no way to unsubscribe"));
    };
    send_message(OutgoingMessage {
        account_id,
        from_email: None,
        files: vec![],
        to: vec![mail.to],
        cc: vec![],
        bcc: vec![],
        subject: mail.subject,
        body: mail.body,
        in_reply_to: None,
        references: vec![],
        signature_id: None,
        signature_picked: false,
        remind_at: None,
        marks: vec![],
        images: vec![],
        plain_text: false,
        read_receipt: false,
        high_priority: false,
        draft: None,
    })
    .await?;
    Ok(())
}

/// Whether replies to an address go unread (no-reply, bounces): the
/// reader warns before a quick reply. Role addresses like `info@` don't.
#[frb(sync)]
pub fn no_reply_address(email: String) -> bool {
    piuma_core::automation::no_reply_address(&email)
}

/// Whether a message's sender counts as a person: People, not
/// Notifications.
#[frb(sync)]
pub fn message_by_person(account_id: i64, mailbox: String, uid: u32) -> Result<bool, EngineError> {
    Ok(reader()?.by_person(AccountId(account_id), &mailbox, uid)?)
}

/// Puts a sender's inbox mail in People ([people] true) or Notifications
/// from now on, what is there already included; None lets its headers
/// decide again.
pub fn set_sender_side(email: String, people: Option<bool>) -> Result<(), EngineError> {
    Ok(store()?.set_sender_side(&email, people)?)
}

/// Where a sender's inbox mail goes from now on, what is there already
/// included: [MailFolder::Inbox] or [MailFolder::Newsletters].
pub fn set_sender_zone(email: String, folder: MailFolder) -> Result<(), EngineError> {
    Ok(store()?.set_sender_zone(&email, folder.into())?)
}

/// What a Vault card is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultKind {
    Shipment,
    Bill,
    Flight,
    /// A table, a room, a ticket: a place on a day.
    Booking,
    /// Something you sold: to ship, on its way to the buyer, paid out.
    Sale,
    /// A date that costs you if missed: a renewal, an expiry, a fine.
    Deadline,
    /// A gift card or a voucher, with its code.
    Voucher,
    /// A payslip, a statement, a tax form: a file to keep.
    Document,
}

/// How far a parcel has come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParcelStage {
    Ordered,
    Shipped,
    Transit,
    Delivered,
}

/// A card in the Vault, read on the device from the email it opens.
/// Only the fields of its kind are filled in.
#[derive(Debug, Clone)]
pub struct VaultCard {
    pub row: InboxRow,
    pub kind: VaultKind,
    /// What joins the emails about one thing; what Mark as paid keeps.
    pub key: String,
    /// The item, the bill, the place.
    pub title: String,
    /// The shop, the company billing, the airline.
    pub merchant: String,
    /// The merchant's VAT number, empty when unknown.
    pub vat_number: String,
    /// The day it arrives, is due, leaves or is booked for, "YYYY-MM-DD";
    /// empty when the email doesn't say.
    pub day: String,
    /// "HH:MM" on that day, or empty.
    pub time: String,
    pub carrier: String,
    pub tracking: String,
    pub stage: ParcelStage,
    pub last_scan: String,
    /// The carrier's page for the parcel, or empty: open it only when
    /// the person asks.
    pub track_url: String,
    /// In cents.
    pub amount: Option<i64>,
    /// ISO 4217, like "EUR".
    pub currency: String,
    pub paid: bool,
    pub number: String,
    pub origin: String,
    pub origin_city: String,
    pub destination: String,
    pub destination_city: String,
    pub arrives: String,
    pub seat: String,
    /// A train's coach, "4".
    pub coach: String,
    pub code: String,
    pub party: u32,
    /// A booking's "confirmed", "pending" or "cancelled"; a bill's
    /// "failed", "refund", "in", "renews" or "ending"; a parcel's
    /// "pickup"; a document's "payslip", "statement", "tax" or "contract".
    pub status: String,
    pub address: String,
    /// "train", "ferry", "bus", "stay", "parking", "car", "event",
    /// "table", or empty.
    pub travel: String,
    /// The day something ends, "YYYY-MM-DD": a check-out, a parking's or
    /// a car's return (its time in `arrives`), a pick-up point's last day,
    /// a plan's renewal or end, a voucher's expiry. Empty when none.
    pub until: String,
    /// "week", "month" or "year" for a plan; empty otherwise.
    pub period: String,
    /// The days a shop gives to send things back, 0 when unknown.
    pub return_days: u32,
    /// The day of the first email about it, "YYYY-MM-DD".
    pub first: String,
    /// The bill's PDF or the boarding pass, to fetch with [save_attachment].
    pub file: Option<u32>,
    pub file_name: String,
}

/// The Vault's cards, newest email first. [account] keeps one account's,
/// all when None.
pub fn vault_cards(account: Option<i64>) -> Result<Vec<VaultCard>, EngineError> {
    use piuma_core::vault::{Kind, Stage};
    let since = now_secs() - piuma_core::store::VAULT_SPAN;
    let store = store()?;
    Ok(store
        .vault_cards(account.map(AccountId), since)?
        .into_iter()
        .map(|(m, folder, c)| VaultCard {
            row: InboxRow {
                folder: folder.map(Into::into),
                ..inbox_row(&store, m)
            },
            kind: match c.kind {
                Kind::Shipment => VaultKind::Shipment,
                Kind::Bill => VaultKind::Bill,
                Kind::Flight => VaultKind::Flight,
                Kind::Booking => VaultKind::Booking,
                Kind::Sale => VaultKind::Sale,
                Kind::Deadline => VaultKind::Deadline,
                Kind::Voucher => VaultKind::Voucher,
                Kind::Document => VaultKind::Document,
            },
            key: c.key,
            title: c.title,
            merchant: c.merchant,
            vat_number: c.vat_number,
            day: c.day,
            time: c.time,
            carrier: c.carrier,
            tracking: c.tracking,
            track_url: c.track_url,
            stage: match c.stage {
                Stage::Ordered => ParcelStage::Ordered,
                Stage::Shipped => ParcelStage::Shipped,
                Stage::Transit => ParcelStage::Transit,
                Stage::Delivered => ParcelStage::Delivered,
            },
            last_scan: c.last_scan,
            amount: c.amount,
            currency: c.currency,
            paid: c.paid,
            number: c.number,
            origin: c.origin,
            origin_city: c.origin_city,
            destination: c.destination,
            destination_city: c.destination_city,
            arrives: c.arrives,
            seat: c.seat,
            coach: c.coach,
            code: c.code,
            party: c.party,
            status: c.status,
            address: c.address,
            travel: c.travel,
            until: c.until,
            period: c.period,
            return_days: c.return_days,
            first: c.first,
            file: c.file,
            file_name: c.file_name,
        })
        .collect())
}

/// Marks a bill paid, or not, by its card's key.
pub fn set_vault_paid(key: String, paid: bool) -> Result<(), EngineError> {
    Ok(store()?.set_paid(&key, paid, now_secs())?)
}

/// How far a message sent from a PEC mailbox has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PecStage {
    /// Accepted by the provider, waiting for every delivery.
    Accepted,
    /// In every certified recipient's mailbox.
    Delivered,
    /// Refused, or not delivered to someone.
    Failed,
}

/// A message sent from a PEC mailbox, with what its receipts say, for the
/// Vault.
#[derive(Debug, Clone)]
pub struct PecMessage {
    /// The receipt to open: the failure, else the newest one.
    pub row: InboxRow,
    pub subject: String,
    /// The certified recipients.
    pub recipients: Vec<String>,
    pub stage: PecStage,
    /// How many recipients have it.
    pub delivered: u32,
    /// When it was accepted, delivered to all, or failed; Unix seconds.
    pub stage_at: i64,
    /// Why it failed, in the provider's words; may be empty.
    pub reason: String,
    pub failed_to: String,
    /// The receipts worth keeping as proof, to save with
    /// [save_pec_receipts].
    pub proofs: Vec<u32>,
    /// The folder the proofs are in.
    pub proof_mailbox: String,
    /// The receipts the stage rests on carry their provider's checked
    /// signature. When false the stage is only what their headers claim,
    /// and the Vault says so.
    pub verified: bool,
}

/// The messages sent from PEC mailboxes, newest receipt first. [account]
/// keeps one account's, all when None.
pub fn pec_messages(account: Option<i64>) -> Result<Vec<PecMessage>, EngineError> {
    use piuma_core::pec::Stage;
    let store = store()?;
    let mut out = Vec::new();
    for sent in store.pec_sent(account.map(AccountId))? {
        let Some((mailbox, uid)) = sent.proofs.last().cloned() else {
            continue;
        };
        let Some(m) = store.message(sent.account, &mailbox, uid)? else {
            continue;
        };
        out.push(PecMessage {
            row: inbox_row(&store, m),
            subject: sent.subject,
            recipients: sent.recipients,
            stage: match sent.stage {
                Stage::Accepted => PecStage::Accepted,
                Stage::Delivered => PecStage::Delivered,
                Stage::Failed => PecStage::Failed,
            },
            delivered: sent.delivered,
            stage_at: sent.stage_at,
            reason: sent.reason,
            failed_to: sent.failed_to,
            proofs: sent
                .proofs
                .iter()
                .filter(|(m, _)| *m == mailbox)
                .map(|(_, uid)| *uid)
                .collect(),
            proof_mailbox: mailbox,
            verified: sent.verified,
        });
    }
    Ok(out)
}

/// Saves receipts whole (the provider's signed message, as `.eml`) in
/// `folder`, each under a name no other file there has, starting from
/// `name`. Returns the saved files' paths.
pub async fn save_pec_receipts(
    account_id: i64,
    mailbox: String,
    uids: Vec<u32>,
    name: String,
    folder: String,
) -> Result<Vec<String>, EngineError> {
    let engine = engine()?;
    let id = AccountId(account_id);
    let account = store()?
        .account(id)?
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "unknown account"))?;
    let password = crate::login::load(id)?;
    let store = engine.store.clone();
    let files = engine
        .runtime
        .spawn(async move {
            let mut conn = Remote::open(&account, &password).await?;
            let mut files = Vec::new();
            for uid in uids {
                files.push(conn.raw(&store, id, &mailbox, uid).await?);
            }
            conn.close().await;
            Ok::<_, RemoteError>(files)
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))??;
    let mut paths = Vec::new();
    for data in files {
        let path = files::save_new(std::path::Path::new(&folder), &name, &data)
            .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?;
        paths.push(path.to_string_lossy().into_owned());
    }
    Ok(paths)
}

/// A file received with a message, for the Attachments board.
#[derive(Debug, Clone)]
pub struct AttachedFile {
    /// The message it came with, and the list that message is in.
    pub row: InboxRow,
    /// Where it is in the message, to fetch it with [save_attachment].
    pub part_id: u32,
    pub name: String,
    pub mime: String,
    pub size: u64,
    /// Why it deserves a word before it opens, from its name.
    pub risk: Option<FileRisk>,
}

/// Files kept on the Attachments board at most, newest first.
const BOARD_FILES: u32 = 2000;

/// The files received, newest first. [account] keeps one account's, all
/// when None.
pub fn attached_files(account: Option<i64>) -> Result<Vec<AttachedFile>, EngineError> {
    let store = store()?;
    Ok(store
        .files(account.map(AccountId), BOARD_FILES)?
        .into_iter()
        .map(|(m, folder, a)| AttachedFile {
            row: InboxRow {
                folder: folder.map(Into::into),
                ..inbox_row(&store, m)
            },
            part_id: a.part,
            risk: file_risk(&a.name),
            name: a.name,
            mime: a.mime,
            size: a.size,
        })
        .collect())
}

/// Files a sender's card lists under Attachments at most.
const SENDER_FILES: u32 = 200;

/// The files one address sent, newest first: a sender card's Attachments.
pub fn sender_files(email: String) -> Result<Vec<AttachedFile>, EngineError> {
    let query = Query::parse(&format!("from:{}", email.trim()));
    let store = store()?;
    store
        .search_files(&query, SENDER_FILES)?
        .into_iter()
        .filter(|(m, _)| m.from_email.eq_ignore_ascii_case(email.trim()))
        .map(|(m, a)| {
            Ok(AttachedFile {
                row: in_conversation(&store, inbox_row(&store, m))?,
                part_id: a.part,
                risk: file_risk(&a.name),
                name: a.name,
                mime: a.mime,
                size: a.size,
            })
        })
        .collect()
}

/// An address a sender writes from, for their card's Addresses.
pub struct SenderAddressRow {
    pub email: String,
    /// The account most of its emails arrived in.
    pub account_id: i64,
    pub emails: u32,
    /// A server vouched for it, and verified sender is on.
    pub verified: bool,
}

/// The addresses a sender writes from, most emails first.
pub fn sender_addresses(email: String) -> Result<Vec<SenderAddressRow>, EngineError> {
    let store = store()?;
    let shown = switch(&store, VERIFIED_SENDER)?;
    Ok(store
        .sender_addresses(&email)?
        .into_iter()
        .map(|a| SenderAddressRow {
            email: a.email,
            account_id: a.account.0,
            emails: a.emails,
            verified: shown && a.verified,
        })
        .collect())
}

/// Files fetched for previews at a time, so a full board doesn't open a
/// connection per card at once.
static THUMBS_AT_ONCE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

/// A small JPEG preview of an attached file for the Attachments board (a
/// picture, a PDF's first page, an office document's own preview),
/// fetched from the server the first time and kept. None for other files.
pub async fn attachment_thumb(
    account_id: i64,
    mailbox: String,
    uid: u32,
    part_id: u32,
) -> Result<Option<Vec<u8>>, EngineError> {
    use piuma_core::files::{self, ThumbKind};
    let engine = engine()?;
    let id = AccountId(account_id);
    let Some(file) = store()?.attachment(id, &mailbox, uid, part_id)? else {
        return Ok(None);
    };
    let Some(kind) = ThumbKind::of(&file.name, &file.mime) else {
        return Ok(None);
    };
    if file.size > kind.max_bytes() {
        return Ok(None);
    }
    let kept = || -> Result<_, EngineError> { Ok(store()?.thumb(id, &mailbox, uid, &file.name)?) };
    if let Some(kept) = kept()? {
        // Empty: the file was looked at and has no preview we can show.
        return Ok((!kept.is_empty()).then_some(kept));
    }
    let _turn = THUMBS_AT_ONCE
        .acquire()
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?;
    // Made while this one waited its turn.
    if let Some(kept) = kept()? {
        return Ok((!kept.is_empty()).then_some(kept));
    }
    let account = store()?
        .account(id)?
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "unknown account"))?;
    let password = crate::login::load(id)?;
    let store_ref = engine.store.clone();
    let mbox = mailbox.clone();
    let data = engine
        .runtime
        .spawn(async move {
            let mut conn = Remote::open(&account, &password).await?;
            let data = conn.attachment(&store_ref, id, &mbox, uid, part_id).await?;
            conn.close().await;
            Ok::<_, RemoteError>(data)
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))??;
    let thumb = engine
        .runtime
        .spawn_blocking(move || files::thumbnail(&data, kind))
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?;
    store()?.set_thumb(
        id,
        &mailbox,
        uid,
        &file.name,
        thumb.as_deref().unwrap_or_default(),
    )?;
    Ok(thumb)
}

/// What a rule looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleField {
    Sender,
    Subject,
    Recipient,
    Body,
}

/// How a rule compares, ignoring case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleOp {
    Contains,
    Is,
    StartsWith,
    NotContains,
}

/// What a rule does with a match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleDo {
    /// Into `target`, one of the account's own folders.
    MoveTo,
    Archive,
    MarkRead,
    /// Puts the label whose keyword is `target` on.
    Label,
    /// "Move to Vault": into Archive, with its card always in the Vault.
    Vault,
}

/// A rule, as the person wrote it: "When the sender contains @studio.it,
/// move to Worksite".
#[derive(Debug, Clone)]
pub struct RuleInfo {
    /// 0 for a new rule.
    pub id: i64,
    /// The account whose mail it sorts; None for every account.
    pub account_id: Option<i64>,
    pub field: RuleField,
    pub op: RuleOp,
    pub value: String,
    pub action: RuleDo,
    /// The folder's server name, for a move; the label's keyword, for a
    /// label; empty otherwise.
    pub target: String,
    pub enabled: bool,
    /// When it last sorted something, in Unix seconds.
    pub last_run: Option<i64>,
    /// How many emails it has sorted.
    pub matched: u32,
}

fn rule_from(r: RuleInfo) -> Result<rules::Rule, EngineError> {
    let action = match r.action {
        RuleDo::MoveTo if r.target.is_empty() => {
            return Err(EngineError::new(ErrorKind::Other, "a move needs a folder"))
        }
        RuleDo::MoveTo => rules::Action::MoveTo(r.target),
        RuleDo::Archive => rules::Action::Archive,
        RuleDo::MarkRead => rules::Action::MarkRead,
        RuleDo::Label if r.target.is_empty() => {
            return Err(EngineError::new(
                ErrorKind::Other,
                "a label rule needs a label",
            ))
        }
        RuleDo::Label => rules::Action::Label(r.target),
        RuleDo::Vault => rules::Action::Vault,
    };
    Ok(rules::Rule {
        id: r.id,
        account: r.account_id.map(AccountId),
        field: match r.field {
            RuleField::Sender => rules::Field::Sender,
            RuleField::Subject => rules::Field::Subject,
            RuleField::Recipient => rules::Field::Recipient,
            RuleField::Body => rules::Field::Body,
        },
        op: match r.op {
            RuleOp::Contains => rules::Op::Contains,
            RuleOp::Is => rules::Op::Is,
            RuleOp::StartsWith => rules::Op::StartsWith,
            RuleOp::NotContains => rules::Op::NotContains,
        },
        value: r.value,
        action,
        enabled: r.enabled,
        last_run: r.last_run,
        matched: r.matched,
    })
}

fn rule_info(r: rules::Rule) -> RuleInfo {
    RuleInfo {
        id: r.id,
        account_id: r.account.map(|a| a.0),
        field: match r.field {
            rules::Field::Sender => RuleField::Sender,
            rules::Field::Subject => RuleField::Subject,
            rules::Field::Recipient => RuleField::Recipient,
            rules::Field::Body => RuleField::Body,
        },
        op: match r.op {
            rules::Op::Contains => RuleOp::Contains,
            rules::Op::Is => RuleOp::Is,
            rules::Op::StartsWith => RuleOp::StartsWith,
            rules::Op::NotContains => RuleOp::NotContains,
        },
        value: r.value,
        target: r.action.target().to_string(),
        action: match r.action {
            rules::Action::MoveTo(_) => RuleDo::MoveTo,
            rules::Action::Archive => RuleDo::Archive,
            rules::Action::MarkRead => RuleDo::MarkRead,
            rules::Action::Label(_) => RuleDo::Label,
            rules::Action::Vault => RuleDo::Vault,
        },
        enabled: r.enabled,
        last_run: r.last_run,
        matched: r.matched,
    }
}

/// Every rule, in the order they are tried: the first that matches wins.
pub fn rules() -> Result<Vec<RuleInfo>, EngineError> {
    Ok(store()?.rules()?.into_iter().map(rule_info).collect())
}

/// Adds a rule (id 0) or changes one. It sorts new inbox mail from now
/// on; returns its id.
pub fn save_rule(rule: RuleInfo) -> Result<i64, EngineError> {
    let rule = rule_from(rule)?;
    Ok(store()?.save_rule(&rule)?)
}

pub fn delete_rule(id: i64) -> Result<(), EngineError> {
    Ok(store()?.delete_rule(id)?)
}

pub fn set_rule_enabled(id: i64, enabled: bool) -> Result<(), EngineError> {
    Ok(store()?.set_rule_enabled(id, enabled)?)
}

/// The inbox mail already here that `rule` would sort, newest first, at
/// most `limit`: for "Applies to N existing emails".
pub fn rule_preview(rule: RuleInfo, limit: u32) -> Result<Vec<InboxRow>, EngineError> {
    let rule = rule_from(rule)?;
    let store = store()?;
    Ok(rules::existing(&store, &rule, limit as usize)?
        .into_iter()
        .map(|m| inbox_row(&store, m))
        .collect())
}

/// "Move to Vault" on mail already here: each keeps a card in the Vault
/// once archived. Returns the ones that can be followed there (those
/// with a Message-ID); archive only those.
pub fn pin_to_vault(messages: Vec<MessageRef>) -> Result<Vec<MessageRef>, EngineError> {
    let store = store()?;
    let now = now_secs();
    let mut pinned = Vec::new();
    for m in messages {
        if store.pin_to_vault(AccountId(m.account_id), &m.mailbox, m.uid, now)? {
            pinned.push(m);
        }
    }
    Ok(pinned)
}

/// Notes who was moved to `target` by hand, for the rule Rules & folders
/// suggests.
fn log_moves(messages: &[MessageRef], target: &str) -> Result<(), EngineError> {
    let store = store()?;
    let mut by_account: std::collections::BTreeMap<i64, Vec<(String, String)>> = Default::default();
    for m in messages {
        if let Some(found) = store.message(AccountId(m.account_id), &m.mailbox, m.uid)? {
            by_account
                .entry(m.account_id)
                .or_default()
                .push((found.from_email, found.from_name));
        }
    }
    let now = now_secs();
    for (account, senders) in by_account {
        store.log_moves(AccountId(account), &senders, target, now)?;
    }
    Ok(())
}

/// "You often move emails from Ferrovia Rapida to Travel. Create a rule?"
#[derive(Debug, Clone)]
pub struct RuleSuggestion {
    pub account_id: i64,
    /// The sender's address, lowercase.
    pub sender: String,
    pub name: String,
    /// The folder's server name.
    pub target: String,
    /// How many times in the last month.
    pub moves: u32,
}

/// The rule worth suggesting now, if any.
pub fn rule_suggestion() -> Result<Option<RuleSuggestion>, EngineError> {
    let now = now_secs();
    Ok(rules::suggestion(&*store()?, now)?.map(|m| RuleSuggestion {
        account_id: m.account.0,
        sender: m.sender,
        name: m.name,
        target: m.target,
        moves: m.moves,
    }))
}

/// Not now: the same suggestion doesn't come back.
pub fn dismiss_rule_suggestion(suggestion: RuleSuggestion) -> Result<(), EngineError> {
    let m = piuma_core::store::FrequentMove {
        account: AccountId(suggestion.account_id),
        sender: suggestion.sender,
        name: suggestion.name,
        target: suggestion.target,
        moves: suggestion.moves,
    };
    Ok(rules::dismiss_suggestion(&*store()?, &m)?)
}

/// What an invite's calendar asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InviteMethod {
    /// An invite, or a change to one: it can be answered.
    Request,
    /// The event is off.
    Cancel,
    /// Someone answered an invite you sent.
    Reply,
    /// An event to look at, with nothing to answer.
    Publish,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InviteAnswer {
    Accepted,
    Tentative,
    Declined,
}

#[derive(Debug, Clone)]
pub struct InvitePerson {
    pub name: String,
    pub email: String,
    pub answer: Option<InviteAnswer>,
}

/// A calendar invite, as the card in the reader shows it.
#[derive(Debug, Clone)]
pub struct InviteInfo {
    pub method: InviteMethod,
    /// The event's UID, the same in your calendar once accepted.
    pub uid: String,
    pub summary: String,
    pub location: String,
    /// Unix seconds. With `floating`, the wall-clock time where the
    /// person is, written as if it were UTC.
    pub start: i64,
    pub end: i64,
    pub all_day: bool,
    pub floating: bool,
    /// It happens more than once; the card shows the first time.
    pub repeats: bool,
    pub organizer: Option<InvitePerson>,
    pub attendees: Vec<InvitePerson>,
    /// How you answered: here, or as the invite says.
    pub answer: Option<InviteAnswer>,
    /// You sent it: there is nothing to answer.
    pub yours: bool,
}

fn answer_info(a: invite::Answer) -> InviteAnswer {
    match a {
        invite::Answer::Accepted => InviteAnswer::Accepted,
        invite::Answer::Tentative => InviteAnswer::Tentative,
        invite::Answer::Declined => InviteAnswer::Declined,
    }
}

fn person_info(p: invite::Person) -> InvitePerson {
    InvitePerson {
        name: p.name,
        email: p.email,
        answer: p.answer.map(answer_info),
    }
}

fn invite_info(store: &Store, id: AccountId, i: invite::Invite) -> Result<InviteInfo, EngineError> {
    let me = store.account(id)?.map(|a| a.email).unwrap_or_default();
    let answered_here = store
        .invite_answer(id, &i.uid)?
        .and_then(|(a, _)| invite::Answer::from_partstat(&a));
    let answer = answered_here.or_else(|| i.attendee(&me).and_then(|p| p.answer));
    let yours = i
        .organizer
        .as_ref()
        .is_some_and(|o| o.email.eq_ignore_ascii_case(&me));
    Ok(InviteInfo {
        method: match i.method {
            invite::Method::Request => InviteMethod::Request,
            invite::Method::Cancel => InviteMethod::Cancel,
            invite::Method::Reply => InviteMethod::Reply,
            invite::Method::Publish => InviteMethod::Publish,
        },
        uid: i.uid,
        summary: i.summary,
        location: i.location,
        start: i.start,
        end: i.end,
        all_day: i.all_day,
        floating: i.floating,
        repeats: i.repeats,
        organizer: i.organizer.map(person_info),
        attendees: i.attendees.into_iter().map(person_info).collect(),
        answer: answer.map(answer_info),
        yours,
    })
}

/// Answers the invite a message carries: the organizer gets the reply
/// their calendar reads, with `subject` and `text` for people, and the
/// answer is kept here. Offline, it waits in the outbox.
pub async fn answer_invite(
    account_id: i64,
    mailbox: String,
    uid: u32,
    answer: InviteAnswer,
    subject: String,
    text: String,
) -> Result<InviteSent, EngineError> {
    let id = AccountId(account_id);
    let body = full_body(id, mailbox.clone(), uid).await?;
    let ics = body
        .calendar
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "no invite in this message"))?;
    let event = invite::parse(&ics)
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "the invite can't be read"))?;
    let organizer = event
        .organizer
        .clone()
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "the invite has no organizer"))?;
    let (account, _) = signed_in(id)?;
    let answer = match answer {
        InviteAnswer::Accepted => invite::Answer::Accepted,
        InviteAnswer::Tentative => invite::Answer::Tentative,
        InviteAnswer::Declined => invite::Answer::Declined,
    };
    let reply = invite::reply(
        &ics,
        &account.sender_name,
        &account.email,
        answer,
        now_secs(),
    )
    .ok_or_else(|| EngineError::new(ErrorKind::Other, "the invite can't be answered"))?;
    let replying_to = store()?.message(id, &mailbox, uid)?.map(|m| m.reply);
    let to = if organizer.name.trim().is_empty() {
        organizer.email.clone()
    } else {
        format!("{} <{}>", organizer.name.trim(), organizer.email)
    };
    let draft = Draft {
        from_name: account.sender_name.clone(),
        from_email: account.email.clone(),
        to: vec![to],
        subject,
        body: text,
        in_reply_to: replying_to
            .as_ref()
            .map(|r| r.message_id.clone())
            .filter(|m| !m.is_empty()),
        references: replying_to
            .map(|r| {
                r.references
                    .split_whitespace()
                    .map(str::to_owned)
                    .chain(Some(r.message_id).filter(|m| !m.is_empty()))
                    .collect()
            })
            .unwrap_or_default(),
        calendar: Some(reply),
        ..Draft::default()
    };
    let email = account.email.clone();
    let queued = queue_draft(id, draft, None, None, false)?;
    let delivery = deliver_outgoing(queued.id).await?;
    let sent = match delivery.kind {
        DeliveryKind::Refused => {
            return Err(EngineError::new(ErrorKind::Rejected, delivery.detail))
        }
        DeliveryKind::Insecure => {
            return Err(EngineError::new(
                ErrorKind::InsecureConnection,
                delivery.detail,
            ))
        }
        kind => SentMessage {
            message_id: queued.message_id,
            filed: delivery.filed,
            queued: kind != DeliveryKind::Sent,
        },
    };
    store()?.set_invite_answer(
        id,
        &event.uid,
        answer.partstat(),
        event.sequence,
        now_secs(),
    )?;
    let added_to = match answer {
        invite::Answer::Declined => None,
        _ => super::calendars::add_invite(&ics, &email, answer).await,
    };
    Ok(InviteSent {
        queued: sent.queued,
        added_to,
    })
}

/// What answering an invite did.
#[derive(Debug, Clone)]
pub struct InviteSent {
    /// The reply waits in the outbox, to go once the connection is back.
    pub queued: bool,
    /// The calendar the event was put in, if any.
    pub added_to: Option<String>,
}

#[cfg(test)]
mod store_guard_tests {
    use super::*;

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

#[cfg(test)]
mod certificate_trust_tests {
    use super::*;
    use piuma_core::{Security, Server};
    use std::cell::Cell;

    fn open() {
        std::env::set_var("PIUMA_TEST_MEMORY_KEYCHAIN", "1");
        open_engine(":memory:".into()).unwrap();
    }

    /// An account whose server refuses every connection at once. The
    /// tests run side by side: each has its own address.
    fn account(host: &str) -> Account {
        let server = Server {
            host: host.into(),
            port: 1,
            security: Security::None,
        };
        Account {
            id: AccountId(0),
            name: "Work".into(),
            email: format!("me@{host}"),
            sender_name: String::new(),
            color: "#3451D1".into(),
            kind: AccountKind::Imap {
                imap: server.clone(),
                smtp: server,
                username: "me".into(),
            },
        }
    }

    fn certificate(host: &str, byte: &str) -> TrustedCertificate {
        TrustedCertificate {
            host: host.into(),
            fingerprint: vec![byte; 32].join(":"),
        }
    }

    fn kept(id: AccountId, host: &str) -> Option<String> {
        store()
            .unwrap()
            .setting(&crate::login::cert_key(id.0, host))
            .unwrap()
            .filter(|s| !s.is_empty())
    }

    #[test]
    fn a_new_account_keeps_certificates_only_for_its_own_servers() {
        open();
        let pins = pins_of(&[
            certificate("mail.own.invalid", "AB"),
            certificate("mail.elsewhere.invalid", "CD"),
        ]);
        let id = keep_account(&account("mail.own.invalid"), &pins, |_| Ok(())).unwrap();
        assert!(kept(id, "mail.own.invalid").is_some());
        assert_eq!(kept(id, "mail.elsewhere.invalid"), None);
        store().unwrap().remove_account(id).unwrap();
    }

    #[test]
    fn an_account_whose_secret_cant_be_kept_is_not_added_at_all() {
        open();
        let pins = pins_of(&[certificate("mail.half.invalid", "AB")]);
        let tried = Cell::new(None);
        let added = keep_account(&account("mail.half.invalid"), &pins, |id| {
            tried.set(Some(id));
            Err(EngineError::new(ErrorKind::Keychain, "locked"))
        });
        let error = added.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Keychain, "{error:?}");
        let id = tried.get().expect("saving was tried");
        assert!(store().unwrap().account(id).unwrap().is_none());
        assert_eq!(kept(id, "mail.half.invalid"), None);
        assert!(credentials::load(id).is_err());
    }

    #[test]
    fn signing_in_again_trusts_nothing_before_the_check_goes_through() {
        open();
        let id = store().unwrap().add_account(&account("127.0.0.1")).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let signed = runtime.block_on(sign_in_again(
            id.0,
            "test".into(),
            vec![
                certificate("127.0.0.1", "AB"),
                certificate("mail.elsewhere.invalid", "CD"),
            ],
        ));
        assert!(signed.is_err(), "nothing listens on port 1");
        assert_eq!(kept(id, "127.0.0.1"), None);
        assert_eq!(kept(id, "mail.elsewhere.invalid"), None);
        store().unwrap().remove_account(id).unwrap();
    }
}
