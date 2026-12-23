//! IMAP: connect to a server, mirror one folder into the local database and
//! wait for changes with IDLE.
//!
//! The sync is offline-first: the database is the source the app draws from,
//! and every sync brings it in line with the server in three steps (forget
//! what was deleted, download what is new, refresh flags).

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_imap::extensions::idle::IdleResponse;
use async_imap::imap_proto::{BodyContentCommon, BodyStructure, ContentEncoding, SectionPath};
use async_imap::types::{Fetch, Flag, NameAttribute};
use futures::TryStreamExt;
use mail_parser::MessageParser;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

use crate::auth::{sasl_initial, sasl_name, Credential, ImapSasl, Login};
use crate::oauth::{Mechanism, TokenError};
use crate::tls::Pin;

use crate::groups;
use crate::model::{AccountId, Flags, Folder, ListInfo, MessageSummary, ReplyInfo};
use crate::newsletter;
use crate::notify::{self, Arrival};
use crate::pec;
use crate::store::{Attachment, Body, InlineImage, MailboxState, Store, StoreError};

pub use crate::model::Security;

#[derive(Clone)]
pub struct ImapConfig {
    pub host: String,
    pub port: u16,
    pub security: Security,
    pub username: String,
    /// The password or OAuth sign-in, and the certificates trusted.
    pub login: Login,
}

impl fmt::Debug for ImapConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImapConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("security", &self.security)
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

impl ImapConfig {
    /// The IMAP settings of an account, or None for non-IMAP accounts.
    pub fn for_account(account: &crate::model::Account, login: &Login) -> Option<Self> {
        match &account.kind {
            crate::model::AccountKind::Imap { imap, username, .. } => Some(ImapConfig {
                host: imap.host.clone(),
                port: imap.port,
                security: imap.security,
                username: username.clone(),
                login: login.clone(),
            }),
            crate::model::AccountKind::Jmap { .. } => None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ImapError {
    #[error("could not reach {host}: {source}")]
    Connect {
        host: String,
        source: std::io::Error,
    },
    #[error("secure connection failed: {0}")]
    Tls(String),
    /// The server's certificate was refused; the person may trust it.
    #[error("{0}")]
    Certificate(Box<crate::tls::Refused>),
    #[error("the server rejected the user name or password")]
    Auth,
    /// The OAuth provider could not give a token just now.
    #[error("could not get a sign-in token: {0}")]
    TokenUnavailable(String),
    #[error("the server is busy and will not accept the login just now: {0}")]
    Throttled(String),
    #[error("the server does not keep stable message ids in this folder")]
    NoUidValidity,
    #[error("IMAP: {0}")]
    Protocol(#[source] async_imap::error::Error),
    /// The server stopped answering: no reply to a command, a greeting
    /// that never came, a transfer that stalled.
    #[error("the server stopped answering")]
    TimedOut,
    /// The folder's UIDVALIDITY is not the one its messages were stored
    /// under: their numbers now name other messages, so nothing is done
    /// to them.
    #[error("the server renumbered the folder's messages")]
    Renumbered,
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("the message or attachment is no longer on the server")]
    Gone,
    #[error("the account has no folder for this")]
    NoFolder,
    #[error("the message is larger than the app downloads")]
    TooLarge,
    /// A folder that holds the inbox or a folder with a job (Trash,
    /// spam, Sent…) is not deleted.
    #[error("the folder holds the inbox or a folder with a job")]
    Protected,
}

impl From<async_imap::error::Error> for ImapError {
    /// The connection's own deadline and budget (see [`crate::watchdog`])
    /// come back as I/O errors: they get their own names.
    fn from(e: async_imap::error::Error) -> Self {
        match e {
            async_imap::error::Error::Io(io) if crate::watchdog::stalled(&io) => {
                ImapError::TimedOut
            }
            async_imap::error::Error::Io(io) if crate::watchdog::overflowed(&io) => {
                ImapError::TooLarge
            }
            e => ImapError::Protocol(e),
        }
    }
}

impl ImapError {
    /// The connection could not be made or was lost, or the server is busy
    /// for now, rather than the login being refused for good.
    pub fn is_offline(&self) -> bool {
        matches!(
            self,
            ImapError::Connect { .. }
                | ImapError::Throttled(_)
                | ImapError::TokenUnavailable(_)
                | ImapError::TimedOut
                | ImapError::Protocol(
                    async_imap::error::Error::Io(_) | async_imap::error::Error::ConnectionLost
                )
        )
    }
}

pub type Result<T> = std::result::Result<T, ImapError>;

trait Io: AsyncRead + AsyncWrite + Unpin + Send + fmt::Debug {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + fmt::Debug> Io for T {}

type Session = async_imap::Session<Box<dyn Io>>;

/// A whole message asked for by an export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Whole {
    Raw(Vec<u8>),
    /// The server keeps no body for it (any more).
    Missing,
    /// Larger than [`crate::guard::MESSAGE_MAX`].
    TooLarge,
}

/// A logged-in IMAP connection and what the server can do.
pub struct Connection {
    /// Always Some, except while IDLE holds the session.
    session: Option<Session>,
    condstore: bool,
    idle: bool,
    moves: bool,
    uidplus: bool,
    /// Literals that need no go-ahead (RFC 7888), for UTF-8 search text.
    literal_plus: bool,
    /// RFC 2087: the server says how full the mailbox is.
    quota: bool,
    /// RFC 7889: the largest message APPEND takes, when the server says.
    append_limit: Option<u64>,
    /// Jobs the person gave folders of their choice: they win over the
    /// server's marks and the usual names (see [`Self::learn_roles`]).
    roles: Vec<(FolderRole, String)>,
    /// The deadline and budget of the commands under way.
    limits: Arc<crate::watchdog::Limits>,
    timing: Timing,
    /// What the last [`Self::sync_round`] of each mailbox found when it
    /// selected it, for [`Self::reselect`].
    synced: HashMap<String, Selected>,
}

/// A mailbox as SELECT described it: UIDVALIDITY, message count,
/// UIDNEXT and, with CONDSTORE, its highest modseq.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Selected {
    uid_validity: Option<u32>,
    exists: u32,
    uid_next: Option<u32>,
    modseq: Option<u64>,
}

impl Selected {
    fn of(m: &async_imap::types::Mailbox) -> Self {
        Selected {
            uid_validity: m.uid_validity,
            exists: m.exists,
            uid_next: m.uid_next,
            modseq: m.highest_modseq,
        }
    }
}

/// Whether `now` differs from what the last sync of the mailbox saw
/// (`synced`), or the mailbox was never synced on this connection.
fn changed_since(synced: Option<&Selected>, now: &async_imap::types::Mailbox) -> bool {
    synced != Some(&Selected::of(now))
}

/// How long the connection waits on the server, and how long the watcher
/// waits before trying again. [`Timing::default`] everywhere but in tests,
/// which shorten it.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// To reach one of the server's addresses.
    pub connect: Duration,
    /// For the whole of connecting, the greeting, TLS and the login: a
    /// server that trickles bytes still ends.
    pub open: Duration,
    /// Silence allowed while the greeting, TLS or the login is awaited.
    pub handshake_stall: Duration,
    /// Silence allowed while any later answer is awaited. Answers that
    /// keep coming (a 100 MB message) may take as long as they need.
    pub command_stall: Duration,
    /// The watcher's first wait after a failure (see [`crate::backoff`]).
    pub retry_first: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            connect: Duration::from_secs(15),
            open: Duration::from_secs(60),
            handshake_stall: Duration::from_secs(30),
            command_stall: Duration::from_secs(90),
            retry_first: crate::backoff::FIRST,
        }
    }
}

/// What one command may bring back, unless it says otherwise: well above
/// any folder listing or flag refresh, well under async-imap's own 512 MiB
/// per response.
const RESPONSE_BUDGET: u64 = 256 * 1024 * 1024;
/// A whole message or one part of it: the largest message the app takes,
/// plus the lines around it.
const MESSAGE_BUDGET: u64 = crate::guard::MESSAGE_MAX as u64 + 1024 * 1024;
/// One note of the sync space; bigger ones are skipped.
const SPACE_NOTE_MAX: u32 = 16 * 1024 * 1024;
/// Every note of the sync space, read in one command.
const SPACE_NOTES_BUDGET: u64 = 64 * 1024 * 1024;

/// Messages fetched per round trip while downloading a folder.
const BATCH: usize = 250;
/// Bytes of the body fetched for the preview line.
const PREVIEW_BYTES: usize = 2048;
/// Bytes fetched again when the first ones held no words, as with HTML
/// that opens with a long style sheet.
const LONG_PREVIEW_BYTES: usize = 32 * 1024;
/// Old previews made again per folder and round.
const MEND_LOOK: u32 = 500;
/// Length of the stored preview, in characters.
const PREVIEW_CHARS: usize = 200;
/// Messages downloaded per folder before the watcher looks at the
/// others and at new mail again, so a big mailbox fills in rounds.
pub const ROUND: usize = 2000;
/// How many of the newest newsletters are kept whole, for offline reading.
pub(crate) const NEWSLETTER_BODIES: u32 = 20;
/// Bigger newsletters are fetched when opened.
pub(crate) const NEWSLETTER_BYTES: usize = 512 * 1024;
/// How many of the newest Inbox messages are kept whole, so they open
/// without a trip to the server.
pub(crate) const INBOX_BODIES: u32 = 30;
/// Bigger mail is fetched when opened.
pub(crate) const INBOX_BYTES: usize = 512 * 1024;
/// Messages looked at for the Vault per round, newest first.
pub(crate) const VAULT_LOOK: u32 = 1000;
/// Bodies fetched for the Vault per round trip.
pub(crate) const VAULT_BODIES: usize = 25;
/// Bigger mail makes its card when opened.
pub(crate) const VAULT_BYTES: usize = 512 * 1024;
/// Messages whose files are listed per round, newest first.
pub(crate) const FILES_LOOK: u32 = 2000;
/// Outlines asked for per round trip.
const FILES_BATCH: usize = 200;
/// Without CONDSTORE, the newest messages of a folder whose flags are
/// read again at every round...
///
/// The compromise, on servers without CONDSTORE only: a flag changed
/// elsewhere (read, starred, answered on another device or in webmail)
/// shows here at the next round for the newest 500 messages of a folder,
/// but for older ones only when the sweep below reaches them, after up to
/// `messages / FLAGS_SWEEP` rounds (a folder of 100,000 messages: about 50
/// rounds, a few hours of rounds every few minutes). Reading every
/// message's flags at every round instead costs a FETCH of the whole
/// folder each time, which on big folders is slow on the server and the
/// network and wears phones' batteries. Changes made here go to the server
/// at once either way, and servers with CONDSTORE (most) get every change
/// at the next round.
const FLAGS_NEWEST: u32 = 500;
/// ...and how many older ones each round adds, going down the folder and
/// starting again at the top: a big folder is looked at whole in a few
/// rounds, never all at once.
const FLAGS_SWEEP: u32 = 2000;
/// Servers drop IDLE after 30 minutes; renew it before that.
pub const IDLE_RENEW: Duration = Duration::from_secs(25 * 60);

/// How often Sent, Archive and Drafts are brought up to date.
pub const FOLDERS_EVERY: Duration = Duration::from_secs(5 * 60);

impl Connection {
    /// Connects and logs in.
    pub async fn open(cfg: &ImapConfig) -> Result<Self> {
        Self::open_timed(cfg, Timing::default()).await
    }

    /// [`Self::open`] with other deadlines, for tests.
    #[doc(hidden)]
    pub async fn open_timed(cfg: &ImapConfig, timing: Timing) -> Result<Self> {
        tokio::time::timeout(timing.open, Self::open_now(cfg, timing))
            .await
            .unwrap_or(Err(ImapError::TimedOut))
    }

    async fn open_now(cfg: &ImapConfig, timing: Timing) -> Result<Self> {
        let tcp = connect(&cfg.host, cfg.port, timing.connect).await?;
        tcp.set_nodelay(true).ok();
        crate::watchdog::keep_alive(&tcp);
        let limits = crate::watchdog::Limits::new(timing.handshake_stall, RESPONSE_BUDGET);
        let tcp = crate::watchdog::Watched::new(tcp, limits.clone());

        let stream: Box<dyn Io> = match cfg.security {
            Security::Tls => Box::new(tls(&cfg.host, &cfg.login.pins, tcp).await?),
            Security::None => Box::new(tcp),
            Security::StartTls => {
                let mut client = async_imap::Client::new(tcp);
                greeting(&mut client).await?;
                client.run_command_and_check_ok("STARTTLS", None).await?;
                Box::new(tls(&cfg.host, &cfg.login.pins, client.into_inner()).await?)
            }
        };
        let mut client = async_imap::Client::new(stream);
        if cfg.security != Security::StartTls {
            greeting(&mut client).await?;
        }
        let mut session = sign_in(client, cfg).await?;
        let caps = session.capabilities().await?;
        // For reports: which of the capabilities that matter it has, by a
        // number, never its name.
        crate::feedback::note_server(crate::feedback::server_key(&cfg.host, &cfg.username), |c| {
            caps.has_str(c)
        });
        limits.set_stall(timing.command_stall);
        Ok(Connection {
            session: Some(session),
            condstore: caps.has_str("CONDSTORE"),
            idle: caps.has_str("IDLE"),
            moves: caps.has_str("MOVE"),
            uidplus: caps.has_str("UIDPLUS"),
            literal_plus: caps.has_str("LITERAL+") || caps.has_str("LITERAL-"),
            quota: caps.has_str("QUOTA"),
            append_limit: append_limit(&caps),
            roles: Vec::new(),
            limits,
            timing,
            synced: HashMap::new(),
        })
    }

    /// Selects `mailbox` to change its messages, after checking that the
    /// numbers stored for them still name them. When the server renumbered
    /// the folder (its UIDVALIDITY changed), the changes waiting for it are
    /// dropped, the messages they had hidden show again, and this fails
    /// with [`ImapError::Renumbered`]: nothing is done to whatever messages
    /// carry those numbers now. The next sync rebuilds the folder.
    ///
    /// A SELECT answer without UIDVALIDITY can't say whether the numbers
    /// still hold: nothing is done and nothing is dropped. The call fails
    /// with [`ImapError::NoUidValidity`], which a queued change counts as a
    /// refused try, so it waits and is given up (and its message shown)
    /// only by the usual rules.
    async fn select_checked(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
    ) -> Result<async_imap::types::Mailbox> {
        let selected = self.session()?.select(mailbox).await?;
        let stored = lock(store).mailbox_state(account, mailbox)?;
        // A folder never synced has no numbers of ours to protect.
        if let Some(stored) = stored {
            match selected.uid_validity {
                None => return Err(ImapError::NoUidValidity),
                Some(now) if now != stored.uid_validity => {
                    lock(store).drop_renumbered(account, mailbox)?;
                    return Err(ImapError::Renumbered);
                }
                Some(_) => {}
            }
        }
        Ok(selected)
    }

    /// Reads which folders the person gave a job to, so the folder for a
    /// role is theirs from now on. Calls that are given the store do it
    /// themselves; call it before [`Self::append_draft`] or
    /// [`Self::append_sent`].
    pub fn learn_roles(&mut self, store: &Mutex<Store>, account: AccountId) -> Result<()> {
        self.roles = lock(store).role_choices(account)?;
        Ok(())
    }

    /// The folder for `role` among `names`: the person's choice when it
    /// is still there, else the one marked for it, else a usual name.
    fn pick(&self, names: &[async_imap::types::Name], role: FolderRole) -> Option<String> {
        let chosen = self.roles.iter().find(|(r, _)| *r == role);
        if let Some((_, m)) = chosen {
            if names.iter().any(|n| n.name() == m) {
                return Some(m.clone());
            }
        }
        pick_folder(names, role)
    }

    /// Acts as if the server had no MOVE, to test the COPY fallback.
    #[doc(hidden)]
    pub fn forget_move_for_tests(&mut self) {
        self.moves = false;
    }

    /// Acts as if the server had no CONDSTORE, to test the flags read in
    /// windows.
    #[doc(hidden)]
    pub fn forget_condstore_for_tests(&mut self) {
        self.condstore = false;
    }

    pub fn supports_idle(&self) -> bool {
        self.idle
    }

    pub async fn logout(mut self) -> Result<()> {
        self.session()?.logout().await?;
        Ok(())
    }

    fn session(&mut self) -> Result<&mut Session> {
        self.session.as_mut().ok_or(ImapError::Protocol(
            async_imap::error::Error::ConnectionLost,
        ))
    }

    /// Brings the local copy of `mailbox` in line with the server.
    /// `progress` is called after each downloaded batch with
    /// (downloaded so far, total to download).
    pub async fn sync_mailbox(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        progress: impl FnMut(usize, usize),
    ) -> Result<SyncReport> {
        self.sync_round(store, account, mailbox, Round::WHOLE, progress)
            .await
    }

    /// One round of [`Self::sync_mailbox`]: downloads at most
    /// `round.limit` new messages, newest first, and says in
    /// [`SyncReport::more`] how many are left for the next rounds.
    pub async fn sync_round(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        round: Round,
        mut progress: impl FnMut(usize, usize),
    ) -> Result<SyncReport> {
        let mut report = SyncReport::default();
        let condstore = self.condstore;
        let session = self.session()?;
        let selected = if condstore {
            session.select_condstore(mailbox).await?
        } else {
            session.select(mailbox).await?
        };
        let uid_validity = selected.uid_validity.ok_or(ImapError::NoUidValidity)?;
        if !keeps_keywords(&selected) {
            lock(store).set_labels_local(account)?;
        }
        self.synced
            .insert(mailbox.to_owned(), Selected::of(&selected));
        let session = self.session()?;

        let (prior, local, unchanged, found) = {
            let store = lock(store);
            let mut prior = store.mailbox_state(account, mailbox)?;
            if prior.is_some_and(|p| p.uid_validity != uid_validity) {
                store.clear_mailbox(account, mailbox)?;
                report.reset = true;
                prior = None;
            }
            // A folder as the last complete sync left it lists nothing:
            // no UID SEARCH ALL, no set of every uid here.
            let unchanged = prior.is_some()
                && store.mailbox_unchanged(
                    account,
                    mailbox,
                    uid_validity,
                    selected.uid_next,
                    selected.exists,
                )?;
            let local: HashSet<u32> = if unchanged {
                HashSet::new()
            } else {
                store.uids(account, mailbox)?.into_iter().collect()
            };
            (
                prior,
                local,
                unchanged,
                store.server_found_uids(account, mailbox)?,
            )
        };

        // 1. Forget what the server no longer has.
        let server = if unchanged {
            HashSet::new()
        } else {
            session.uid_search("ALL").await?
        };
        let gone: Vec<u32> = local.difference(&server).copied().collect();
        if !gone.is_empty() {
            lock(store).remove_messages(account, mailbox, &gone)?;
            report.removed = gone.len();
        }

        // 2. Download what is new, newest first so the inbox fills from the top.
        let mut missing: Vec<u32> = server.difference(&local).copied().collect();
        missing.sort_unstable_by(|a, b| b.cmp(a));
        let total = missing.len();
        report.more = total.saturating_sub(round.limit);
        missing.truncate(round.limit);
        // News is what came after the newest message we had: older ones
        // still arriving are history being filled in. What a server search
        // brought doesn't count: mail past it would never be announced.
        let newest = local.difference(&found).max().copied();
        let news = |uid: u32| prior.is_some() && newest.is_none_or(|n| uid > n);
        for (i, batch) in missing.chunks(BATCH).enumerate() {
            let (fetches, html) = fetch_heads(session, account, mailbox, batch).await?;
            let summaries: Vec<MessageSummary> = fetches
                .iter()
                .filter_map(|f| summary_with(f, account, mailbox, &html))
                .collect();
            {
                let mut store = lock(store);
                // Messages stored under no UIDVALIDITY could not be
                // checked before acting on them: a first download that
                // stops halfway keeps it already (no modseq yet, so the
                // next round looks at every flag).
                if prior.is_none() && i == 0 {
                    store.set_mailbox_state(
                        account,
                        mailbox,
                        MailboxState {
                            uid_validity,
                            highest_modseq: None,
                        },
                    )?;
                }
                store.upsert_messages(&summaries)?;
            }
            let times: Vec<(u32, Option<i64>)> = fetches
                .iter()
                .filter_map(|f| Some((f.uid?, snooze_until(f))))
                .filter(|(_, t)| t.is_some())
                .collect();
            lock(store).set_snooze_times(account, mailbox, &times)?;
            lock(store).set_server_labels(account, mailbox, &labels_of(&fetches))?;
            report.added += summaries.len();
            for (f, s) in fetches
                .iter()
                .filter_map(|f| Some((f, summary_with(f, account, mailbox, &html)?)))
                .filter(|(_, s)| news(s.uid))
            {
                report.arrived.push(Arrival {
                    summary: s,
                    automated: is_automated(f),
                });
            }
            progress(report.added, total);
        }

        // 2b. What a server search brought is synced mail once the sync
        // has come down to it (it goes newest first): it then shows in
        // the folder's list like the rest.
        if !found.is_empty() {
            let lowest = local
                .difference(&found)
                .chain(missing.iter())
                .min()
                .copied();
            let from = if report.more == 0 { Some(0) } else { lowest };
            if let Some(from) = from {
                lock(store).adopt_server_found(account, mailbox, from)?;
            }
        }

        // 3. Refresh flags of what we already had.
        // Rounds that only fill in history skip it, and keep the old
        // modseq so the round that does look misses no change.
        let kept = unchanged || local.intersection(&server).next().is_some();
        let mut flags_below = lock(store).flags_below(account, mailbox)?;
        if round.flags && kept {
            let flags_query = match prior.and_then(|p| p.highest_modseq) {
                Some(modseq) if condstore => Some((
                    "1:*".to_owned(),
                    format!("(UID FLAGS) (CHANGEDSINCE {modseq})"),
                )),
                // Without CONDSTORE: the newest messages, and the next
                // slice of the older ones, instead of every message's
                // flags at every round.
                _ => {
                    let (window, below) = {
                        let store = lock(store);
                        let mut window = store.uids_below(account, mailbox, None, FLAGS_NEWEST)?;
                        let start = flags_below.or(window.last().copied());
                        let older = match start {
                            Some(start) => {
                                store.uids_below(account, mailbox, Some(start), FLAGS_SWEEP)?
                            }
                            None => Vec::new(),
                        };
                        // A slice shorter than asked reached the bottom:
                        // the next round starts again at the top.
                        let below = (older.len() as u32 == FLAGS_SWEEP)
                            .then(|| older.last().copied())
                            .flatten();
                        window.extend(older);
                        (window, below)
                    };
                    flags_below = below;
                    (!window.is_empty()).then(|| (uid_set(&window), "(UID FLAGS)".to_owned()))
                }
            };
            if let Some((set, q)) = flags_query {
                let fetches: Vec<Fetch> = session.uid_fetch(set, q).await?.try_collect().await?;
                let changes: Vec<(u32, Flags)> = fetches
                    .iter()
                    .filter_map(|f| Some((f.uid?, flags(f))))
                    .collect();
                report.flags_changed = lock(store).update_flags(account, mailbox, &changes)?;
                let times: Vec<(u32, Option<i64>)> = fetches
                    .iter()
                    .filter_map(|f| Some((f.uid?, snooze_until(f))))
                    .collect();
                lock(store).set_snooze_times(account, mailbox, &times)?;
                lock(store).set_server_labels(account, mailbox, &labels_of(&fetches))?;
            }
        }

        // 4. Inbox mail cached before the list headers were read: read them
        // now, so newsletters move to their own list.
        if mailbox == "INBOX" {
            let unchecked = lock(store).unchecked_lists(account, mailbox, round.limit as u32)?;
            for batch in unchecked.chunks(BATCH) {
                let fetches: Vec<Fetch> = session
                    .uid_fetch(
                        uid_set(batch),
                        format!(
                            "(UID BODY.PEEK[HEADER.FIELDS (FROM SUBJECT {} {} {} {})])",
                            notify::HEADER_FIELDS,
                            crate::automation::HEADER_FIELDS,
                            newsletter::HEADER_FIELDS,
                            groups::HEADER_FIELDS
                        ),
                    )
                    .await?
                    .try_collect()
                    .await?;
                let mut recipients = Vec::new();
                let mut lists: Vec<(u32, ListInfo)> = fetches
                    .iter()
                    .filter_map(|f| {
                        let uid = f.uid?;
                        // One that trips the readers gets no list details,
                        // and isn't asked again.
                        let (to, list) = crate::guard::shielded(
                            "list headers",
                            || None,
                            || {
                                let m = MessageParser::default().parse_headers(f.header()?)?;
                                Some((groups::recipients(&m), newsletter::list_info(&m)))
                            },
                        )?;
                        recipients.push((uid, to));
                        Some((uid, list))
                    })
                    .collect();
                lock(store).set_recipients(account, mailbox, &recipients)?;
                // What the server no longer answers for is not asked again.
                for uid in batch {
                    if !lists.iter().any(|(u, _)| u == uid) {
                        lists.push((*uid, ListInfo::default()));
                    }
                }
                report.filed += lists.iter().filter(|(_, l)| l.newsletter).count();
                lock(store).set_list_info(account, mailbox, &lists)?;
            }

            // 5. The newest newsletters whole, to read them offline and
            // know how long they take.
            let wanted: Vec<u32> = lock(store)
                .newsletters_without_body(account, NEWSLETTER_BODIES)?
                .into_iter()
                .filter(|(m, _)| m == mailbox)
                .map(|(_, uid)| uid)
                .collect();
            fetch_bodies(session, store, account, mailbox, &wanted, NEWSLETTER_BYTES).await?;
        }

        // 6. Mail whose subject sounds like a parcel, a bill or a trip,
        // whole, for the Vault's cards.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or_default();
        let wanted = lock(store).vault_unchecked(account, mailbox, now, VAULT_LOOK)?;
        for batch in wanted.chunks(VAULT_BODIES) {
            let fetched =
                fetch_bodies(session, store, account, mailbox, batch, VAULT_BYTES).await?;
            let skipped: Vec<u32> = batch
                .iter()
                .filter(|u| !fetched.contains(u))
                .copied()
                .collect();
            lock(store).skip_vault(account, mailbox, &skipped)?;
            report.carded += fetched.len();
        }

        // 7. What files each message carries, from the server's outline
        // of it, for the Attachments board.
        let unlisted = lock(store).files_unchecked(account, mailbox, FILES_LOOK)?;
        for batch in unlisted.chunks(FILES_BATCH) {
            let fetches: Vec<Fetch> = session
                .uid_fetch(uid_set(batch), "(UID BODYSTRUCTURE)")
                .await?
                .try_collect()
                .await?;
            let listed: Vec<(u32, Vec<Attachment>)> = fetches
                .iter()
                .filter_map(|f| Some((f.uid?, listed_files(f.bodystructure()?))))
                .collect();
            report.listed += listed.iter().filter(|(_, files)| !files.is_empty()).count();
            lock(store).set_listed_files(account, mailbox, &listed)?;
            // What the server had no outline for has no files to list.
            let none: Vec<(u32, Vec<Attachment>)> = batch
                .iter()
                .filter(|u| !listed.iter().any(|(l, _)| l == *u))
                .map(|u| (*u, Vec::new()))
                .collect();
            lock(store).set_listed_files(account, mailbox, &none)?;
        }

        // 7b. The newest Inbox mail whole, so opening it shows the text
        // at once instead of "Loading…". After 7, so its files keep the
        // server's outline.
        if mailbox == "INBOX" {
            let wanted = lock(store).inbox_without_body(account, mailbox, INBOX_BODIES)?;
            fetch_bodies(session, store, account, mailbox, &wanted, INBOX_BYTES).await?;
        }

        // 8. Previews made before they followed the reader (blocks run
        // together, raw HTML): made again from the start of the message.
        let stale = lock(store).previews_to_mend(account, mailbox, MEND_LOOK)?;
        for batch in stale.chunks(BATCH) {
            let (fetches, html) = fetch_heads(session, account, mailbox, batch).await?;
            let mut mended: Vec<(u32, String)> = fetches
                .iter()
                .filter_map(|f| summary_with(f, account, mailbox, &html))
                .map(|s| (s.uid, s.preview))
                .collect();
            // What the server no longer answers for is not asked again.
            for uid in batch {
                if !mended.iter().any(|(u, _)| u == uid) {
                    mended.push((*uid, String::new()));
                }
            }
            lock(store).mend_previews(account, mailbox, &mended)?;
        }

        lock(store).set_mailbox_state(
            account,
            mailbox,
            MailboxState {
                uid_validity,
                highest_modseq: match prior {
                    Some(p) if !round.flags => p.highest_modseq,
                    _ => selected.highest_modseq,
                },
            },
        )?;
        // What the folder looked like when this round began, kept only
        // when the round left nothing to download: the next round can then
        // tell an unchanged folder without listing it.
        let complete = report.more == 0;
        lock(store).set_mailbox_scan(
            account,
            mailbox,
            selected
                .uid_next
                .filter(|_| complete)
                .map(|next| (uid_validity, next, selected.exists)),
            flags_below,
        )?;
        Ok(report)
    }

    /// The readable text of one message, from the cache or the server.
    pub async fn body(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uid: u32,
    ) -> Result<String> {
        if let Some(text) = lock(store).body(account, mailbox, uid)? {
            return Ok(text);
        }
        Ok(self.full_body(store, account, mailbox, uid).await?.text)
    }

    /// Text and HTML of one message, from the cache or the server.
    pub async fn full_body(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uid: u32,
    ) -> Result<Body> {
        if let Some(body) = lock(store).full_body(account, mailbox, uid)? {
            return Ok(body);
        }
        let body = self
            .whole(mailbox, uid)
            .await?
            .map(|raw| parse_body(&raw))
            .unwrap_or_default();
        lock(store).set_full_body(account, mailbox, uid, &body)?;
        Ok(body)
    }

    /// The content of one attachment, fetched from the server.
    pub async fn attachment(&mut self, mailbox: &str, uid: u32, part: u32) -> Result<Vec<u8>> {
        let raw = self.raw(mailbox, uid).await?;
        attachment_data(&raw, part).ok_or(ImapError::Gone)
    }

    /// One part of a message, fetched alone by its number in the
    /// server's outline, decoded.
    pub async fn section(
        &mut self,
        mailbox: &str,
        uid: u32,
        section: &str,
        encoding: Option<&str>,
    ) -> Result<Vec<u8>> {
        let path: Vec<u32> = section
            .split('.')
            .map(str::parse)
            .collect::<std::result::Result<_, _>>()
            .map_err(|_| ImapError::Gone)?;
        // No part is bigger than its message: what the server sends past
        // that ends the command, whatever it said the size was.
        let _cap = self.limits.cap(MESSAGE_BUDGET, RESPONSE_BUDGET);
        let session = self.session()?;
        session.examine(mailbox).await?;
        let fetches: Vec<Fetch> = session
            .uid_fetch(uid.to_string(), format!("(UID BODY.PEEK[{section}])"))
            .await?
            .try_collect()
            .await?;
        let data = fetches
            .iter()
            .find_map(|f| f.section(&SectionPath::Part(path.clone(), None)))
            .ok_or(ImapError::Gone)?;
        decode_part(data, encoding).ok_or(ImapError::Gone)
    }

    /// One whole message as the server keeps it.
    pub async fn raw(&mut self, mailbox: &str, uid: u32) -> Result<Vec<u8>> {
        self.whole(mailbox, uid).await?.ok_or(ImapError::Gone)
    }

    /// One whole message, after its size says it fits [`MESSAGE_MAX`]:
    /// None when the server has no body for it.
    ///
    /// [`MESSAGE_MAX`]: crate::guard::MESSAGE_MAX
    async fn whole(&mut self, mailbox: &str, uid: u32) -> Result<Option<Vec<u8>>> {
        // RFC822.SIZE is the server's word: what it sends is counted too.
        let _cap = self.limits.cap(MESSAGE_BUDGET, RESPONSE_BUDGET);
        let session = self.session()?;
        session.examine(mailbox).await?;
        let sizes: Vec<Fetch> = session
            .uid_fetch(uid.to_string(), "(UID RFC822.SIZE)")
            .await?
            .try_collect()
            .await?;
        if sizes.iter().any(|f| {
            f.size
                .is_some_and(|n| n as usize > crate::guard::MESSAGE_MAX)
        }) {
            return Err(ImapError::TooLarge);
        }
        let fetches: Vec<Fetch> = session
            .uid_fetch(uid.to_string(), "(UID BODY.PEEK[])")
            .await?
            .try_collect()
            .await?;
        Ok(fetches.iter().find_map(|f| f.body().map(<[u8]>::to_vec)))
    }

    /// Selects `mailbox` again after commands on other folders, for IDLE
    /// to watch it. True when it changed since the last
    /// [`Self::sync_round`] of it: mail that came in meanwhile is told
    /// only in SELECT's own answer, and IDLE would never report it.
    pub async fn reselect(&mut self, mailbox: &str) -> Result<bool> {
        let condstore = self.condstore;
        let session = self.session()?;
        let selected = if condstore {
            session.select_condstore(mailbox).await?
        } else {
            session.select(mailbox).await?
        };
        Ok(changed_since(self.synced.get(mailbox), &selected))
    }

    /// Waits on the selected folder until the server reports a change or
    /// `timeout` passes. Returns true when something changed.
    pub async fn wait_for_change(&mut self, timeout: Duration) -> Result<bool> {
        // Changes that arrived during the last commands count too.
        let idle = self.idle;
        let session = self.session()?;
        let mut pending = false;
        while session.unsolicited_responses.try_recv().is_ok() {
            pending = true;
        }
        if pending {
            return Ok(true);
        }
        if !idle {
            tokio::time::sleep(timeout.min(Duration::from_secs(60))).await;
            session.noop().await?;
            let mut changed = false;
            while session.unsolicited_responses.try_recv().is_ok() {
                changed = true;
            }
            return Ok(changed);
        }

        // IDLE takes the session by value and gives it back when done.
        let mut handle = self.session.take().expect("checked above").idle();
        let limits = self.limits.clone();
        let stall = self.timing.command_stall;
        let outcome = async {
            handle.init().await?;
            // Silence is what IDLE is: only our deadline below, and the
            // system's keepalive probes, end it.
            limits.set_stall(Duration::ZERO);
            let (wait, stop) = handle.wait_with_timeout(timeout);
            // async-imap starts its timeout over at every line, and servers
            // say "Still here" every few minutes: without a deadline of our
            // own, a server that never reports new mail keeps us waiting
            // for ever.
            tokio::pin!(wait);
            tokio::select! {
                response = &mut wait => response,
                () = tokio::time::sleep(timeout) => {
                    drop(stop);
                    wait.await
                }
            }
        }
        .await;
        limits.set_stall(stall);
        self.session = Some(handle.done().await?);
        Ok(matches!(outcome?, IdleResponse::NewData(_)))
    }

    /// The folder for a role: the one marked for it (RFC 6154), else one
    /// with a usual name, else a new folder with the first usual name.
    /// The spam folder is never made: without one, this fails.
    pub async fn folder(&mut self, role: FolderRole) -> Result<String> {
        let names = self.list().await?;
        if let Some(name) = self.pick(&names, role) {
            return Ok(name);
        }
        if role == FolderRole::Junk {
            return Err(ImapError::NoFolder);
        }
        let name = new_folder_name(&names, role.markers().1[0]);
        self.session()?.create(&name).await?;
        Ok(name)
    }

    /// Makes a folder of the account's own, at the top, and lists it at
    /// once. Returns its server name.
    pub async fn create_folder(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        name: &str,
    ) -> Result<String> {
        let names = self.list().await?;
        let mailbox = new_folder_name(&names, &utf7_encode(name.trim()));
        let delimiter = names
            .iter()
            .find_map(|n| n.delimiter())
            .unwrap_or_default()
            .to_owned();
        self.session()?.create(&mailbox).await?;
        // Shown everywhere: a folder made and not subscribed is hidden by
        // many apps. A server without subscriptions shows it anyway.
        self.session()?.subscribe(&mailbox).await.ok();
        lock(store).add_account_folder(
            account,
            &crate::AccountFolder {
                mailbox: mailbox.clone(),
                name: name.trim().to_owned(),
                depth: 0,
                selectable: true,
                unread: 0,
                total: 0,
                subscribed: true,
                delimiter,
            },
        )?;
        Ok(mailbox)
    }

    /// Runs a search in one folder on the server and brings the newest
    /// `limit` messages it finds here, as headers (bodies come when one is
    /// opened, as for any message). Returns their UIDs, newest first, and
    /// whether the answer may be partial: the server refused UTF-8 and the
    /// text was cut to ASCII, or the folder was renumbered since the last
    /// sync (then nothing is kept until the sync starts it over).
    ///
    /// `ESEARCH` (RFC 4731) is not used even where offered: the parser
    /// under async-imap can't read its answer, and an unreadable answer
    /// would end the connection. A plain `UID SEARCH` gives the same UIDs.
    pub async fn search_folder(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        query: &crate::search::ServerQuery,
        limit: usize,
    ) -> Result<FolderFound> {
        let literal_plus = self.literal_plus;
        let session = self.session()?;
        let selected = session.examine(mailbox).await?;
        let uid_validity = selected.uid_validity.ok_or(ImapError::NoUidValidity)?;
        let renumbered = lock(store)
            .mailbox_state(account, mailbox)?
            .is_some_and(|p| p.uid_validity != uid_validity);
        lock(store).forget_renumbered_found(account, mailbox, uid_validity)?;
        let mut partial = renumbered;
        let mut uids = match uid_search(session, &query.imap(literal_plus)).await? {
            Ok(uids) => uids,
            Err(_refusal) if query.needs_utf8() => {
                // BADCHARSET, or a server that refuses CHARSET at all.
                partial = true;
                match query.ascii() {
                    Some(ascii) => uid_search(session, &ascii.imap(literal_plus))
                        .await?
                        .map_err(async_imap::error::Error::No)?,
                    // Nothing it could be asked would come close.
                    None => {
                        return Ok(FolderFound {
                            text_refused: true,
                            ..FolderFound::default()
                        })
                    }
                }
            }
            Err(refusal) => return Err(async_imap::error::Error::No(refusal).into()),
        };
        uids.sort_unstable_by(|a, b| b.cmp(a));
        uids.dedup();
        if renumbered {
            return Ok(FolderFound {
                partial: true,
                ..FolderFound::default()
            });
        }
        let (local, synced, newest) = {
            let s = lock(store);
            (
                s.uids(account, mailbox)?
                    .into_iter()
                    .collect::<HashSet<u32>>(),
                s.mailbox_state(account, mailbox)?.is_some(),
                s.newest_synced(account, mailbox)?.map(|(uid, _)| uid),
            )
        };
        // Mail past the newest the sync brought is for the next sync, which
        // announces it: taken here first, it would never be.
        if synced {
            let newest = newest.unwrap_or(0);
            uids.retain(|u| local.contains(u) || *u <= newest);
        }
        uids.truncate(limit);
        // Found again: its days kept start over.
        let again: Vec<u32> = uids.iter().filter(|u| local.contains(u)).copied().collect();
        lock(store).refresh_server_found(account, mailbox, &again)?;
        let missing: Vec<u32> = uids
            .iter()
            .filter(|u| !local.contains(u))
            .copied()
            .collect();
        for batch in missing.chunks(BATCH) {
            let (fetches, html) = fetch_heads(session, account, mailbox, batch).await?;
            let summaries: Vec<MessageSummary> = fetches
                .iter()
                .filter_map(|f| summary_with(f, account, mailbox, &html))
                .collect();
            let found: Vec<u32> = summaries.iter().map(|s| s.uid).collect();
            let listed: Vec<(u32, Vec<Attachment>)> = fetches
                .iter()
                .filter_map(|f| Some((f.uid?, listed_files(f.bodystructure()?))))
                .collect();
            let mut store = lock(store);
            store.upsert_messages(&summaries)?;
            store.set_server_labels(account, mailbox, &labels_of(&fetches))?;
            store.set_listed_files(account, mailbox, &listed)?;
            store.note_server_found(account, mailbox, &found, uid_validity)?;
        }
        // Within what the sync already covers, it is synced mail.
        {
            let s = lock(store);
            if let Some(lowest) = s.lowest_synced(account, mailbox)? {
                s.adopt_server_found(account, mailbox, lowest)?;
            }
        }
        // What the server listed but didn't fetch (gone meanwhile) is
        // left out.
        let here: HashSet<u32> = lock(store).uids(account, mailbox)?.into_iter().collect();
        uids.retain(|u| here.contains(u));
        Ok(FolderFound {
            uids,
            partial,
            text_refused: false,
        })
    }

    /// The folder with a job, when the account has one.
    pub async fn find_folder(&mut self, role: FolderRole) -> Result<Option<String>> {
        let names = self.list().await?;
        Ok(self.pick(&names, role))
    }

    async fn list(&mut self) -> Result<Vec<async_imap::types::Name>> {
        Ok(self
            .session()?
            .list(Some(""), Some("*"))
            .await?
            .try_collect()
            .await?)
    }

    /// Finds Sent, Archive and Drafts, remembers them, and brings them up
    /// to date.
    pub async fn sync_folders(&mut self, store: &Mutex<Store>, account: AccountId) -> Result<()> {
        self.sync_folders_round(store, account, Round::WHOLE)
            .await
            .map(|_| ())
    }

    /// One round of [`Self::sync_folders`]. Returns how many messages are
    /// left to download in them.
    pub async fn sync_folders_round(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        round: Round,
    ) -> Result<usize> {
        self.folders_round(store, account, Some(round)).await
    }

    /// The account's folders as the server lists them now, with their
    /// counts, and no message downloaded: quick, for "Move to…" to offer a
    /// folder made elsewhere a moment ago.
    pub async fn refresh_folder_list(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
    ) -> Result<()> {
        self.folders_round(store, account, None).await.map(|_| ())
    }

    /// [`Self::sync_folders_round`], or only the list without `round`.
    async fn folders_round(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        round: Option<Round>,
    ) -> Result<usize> {
        self.learn_roles(store, account)?;
        let names = self.list().await?;
        // Subscribed folders show; the others on demand. A server where
        // nothing is subscribed shows everything, as before.
        let subscribed: HashSet<String> = match self.session()?.lsub(Some(""), Some("*")).await {
            Ok(stream) => stream
                .try_collect::<Vec<_>>()
                .await
                .unwrap_or_default()
                .iter()
                .map(|n| n.name().to_owned())
                .collect(),
            Err(_) => HashSet::new(),
        };
        let trash = self.pick(&names, FolderRole::Trash);
        let junk = self.pick(&names, FolderRole::Junk);
        let mut skip: HashSet<String> = trash.iter().chain(junk.iter()).cloned().collect();
        skip.extend(self.roles.iter().map(|(_, m)| m.clone()));
        {
            let store = lock(store);
            // Report spam moves mail there; the app offers it only when
            // found. Delete in either deletes for good.
            store.set_junk_mailbox(account, junk.as_deref())?;
            store.set_trash_mailbox(account, trash.as_deref())?;
            // Every folder, for the person to give one a job.
            store.set_server_folders(
                account,
                &names
                    .iter()
                    .filter(|n| !is_space_folder(n.name()))
                    .filter(|n| !n.attributes().contains(&NameAttribute::NoSelect))
                    .map(|n| (n.name().to_owned(), shown_name(n)))
                    .collect::<Vec<_>>(),
            )?;
        }
        // The sync space's folder stays hidden.
        skip.insert(crate::space::FOLDER.to_owned());
        skip.extend(space_folder_in(&names));
        let mut more = 0;
        for (role, folder) in [
            (FolderRole::Sent, Folder::Sent),
            (FolderRole::Archive, Folder::Archive),
            (FolderRole::Drafts, Folder::Drafts),
            (FolderRole::Snoozed, Folder::Snoozed),
        ] {
            let Some(name) = self.pick(&names, role) else {
                continue;
            };
            skip.insert(name.clone());
            lock(store).set_folder_role(account, folder, &name)?;
            if let Some(round) = round {
                more += self
                    .sync_round(store, account, &name, round, |_, _| {})
                    .await?
                    .more;
            }
        }
        let listed: Vec<Listed> = names
            .iter()
            .filter(|n| !n.attributes().iter().any(is_special))
            .map(|n| Listed {
                subscribed: subscribed.is_empty() || subscribed.contains(n.name()),
                name: n.name().to_owned(),
                delimiter: n.delimiter().map(str::to_owned),
                selectable: !n.attributes().contains(&NameAttribute::NoSelect)
                    && !n
                        .attributes()
                        .iter()
                        .any(|a| matches!(a, NameAttribute::Extension(e) if e.eq_ignore_ascii_case("\\NonExistent"))),
            })
            .collect();
        let mut folders = own_folders(&listed, &skip);
        let session = self.session()?;
        for f in folders.iter_mut().filter(|f| f.selectable) {
            if let Ok(status) = session.status(&f.mailbox, "(MESSAGES UNSEEN)").await {
                f.unread = status.unseen.unwrap_or_default();
                f.total = status.exists;
            }
        }
        lock(store).set_account_folders(account, &folders)?;
        Ok(more)
    }

    /// Moves one message to the folder for `role` and forgets it locally.
    /// Returns the folder it went to.
    pub async fn move_message(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        role: FolderRole,
    ) -> Result<String> {
        self.move_messages(store, account, mailbox, &[uid], role)
            .await
    }

    /// Moves messages of one folder to Archive, Trash or spam in one command.
    /// Returns the folder they went to.
    pub async fn move_messages(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        role: FolderRole,
    ) -> Result<String> {
        self.learn_roles(store, account)?;
        let target = self.folder(role).await?;
        // Already there: from Trash to Trash the server would copy them in
        // again under new numbers. Nothing is done; deleting for good is
        // only ever asked for by name (`erase`).
        if target == mailbox {
            return Ok(target);
        }
        self.move_to(store, account, mailbox, uids, &target).await?;
        Ok(target)
    }

    /// Copies messages of one folder to `target`, by its server name; they
    /// stay where they are. The copies show once `target` is looked at.
    pub async fn copy_to(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        target: &str,
    ) -> Result<()> {
        if uids.is_empty() || target == mailbox {
            return Ok(());
        }
        self.select_checked(store, account, mailbox).await?;
        self.session()?.uid_copy(uid_set(uids), target).await?;
        Ok(())
    }

    /// Stars messages of one folder (`\Flagged`), or takes the star off.
    pub async fn set_flagged(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        flagged: bool,
    ) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        self.select_checked(store, account, mailbox).await?;
        let op = if flagged {
            "+FLAGS.SILENT (\\Flagged)"
        } else {
            "-FLAGS.SILENT (\\Flagged)"
        };
        store_checked(self.session()?, &uid_set(uids), op).await
    }

    /// Deletes the messages of `mailbox` for good (Empty Trash, Empty
    /// spam) and forgets them here: those `limit` allows (numbered below
    /// the UIDNEXT the person was told the count with, so mail that came
    /// after it stays, or only those that are here when the server
    /// couldn't be counted); none with a change still waiting (a message
    /// put back from Trash meanwhile). Returns how many went.
    pub async fn empty(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        limit: &EmptyLimit,
    ) -> Result<usize> {
        let uidplus = self.uidplus;
        let selected = self.select_checked(store, account, mailbox).await?;
        if selected.exists == 0 {
            return Ok(0);
        }
        let waiting = lock(store).pending_uids(account, mailbox)?;
        let session = self.session()?;
        let mut uids: Vec<u32> = session
            .uid_search("ALL")
            .await?
            .into_iter()
            .filter(|u| limit.allows(*u) && !waiting.contains(u))
            .collect();
        uids.sort_unstable();
        if uids.is_empty() {
            return Ok(0);
        }
        expunge_only(session, &uids, uidplus).await?;
        lock(store).remove_messages(account, mailbox, &uids)?;
        Ok(uids.len())
    }

    /// How many messages `mailbox` holds on the server, and its UIDNEXT:
    /// what [`Self::empty`] stops below.
    pub async fn count(&mut self, mailbox: &str) -> Result<(u32, Option<u32>)> {
        let status = self
            .session()?
            .status(mailbox, "(MESSAGES UIDNEXT)")
            .await?;
        Ok((status.exists, status.uid_next))
    }

    /// Renames, deletes, subscribes to or unsubscribes from one of the
    /// account's own folders. Deleting first moves its mail, and its
    /// subfolders' mail, to Trash.
    pub async fn change_folder(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        change: &crate::pending::FolderChange,
    ) -> Result<()> {
        use crate::pending::FolderChange;
        match change {
            FolderChange::Rename(to) => {
                if to == mailbox {
                    return Ok(());
                }
                // Subscriptions don't follow the name on every server: a
                // shown folder stays shown, a hidden one hidden.
                let subscribed = match self.session()?.lsub(Some(""), Some(mailbox)).await {
                    Ok(stream) => stream
                        .try_collect::<Vec<_>>()
                        .await
                        .unwrap_or_default()
                        .iter()
                        .any(|n| n.name() == mailbox),
                    Err(_) => false,
                };
                self.session()?.rename(mailbox, to).await?;
                if subscribed {
                    self.session()?.unsubscribe(mailbox).await.ok();
                    self.session()?.subscribe(to).await.ok();
                }
                Ok(())
            }
            FolderChange::Subscribe(true) => Ok(self.session()?.subscribe(mailbox).await?),
            FolderChange::Subscribe(false) => Ok(self.session()?.unsubscribe(mailbox).await?),
            FolderChange::Delete => self.delete_folder(store, account, mailbox).await,
        }
    }

    /// Deletes a folder and its subfolders, deepest first, after moving
    /// their mail to Trash.
    async fn delete_folder(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
    ) -> Result<()> {
        self.learn_roles(store, account)?;
        let names = self.list().await?;
        let Some(folder) = names.iter().find(|n| n.name() == mailbox) else {
            // Already gone.
            return Ok(());
        };
        let mut gone: Vec<(String, bool)> = vec![(
            mailbox.to_owned(),
            !folder.attributes().contains(&NameAttribute::NoSelect),
        )];
        if let Some(d) = folder.delimiter() {
            let prefix = format!("{mailbox}{d}");
            gone.extend(
                names
                    .iter()
                    .filter(|n| n.name().starts_with(&prefix))
                    .map(|n| {
                        (
                            n.name().to_owned(),
                            !n.attributes().contains(&NameAttribute::NoSelect),
                        )
                    }),
            );
        }
        // Never the inbox or a folder with a job, nor one holding them:
        // their mail would go, Trash itself first.
        let special: Vec<String> = [
            FolderRole::Sent,
            FolderRole::Archive,
            FolderRole::Drafts,
            FolderRole::Trash,
            FolderRole::Junk,
            FolderRole::Snoozed,
        ]
        .into_iter()
        .filter_map(|r| self.pick(&names, r))
        .collect();
        if gone
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("INBOX") || special.contains(n))
        {
            return Err(ImapError::Protected);
        }
        // Deepest first.
        gone.sort_by_key(|(n, _)| std::cmp::Reverse(n.len()));
        let trash = self.folder(FolderRole::Trash).await?;
        let (moves, uidplus) = (self.moves, self.uidplus);
        for (name, selectable) in &gone {
            if *selectable {
                let session = self.session()?;
                let selected = session.select(name).await?;
                if selected.exists > 0 {
                    if moves {
                        session.uid_mv("1:*", &trash).await?;
                    } else {
                        let uids: Vec<u32> = session.uid_search("ALL").await?.into_iter().collect();
                        session.uid_copy(uid_set(&uids), &trash).await?;
                        expunge_only(session, &uids, uidplus).await?;
                    }
                }
                session.close().await.ok();
            }
            self.session()?.unsubscribe(name).await.ok();
            self.session()?.delete(name).await?;
            lock(store).clear_mailbox(account, name)?;
        }
        Ok(())
    }

    /// How full the mailbox is (RFC 2087, its storage in bytes), when the
    /// server says.
    pub async fn quota(&mut self) -> Result<Option<(u64, u64)>> {
        if !self.quota {
            return Ok(None);
        }
        let (_, quotas) = self.session()?.get_quota_root("INBOX").await?;
        Ok(quotas
            .iter()
            .flat_map(|q| q.resources.iter())
            .find(|r| r.name == async_imap::types::QuotaResourceName::Storage)
            .filter(|r| r.limit > 0)
            .map(|r| (r.usage.saturating_mul(1024), r.limit.saturating_mul(1024))))
    }

    /// Moves messages of one folder to `target`, by its server name, and
    /// forgets them locally.
    pub async fn move_to(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        target: &str,
    ) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        let (moves, uidplus) = (self.moves, self.uidplus);
        self.select_checked(store, account, mailbox).await?;
        let session = self.session()?;
        let set = uids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        if moves {
            session.uid_mv(&set, target).await?;
        } else {
            session.uid_copy(&set, target).await?;
            expunge_only(session, uids, uidplus).await?;
        }
        lock(store).remove_messages(account, mailbox, uids)?;
        Ok(())
    }

    /// Puts messages away in Snoozed until `until` (Unix seconds), with
    /// the time as a keyword so the account's other devices know it. Mail
    /// already there just gets the new time.
    pub async fn snooze(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        until: i64,
    ) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        let target = self.folder(FolderRole::Snoozed).await?;
        self.select_checked(store, account, mailbox).await?;
        let session = self.session()?;
        let old = snooze_keywords(session, uids).await?;
        // A server without keywords keeps the time on this device only.
        if !old.is_empty() {
            if let Ok(stream) = session
                .uid_store(uid_set(uids), format!("-FLAGS.SILENT ({})", old.join(" ")))
                .await
            {
                let _: std::result::Result<Vec<_>, _> = stream.try_collect().await;
            }
        }
        if let Ok(stream) = session
            .uid_store(
                uid_set(uids),
                format!("+FLAGS.SILENT ({})", snooze_keyword(until)),
            )
            .await
        {
            let _: std::result::Result<Vec<_>, _> = stream.try_collect().await;
        }
        if mailbox == target {
            let store = lock(store);
            for uid in uids {
                store.set_hidden(account, mailbox, *uid, false)?;
            }
            return Ok(());
        }
        self.move_to(store, account, mailbox, uids, &target).await?;
        // So the Snoozed list shows them now, not at the next folder look.
        lock(store).set_folder_role(account, Folder::Snoozed, &target)?;
        self.sync_round(store, account, &target, Round::WHOLE, |_, _| {})
            .await?;
        Ok(())
    }

    /// Brings snoozed messages back to the inbox, unread, without their
    /// time.
    pub async fn wake(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        until: i64,
    ) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        self.select_checked(store, account, mailbox).await?;
        let session = self.session()?;
        let _: Vec<_> = session
            .uid_store(uid_set(uids), "-FLAGS.SILENT (\\Seen)")
            .await?
            .try_collect()
            .await?;
        // Every time keyword goes, in case another app snoozed it again.
        let mut keywords = snooze_keywords(session, uids).await?;
        keywords.push(snooze_keyword(until));
        keywords.sort();
        keywords.dedup();
        if let Ok(stream) = session
            .uid_store(
                uid_set(uids),
                format!("-FLAGS.SILENT ({})", keywords.join(" ")),
            )
            .await
        {
            let _: std::result::Result<Vec<_>, _> = stream.try_collect().await;
        }
        lock(store).forget_snoozes(account, mailbox, uids)?;
        self.move_to(store, account, mailbox, uids, "INBOX").await
    }

    /// Marks messages of one folder read or unread on the server.
    pub async fn set_seen(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        seen: bool,
    ) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        self.select_checked(store, account, mailbox).await?;
        let session = self.session()?;
        let set: Vec<String> = uids.iter().map(u32::to_string).collect();
        let op = if seen {
            "+FLAGS.SILENT (\\Seen)"
        } else {
            "-FLAGS.SILENT (\\Seen)"
        };
        let _: Vec<_> = session
            .uid_store(set.join(","), op)
            .await?
            .try_collect()
            .await?;
        Ok(())
    }

    /// Puts a label's keyword on messages of one folder, or takes it off.
    /// A folder that takes no new keywords (no `\*` in its
    /// PERMANENTFLAGS) keeps the account's labels on this device instead.
    pub async fn set_keyword(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        keyword: &str,
        add: bool,
    ) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        let selected = self.select_checked(store, account, mailbox).await?;
        if !keeps_keywords(&selected) {
            lock(store).set_labels_local(account)?;
            return Ok(());
        }
        let session = self.session()?;
        let op = format!("{}FLAGS.SILENT ({keyword})", if add { "+" } else { "-" });
        let _: Vec<_> = session
            .uid_store(uid_set(uids), op)
            .await?
            .try_collect()
            .await?;
        Ok(())
    }

    /// Tells the server's spam filter what the person said: `$Junk` on
    /// spam, `$NotJunk` on mail that isn't, each taking the other off. A
    /// folder that takes no new keywords is left as it is.
    pub async fn mark_junk(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        junk: bool,
    ) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        let selected = self.select_checked(store, account, mailbox).await?;
        if !keeps_keywords(&selected) {
            return Ok(());
        }
        let session = self.session()?;
        let (on, off) = if junk {
            ("$Junk", "$NotJunk")
        } else {
            ("$NotJunk", "$Junk")
        };
        for op in [
            format!("+FLAGS.SILENT ({on})"),
            format!("-FLAGS.SILENT ({off})"),
        ] {
            let _: Vec<_> = session
                .uid_store(uid_set(uids), op)
                .await?
                .try_collect()
                .await?;
        }
        Ok(())
    }

    /// Keeps a draft in the Drafts folder, made if the account has none.
    /// Returns the folder.
    pub async fn append_draft(&mut self, raw: &[u8]) -> Result<String> {
        let folder = self.folder(FolderRole::Drafts).await?;
        self.session()?
            .append(&folder, Some("(\\Seen \\Draft)"), None, raw)
            .await?;
        Ok(folder)
    }

    /// Deletes messages of one folder for good, without Trash, and forgets
    /// them locally: an earlier copy of a draft.
    pub async fn erase(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
    ) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        let uidplus = self.uidplus;
        self.select_checked(store, account, mailbox).await?;
        // A refusal must say so: forgotten here while kept there, the
        // message would come back at the next sync.
        expunge_only(self.session()?, uids, uidplus).await?;
        lock(store).remove_messages(account, mailbox, uids)?;
        Ok(())
    }

    /// The notes in the sync space's hidden folder, oldest first, each
    /// with its uid; none while the folder isn't there.
    pub async fn space_notes(&mut self) -> Result<Vec<(u32, crate::space::Note)>> {
        let names = self.list().await?;
        let Some(folder) = space_folder_in(&names) else {
            return Ok(Vec::new());
        };
        let session = self.session()?;
        let mailbox = session.examine(&folder).await?;
        if mailbox.exists == 0 {
            return Ok(Vec::new());
        }
        // Notes are small: one that says it is big is not ours, and all of
        // them together have a budget whatever their sizes claim (the
        // newest first, as the space is the newest note).
        let sizes: Vec<Fetch> = session
            .fetch("1:*", "(UID RFC822.SIZE)")
            .await?
            .try_collect()
            .await?;
        let wanted = space_notes_within(
            sizes
                .iter()
                .filter_map(|f| Some((f.uid?, f.size?)))
                .collect(),
        );
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let _cap = self.limits.cap(SPACE_NOTES_BUDGET, RESPONSE_BUDGET);
        let session = self.session()?;
        let fetches: Vec<Fetch> = session
            .uid_fetch(uid_set(&wanted), "(UID BODY.PEEK[])")
            .await?
            .try_collect()
            .await?;
        let mut notes: Vec<(u32, crate::space::Note)> = fetches
            .iter()
            .filter_map(|f| {
                let note = crate::space::Note::from_message(f.body()?)?;
                Some((f.uid?, note))
            })
            .collect();
        notes.sort_by_key(|(uid, _)| *uid);
        Ok(notes)
    }

    /// Adds a note to the sync space's hidden folder, made when missing.
    pub async fn space_put(&mut self, raw: &[u8]) -> Result<()> {
        let names = self.list().await?;
        let session = self.session()?;
        let folder = match space_folder_in(&names) {
            Some(f) => f,
            None => {
                let f = new_folder_name(&names, crate::space::FOLDER);
                session.create(&f).await?;
                f
            }
        };
        session.append(&folder, Some("(\\Seen)"), None, raw).await?;
        Ok(())
    }

    /// Deletes notes of the sync space's folder for good.
    pub async fn space_remove(&mut self, uids: &[u32]) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        let uidplus = self.uidplus;
        let names = self.list().await?;
        let Some(folder) = space_folder_in(&names) else {
            return Ok(());
        };
        let session = self.session()?;
        session.select(&folder).await?;
        expunge_only(session, uids, uidplus).await
    }

    /// Puts a whole message in one of the account's folders, as read: an
    /// email file imported by the person.
    pub async fn append_to(&mut self, folder: &str, raw: &[u8]) -> Result<()> {
        self.session()?
            .append(folder, Some("(\\Seen)"), None, raw)
            .await?;
        Ok(())
    }

    /// The largest message the server takes in APPEND, when it says
    /// (RFC 7889 APPENDLIMIT).
    pub fn append_limit(&self) -> Option<u64> {
        self.append_limit
    }

    /// Puts a message in `folder` with its flags and, when known, the time
    /// it arrived (`at`, Unix seconds): a message imported from a file.
    pub async fn append_message(
        &mut self,
        folder: &str,
        raw: &[u8],
        flags: Flags,
        at: Option<i64>,
    ) -> Result<()> {
        let mut marks = Vec::new();
        if flags.seen {
            marks.push("\\Seen");
        }
        if flags.flagged {
            marks.push("\\Flagged");
        }
        if flags.answered {
            marks.push("\\Answered");
        }
        let marks = format!("({})", marks.join(" "));
        let date = at.map(|t| format!("\"{}\"", crate::mbox::imap_date_time(t)));
        self.session()?
            .append(folder, Some(&marks), date.as_deref(), raw)
            .await?;
        Ok(())
    }

    /// The Message-IDs of a folder's messages, without angle brackets,
    /// read by UID in pages so a large folder never comes in one answer
    /// and a message expunged meanwhile shifts nothing.
    pub async fn message_ids(&mut self, folder: &str) -> Result<HashSet<String>> {
        const PAGE: usize = 2_000;
        let session = self.session()?;
        session.examine(folder).await?;
        let mut uids: Vec<u32> = session.uid_search("ALL").await?.into_iter().collect();
        uids.sort_unstable();
        let mut ids = HashSet::new();
        for page in uids.chunks(PAGE) {
            let fetches: Vec<Fetch> = session
                .uid_fetch(uid_set(page), "(UID BODY.PEEK[HEADER.FIELDS (MESSAGE-ID)])")
                .await?
                .try_collect()
                .await?;
            for f in &fetches {
                let header = f.header().or_else(|| f.body()).unwrap_or_default();
                if let Some(id) = crate::mbox::header_value(header, "Message-ID") {
                    let id = bare_message_id(&id);
                    if !id.is_empty() {
                        ids.insert(id);
                    }
                }
            }
        }
        Ok(ids)
    }

    /// Whole messages of one folder, for an export: each uid with its
    /// bytes, [`Whole::TooLarge`] past [`crate::guard::MESSAGE_MAX`], or
    /// [`Whole::Missing`] when the server has no body for it. Fetched a
    /// few at a time. The uids are the ones stored here: when the folder's
    /// UIDVALIDITY is no longer the stored one they name other messages,
    /// and nothing is fetched ([`ImapError::Renumbered`]).
    pub async fn raw_many(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        folder: &str,
        uids: &[u32],
    ) -> Result<Vec<(u32, Whole)>> {
        /// What one fetch may bring back.
        const BATCH_BYTES: u64 = 32 * 1024 * 1024;
        /// Most messages in one fetch.
        const BATCH_COUNT: usize = 200;
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let session = self.session()?;
        let selected = session.examine(folder).await?;
        let now = selected.uid_validity.ok_or(ImapError::NoUidValidity)?;
        let stored = lock(store).mailbox_state(account, folder)?;
        if stored.is_none_or(|s| s.uid_validity != now) {
            return Err(ImapError::Renumbered);
        }
        let sizes: Vec<Fetch> = session
            .uid_fetch(uid_set(uids), "(UID RFC822.SIZE)")
            .await?
            .try_collect()
            .await?;
        let size: HashMap<u32, u64> = sizes
            .iter()
            .filter_map(|f| Some((f.uid?, u64::from(f.size?))))
            .collect();
        let max = crate::guard::MESSAGE_MAX as u64;
        let mut out: HashMap<u32, Vec<u8>> = HashMap::new();
        let wanted: Vec<(u32, u64)> = uids
            .iter()
            .filter_map(|u| size.get(u).filter(|&&n| n <= max).map(|&n| (*u, n)))
            .collect();
        let mut batch: Vec<u32> = Vec::new();
        let mut bytes = 0u64;
        let mut i = 0;
        while i < wanted.len() || !batch.is_empty() {
            // A message joins the batch only if the batch still has room
            // for it; one alone always goes.
            if let Some(&(uid, n)) = wanted.get(i) {
                if batch.is_empty() || (bytes + n <= BATCH_BYTES && batch.len() < BATCH_COUNT) {
                    batch.push(uid);
                    bytes += n;
                    i += 1;
                    continue;
                }
            }
            let fetches: Vec<Fetch> = self
                .session()?
                .uid_fetch(uid_set(&batch), "(UID BODY.PEEK[])")
                .await?
                .try_collect()
                .await?;
            for f in &fetches {
                if let (Some(uid), Some(body)) = (f.uid, f.body()) {
                    if body.len() as u64 <= max {
                        out.insert(uid, body.to_vec());
                    }
                }
            }
            batch.clear();
            bytes = 0;
        }
        Ok(uids
            .iter()
            .map(|u| {
                let whole = match out.remove(u) {
                    Some(raw) => Whole::Raw(raw),
                    None if size.get(u).is_some_and(|&n| n > max) => Whole::TooLarge,
                    None => Whole::Missing,
                };
                (*u, whole)
            })
            .collect())
    }

    /// Files a sent message, already marked as read. Returns the folder.
    pub async fn append_sent(&mut self, raw: &[u8]) -> Result<String> {
        let folder = self.folder(FolderRole::Sent).await?;
        self.session()?
            .append(&folder, Some("(\\Seen)"), None, raw)
            .await?;
        Ok(folder)
    }

    /// The Sent folder when it holds a message with this Message-ID
    /// (angle brackets or not), else None.
    pub async fn sent_has(&mut self, message_id: &str) -> Result<Option<String>> {
        let id: String = message_id
            .trim()
            .trim_start_matches('<')
            .trim_end_matches('>')
            .chars()
            .filter(|c| !matches!(c, '"' | '\\' | '\r' | '\n'))
            .collect();
        if id.is_empty() {
            return Ok(None);
        }
        let folder = self.folder(FolderRole::Sent).await?;
        let session = self.session()?;
        session.examine(&folder).await?;
        let found = session
            .uid_search(format!("HEADER Message-ID \"{id}\""))
            .await?;
        Ok((!found.is_empty()).then_some(folder))
    }
}

/// Folders with a job, found by their RFC 6154 marker or a usual name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FolderRole {
    Sent,
    Archive,
    Trash,
    Drafts,
    /// Mail put away until a time (`\Snoozed`, as Fastmail marks it).
    Snoozed,
    /// Spam (`\Junk`), for Report spam. Never made when missing.
    Junk,
}

impl FolderRole {
    /// The jobs the person can give a folder of their choice, when the
    /// server's marks and the usual names got it wrong.
    pub const CHOOSABLE: [FolderRole; 5] = [
        FolderRole::Sent,
        FolderRole::Drafts,
        FolderRole::Trash,
        FolderRole::Junk,
        FolderRole::Archive,
    ];

    /// How settings name it.
    pub fn tag(self) -> &'static str {
        match self {
            FolderRole::Sent => "sent",
            FolderRole::Archive => "archive",
            FolderRole::Trash => "trash",
            FolderRole::Drafts => "drafts",
            FolderRole::Snoozed => "snoozed",
            FolderRole::Junk => "junk",
        }
    }

    pub fn from_tag(tag: &str) -> Option<Self> {
        [
            FolderRole::Sent,
            FolderRole::Archive,
            FolderRole::Trash,
            FolderRole::Drafts,
            FolderRole::Snoozed,
            FolderRole::Junk,
        ]
        .into_iter()
        .find(|r| r.tag() == tag)
    }

    fn markers(self) -> (NameAttribute<'static>, &'static [&'static str]) {
        match self {
            FolderRole::Sent => (
                NameAttribute::Sent,
                &[
                    "Sent",
                    "Sent Items",
                    "Sent Messages",
                    "INBOX.Sent",
                    "Posta inviata",
                ],
            ),
            FolderRole::Archive => (
                NameAttribute::Archive,
                &["Archive", "Archives", "INBOX.Archive", "Archivio"],
            ),
            FolderRole::Drafts => (
                NameAttribute::Drafts,
                &["Drafts", "Draft", "INBOX.Drafts", "Bozze"],
            ),
            FolderRole::Trash => (
                NameAttribute::Trash,
                &[
                    "Trash",
                    "Deleted Items",
                    "Deleted Messages",
                    "INBOX.Trash",
                    "Cestino",
                ],
            ),
            FolderRole::Snoozed => (
                NameAttribute::Extension(Cow::Borrowed("\\Snoozed")),
                &["Snoozed", "INBOX.Snoozed"],
            ),
            FolderRole::Junk => (
                NameAttribute::Junk,
                &[
                    "Junk",
                    "Spam",
                    "Junk E-mail",
                    "INBOX.Junk",
                    "INBOX.Spam",
                    "Posta indesiderata",
                ],
            ),
        }
    }
}

/// How much of a folder one sync round does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Round {
    /// New messages to download at most.
    pub limit: usize,
    /// Whether to refresh the flags of messages already here.
    pub flags: bool,
}

impl Round {
    /// Everything at once.
    pub const WHOLE: Round = Round {
        limit: usize::MAX,
        flags: true,
    };
}

/// A folder as LIST names it.
#[derive(Debug, Clone)]
pub(crate) struct Listed {
    pub(crate) name: String,
    pub(crate) delimiter: Option<String>,
    pub(crate) selectable: bool,
    pub(crate) subscribed: bool,
}

/// Folders with a job the app already shows, or that hold no mail of
/// their own: they stay out of the account's folder list.
fn is_special(a: &NameAttribute<'_>) -> bool {
    matches!(
        a,
        NameAttribute::All
            | NameAttribute::Archive
            | NameAttribute::Drafts
            | NameAttribute::Flagged
            | NameAttribute::Junk
            | NameAttribute::Sent
            | NameAttribute::Trash
    )
}

/// What people read for a folder: its whole path, decoded, without a
/// leading INBOX on servers that keep everything under it.
fn shown_name(n: &async_imap::types::Name) -> String {
    let name = n.name();
    let shown = match n.delimiter() {
        Some(d) if !d.is_empty() && inside_inbox(name) => {
            crate::guard::strip_prefix_ci(name, "INBOX")
                .and_then(|rest| rest.strip_prefix(d))
                .unwrap_or(name)
        }
        _ => name,
    };
    utf7_decode(shown)
}

/// Usual names of the spam folder, for servers that don't mark it.
const JUNK: &[&str] = &["Junk", "Spam", "Junk E-mail", "Posta indesiderata"];

/// The account's own folders in tree order: not the inbox, not the ones
/// in `skip`, not spam. Servers that keep everything under INBOX
/// ("INBOX.Clients") show it as a top folder; a parent the server doesn't
/// list is added, as a folder that only holds others.
pub(crate) fn own_folders(listed: &[Listed], skip: &HashSet<String>) -> Vec<crate::AccountFolder> {
    let mut by_path: std::collections::BTreeMap<Vec<String>, crate::AccountFolder> =
        Default::default();
    for l in listed {
        if l.name.eq_ignore_ascii_case("INBOX") || skip.contains(&l.name) {
            continue;
        }
        let mut parts: Vec<&str> = match &l.delimiter {
            Some(d) if !d.is_empty() => l.name.split(d.as_str()).collect(),
            _ => vec![l.name.as_str()],
        };
        if parts.len() > 1 && parts[0].eq_ignore_ascii_case("INBOX") {
            parts.remove(0);
        }
        if parts.len() == 1 && JUNK.iter().any(|j| j.eq_ignore_ascii_case(parts[0])) {
            continue;
        }
        let key =
            |n: usize| -> Vec<String> { parts[..n].iter().map(|p| p.to_lowercase()).collect() };
        for depth in 1..parts.len() {
            let prefix = parts[..depth].join(l.delimiter.as_deref().unwrap_or_default());
            by_path.entry(key(depth)).or_insert(crate::AccountFolder {
                mailbox: prefix,
                name: utf7_decode(parts[depth - 1]),
                depth: depth as u32 - 1,
                selectable: false,
                unread: 0,
                total: 0,
                subscribed: true,
                delimiter: l.delimiter.clone().unwrap_or_default(),
            });
        }
        by_path.insert(
            key(parts.len()),
            crate::AccountFolder {
                mailbox: l.name.clone(),
                name: utf7_decode(parts[parts.len() - 1]),
                depth: parts.len() as u32 - 1,
                selectable: l.selectable,
                unread: 0,
                total: 0,
                subscribed: l.subscribed,
                delimiter: l.delimiter.clone().unwrap_or_default(),
            },
        );
    }
    by_path.into_values().collect()
}

/// The folder for a role among the account's folders: the one marked for
/// it (RFC 6154), else one with a usual name.
/// Where a new folder goes: under INBOX on servers that keep every
/// folder there ("INBOX.Snoozed"), else at the top.
/// A folder name as IMAP writes it (RFC 3501, modified UTF-7): "Città"
/// is "Citt&AOA-".
pub fn utf7_encode(name: &str) -> String {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD_NO_PAD;
    let mut out = String::new();
    let mut run: Vec<u16> = Vec::new();
    let flush = |run: &mut Vec<u16>, out: &mut String| {
        if run.is_empty() {
            return;
        }
        let bytes: Vec<u8> = run.iter().flat_map(|u| u.to_be_bytes()).collect();
        out.push('&');
        out.push_str(&b64.encode(bytes).replace('/', ","));
        out.push('-');
        run.clear();
    };
    for c in name.chars() {
        if (' '..='~').contains(&c) {
            flush(&mut run, &mut out);
            out.push(c);
            if c == '&' {
                out.push('-');
            }
        } else {
            let mut buf = [0u16; 2];
            run.extend_from_slice(c.encode_utf16(&mut buf));
        }
    }
    flush(&mut run, &mut out);
    out
}

/// A folder name from IMAP's modified UTF-7, as people read it; left as
/// it is when it isn't valid.
pub fn utf7_decode(name: &str) -> String {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD_NO_PAD;
    let mut out = String::new();
    let mut rest = name;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('-') else {
            return name.to_owned();
        };
        let chunk = &after[..end];
        if chunk.is_empty() {
            out.push('&');
        } else {
            let Ok(bytes) = b64.decode(chunk.replace(',', "/")) else {
                return name.to_owned();
            };
            if bytes.len() % 2 != 0 {
                return name.to_owned();
            }
            let units: Vec<u16> = bytes
                .chunks(2)
                .map(|p| u16::from_be_bytes([p[0], p[1]]))
                .collect();
            match String::from_utf16(&units) {
                Ok(s) => out.push_str(&s),
                Err(_) => return name.to_owned(),
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// The sync space's folder among `names`: at the top, or under INBOX on
/// servers that keep every folder there (Aruba, many cPanel hosts).
fn space_folder_in(names: &[async_imap::types::Name]) -> Option<String> {
    names
        .iter()
        .map(|n| n.name())
        .find(|name| is_space_folder(name))
        .map(str::to_owned)
}

/// "Piuma Sync", or "INBOX.Piuma Sync" and the like.
pub(crate) fn is_space_folder(name: &str) -> bool {
    let f = crate::space::FOLDER;
    name == f
        || (name.len() == 6 + f.len()
            && name.is_char_boundary(5)
            && name[..5].eq_ignore_ascii_case("INBOX")
            && name.ends_with(f))
}

/// "INBOX.Work" and the like: a name under INBOX, as the server sent it
/// (raw UTF-8 from some), compared without cutting a character.
pub(crate) fn inside_inbox(name: &str) -> bool {
    name.len() > 6 && crate::guard::strip_prefix_ci(name, "INBOX").is_some()
}

fn new_folder_name(names: &[async_imap::types::Name], base: &str) -> String {
    let under_inbox = |n: &&async_imap::types::Name| {
        let name = n.name();
        inside_inbox(name) && n.delimiter().is_some()
    };
    let others: Vec<_> = names
        .iter()
        .filter(|n| !n.name().eq_ignore_ascii_case("INBOX"))
        .collect();
    match others.first() {
        Some(first) if others.iter().all(under_inbox) => {
            format!("INBOX{}{base}", first.delimiter().unwrap_or("."))
        }
        _ => base.to_owned(),
    }
}

fn pick_folder(names: &[async_imap::types::Name], role: FolderRole) -> Option<String> {
    let listed: Vec<(&str, &[NameAttribute<'_>])> =
        names.iter().map(|n| (n.name(), n.attributes())).collect();
    pick_named(&listed, role)
}

/// [`pick_folder`] on names and their attributes.
fn pick_named(names: &[(&str, &[NameAttribute<'_>])], role: FolderRole) -> Option<String> {
    let (attribute, usual) = role.markers();
    if let Some((name, _)) = names.iter().find(|(_, a)| a.contains(&attribute)) {
        return Some((*name).to_owned());
    }
    usual.iter().find_map(|usual| {
        names
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(usual))
            .map(|(name, _)| (*name).to_owned())
    })
}

/// What one sync changed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SyncReport {
    pub added: usize,
    /// What landed since the last sync, for notifications. Empty on the
    /// first download of a folder, which is history rather than news.
    pub arrived: Vec<Arrival>,
    pub removed: usize,
    pub flags_changed: usize,
    /// The server renumbered the folder, so the cache was rebuilt.
    pub reset: bool,
    /// Messages still to download after a round that stopped at its limit.
    pub more: usize,
    /// Inbox mail found to be newsletters once its list headers were read.
    pub filed: usize,
    /// Bodies fetched for the Vault's cards.
    pub carded: usize,
    /// Messages found to carry files, for the Attachments board.
    pub listed: usize,
}

impl SyncReport {
    pub fn changed(&self) -> bool {
        self.added + self.removed + self.flags_changed + self.filed + self.carded + self.listed > 0
            || self.reset
    }
}

/// Checks that the settings work: connects, logs in and logs out.
pub async fn check_login(cfg: &ImapConfig) -> Result<()> {
    Connection::open(cfg).await?.logout().await
}

/// Events the watcher reports to the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchEvent {
    Progress {
        account: AccountId,
        done: usize,
        total: usize,
    },
    Synced {
        account: AccountId,
        report: SyncReport,
    },
    /// The connection failed; the watcher retries on its own.
    Offline { account: AccountId, reason: String },
    /// Changes made on this device that the server kept refusing were
    /// given up: the messages are back as the server has them.
    Dropped { account: AccountId, changes: usize },
}

/// Keeps `mailbox` of one account in sync forever: sync, wait for a change
/// with IDLE (or poll), sync again. Reconnects with a growing pause after
/// errors (see [`crate::backoff`]). Wrong credentials, or a certificate
/// that isn't trusted, end the loop.
pub async fn watch(
    cfg: ImapConfig,
    store: Arc<Mutex<Store>>,
    account: AccountId,
    mailbox: String,
    events: impl Fn(WatchEvent),
) -> Result<()> {
    watch_timed(cfg, store, account, mailbox, events, Timing::default()).await
}

/// [`watch`] with other deadlines and waits, for tests.
#[doc(hidden)]
pub async fn watch_timed(
    cfg: ImapConfig,
    store: Arc<Mutex<Store>>,
    account: AccountId,
    mailbox: String,
    events: impl Fn(WatchEvent),
    timing: Timing,
) -> Result<()> {
    let mut backoff = crate::backoff::Backoff::new(timing.retry_first);
    // Whether the server answered this time: then the waits may grow past
    // the minute meant for a server that can't be reached.
    let mut answered;
    // Whether this connection synced before it failed: see the pause below.
    let mut synced;
    loop {
        answered = false;
        synced = false;
        let session = async {
            let mut conn = Connection::open_timed(&cfg, timing).await?;
            answered = true;
            let mut folders_synced: Option<std::time::Instant> = None;
            // A big mailbox comes down in rounds, the inbox first: each
            // round also takes the newest mail, and only the first one
            // after a quiet spell refreshes flags. `filled` counts what
            // earlier rounds of this download brought, for the progress.
            let (mut inbox_more, mut folders_more, mut filled) = (0, 0, 0);
            // A download that was under way before this connection (the
            // app restarted, the network came back) goes on counting
            // from what is already here, so the total stays put.
            let had = lock(&store).uids(account, &mailbox)?.len();
            let mut first = true;
            let dropped = |changes: usize| {
                if changes > 0 {
                    events(WatchEvent::Dropped { account, changes });
                }
            };
            loop {
                dropped(crate::pending::send(&mut conn, &store, account).await?);
                let flags = inbox_more == 0;
                let mut report = conn
                    .sync_round(
                        &store,
                        account,
                        &mailbox,
                        Round {
                            limit: ROUND,
                            flags,
                        },
                        |done, total| {
                            let base = if first && total > ROUND { had } else { filled };
                            events(WatchEvent::Progress {
                                account,
                                done: base + done,
                                total: base + total,
                            })
                        },
                    )
                    .await?;
                if crate::blocked::after_sync(&store, account, &mut report)? {
                    dropped(crate::pending::send(&mut conn, &store, account).await?);
                }
                inbox_more = report.more;
                let base = if first && inbox_more > 0 { had } else { filled };
                first = false;
                filled = if inbox_more > 0 {
                    base + report.added
                } else {
                    0
                };
                events(WatchEvent::Synced { account, report });
                synced = true;
                if inbox_more > 0 {
                    events(WatchEvent::Progress {
                        account,
                        done: filled,
                        total: filled + inbox_more,
                    });
                }
                // The other folders change mostly through this app, so a
                // look every few minutes keeps them close enough.
                if folders_more > 0 || folders_synced.is_none_or(|t| t.elapsed() >= FOLDERS_EVERY) {
                    let round = Round {
                        limit: ROUND,
                        flags: folders_more == 0,
                    };
                    folders_more = conn.sync_folders_round(&store, account, round).await?;
                    folders_synced = Some(std::time::Instant::now());
                    // IDLE watches the selected folder. Mail that came in
                    // during the other folders' round is synced first.
                    if conn.reselect(&mailbox).await? {
                        continue;
                    }
                }
                // A whole round went through: the next failure is a new
                // one, with a short wait.
                backoff.reset();
                if inbox_more + folders_more > 0 {
                    continue;
                }
                let started = std::time::Instant::now();
                // Snoozed mail comes back, mail sent later goes, and a
                // change the server refused is tried again, on time, mail
                // or no mail.
                let wake = lock(&store)
                    .next_due(account, crate::pending::now())?
                    .map(|at| Duration::from_secs((at - crate::pending::now()).max(1) as u64));
                let wait = IDLE_RENEW
                    .min(FOLDERS_EVERY)
                    .min(wake.unwrap_or(IDLE_RENEW));
                while !conn.wait_for_change(wait).await? {
                    if started.elapsed() >= FOLDERS_EVERY.min(wait) {
                        break;
                    }
                }
            }
        };
        // A new network: start over on it right away, quietly.
        let result: Result<()> = tokio::select! {
            result = session => result,
            () = crate::network::wait() => {
                backoff.reset();
                continue;
            }
        };
        let pause = match result {
            Err(ImapError::Auth) => return Err(ImapError::Auth),
            // A certificate other than the one trusted is never retried
            // quietly: the person has to look at it.
            Err(e @ ImapError::Certificate(_)) => return Err(e),
            // A connection that worked and then dropped (the app back from
            // the background, a router that forgot it) says nothing yet:
            // only the next try, failing too, means offline. Otherwise
            // "You're offline" shows for the seconds it takes to reconnect.
            // The waits still grow as for any failure: a server that fails
            // the same way after every inbox sync (a folder it refuses) is
            // not logged into every minute.
            Err(e) if synced => backoff.fail(retry_cap(answered, &e)),
            Err(e) => {
                events(WatchEvent::Offline {
                    account,
                    reason: e.to_string(),
                });
                backoff.fail(retry_cap(answered, &e))
            }
            Ok(()) => backoff.fail(crate::backoff::OFFLINE_MOST),
        };
        tokio::select! {
            () = tokio::time::sleep(pause) => {}
            () = crate::network::wait() => backoff.reset(),
        }
    }
}

/// How long the waits may grow after `e`: short while the server can't be
/// reached, long once it answered and still failed (it would only fail
/// again, and a server asked too often throttles or bans the account).
fn retry_cap(answered: bool, e: &ImapError) -> Duration {
    // Busy at the login is the server asking for room.
    if matches!(e, ImapError::Throttled(_)) || (answered && !e.is_offline()) {
        crate::backoff::ANSWERED_MOST
    } else {
        crate::backoff::OFFLINE_MOST
    }
}

/// Sends `UID SEARCH` and reads its answer itself: async-imap's own
/// `uid_search` takes a refusal (`NO [BADCHARSET]`) for an empty answer.
/// The inner error is the server's refusal.
async fn uid_search(
    session: &mut Session,
    criteria: &str,
) -> Result<std::result::Result<Vec<u32>, String>> {
    use async_imap::imap_proto::{MailboxDatum, Response, Status};
    let tag = session
        .run_command(format!("UID SEARCH {criteria}"))
        .await?;
    let mut uids = Vec::new();
    loop {
        let response = session
            .read_response()
            .await
            .map_err(async_imap::error::Error::Io)?
            .ok_or(async_imap::error::Error::ConnectionLost)?;
        match response.parsed() {
            Response::MailboxData(MailboxDatum::Search(found)) => uids.extend_from_slice(found),
            Response::Done {
                tag: done,
                status,
                outcome,
            } if *done == tag => {
                return Ok(match status {
                    Status::Ok => Ok(uids),
                    _ => Err(format!(
                        "{status:?} {:?} {:?}",
                        outcome.code, outcome.information
                    )),
                });
            }
            Response::Data {
                status: Status::Bye,
                ..
            } => return Err(async_imap::error::Error::ConnectionLost.into()),
            // News about the folder meanwhile: the next sync reads it.
            _ => {}
        }
    }
}

/// What [`Connection::search_folder`] found in one folder.
#[derive(Debug, Default)]
pub struct FolderFound {
    /// Newest first, all on this device now.
    pub uids: Vec<u32>,
    /// The answer may be partial: text cut to ASCII, or the folder was
    /// renumbered since the last sync.
    pub partial: bool,
    /// The server refuses UTF-8 and the text has no ASCII to ask for
    /// instead ("日本"): it wasn't asked at all.
    pub text_refused: bool,
}

/// Which messages [`Connection::empty`] may delete.
pub enum EmptyLimit {
    /// Those numbered below this UIDNEXT, read with the count; every one
    /// when the server gave none.
    Below(Option<u32>),
    /// Only these: the messages here, when the server couldn't be counted.
    Only(HashSet<u32>),
}

impl EmptyLimit {
    fn allows(&self, uid: u32) -> bool {
        match self {
            EmptyLimit::Below(below) => below.is_none_or(|b| uid < b),
            EmptyLimit::Only(uids) => uids.contains(&uid),
        }
    }
}

fn lock(store: &Mutex<Store>) -> std::sync::MutexGuard<'_, Store> {
    store.lock().unwrap_or_else(|e| e.into_inner())
}

async fn greeting<T>(client: &mut async_imap::Client<T>) -> Result<()>
where
    T: AsyncRead + AsyncWrite + Unpin + Send + fmt::Debug,
{
    client
        .read_response()
        .await
        .map_err(async_imap::error::Error::Io)?
        .ok_or(async_imap::error::Error::ConnectionLost)?;
    Ok(())
}

async fn tls<T>(host: &str, pins: &[Pin], stream: T) -> Result<tokio_rustls::client::TlsStream<T>>
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    crate::tls::connect(host, pins, stream)
        .await
        .map_err(|f| match f {
            crate::tls::Failure::Certificate(r) => ImapError::Certificate(r),
            crate::tls::Failure::Stalled => ImapError::TimedOut,
            crate::tls::Failure::Other(e) => ImapError::Tls(e),
        })
}

type Client = async_imap::Client<Box<dyn Io>>;

/// Logs in with the password, or authenticates with an OAuth token. A
/// refused token gets one new one and one more try on the same
/// connection; a second refusal is [`ImapError::Auth`], never a loop.
async fn sign_in(client: Client, cfg: &ImapConfig) -> Result<Session> {
    cfg.login
        .may_send_to(&cfg.host, cfg.security != Security::None)
        .map_err(ImapError::Tls)?;
    let (mechanism, token) = match cfg.login.credential().await.map_err(token_error)? {
        Credential::Password(password) => {
            return client
                .login(&cfg.username, password.as_str())
                .await
                .map_err(|(e, _)| classify_login(e));
        }
        Credential::Token { mechanism, token } => (mechanism, token),
    };
    let (e, client) = match authenticate(client, cfg, mechanism, &token).await {
        Ok(session) => return Ok(session),
        Err(failed) => failed,
    };
    let first = classify_token(e);
    if !matches!(first, ImapError::Auth) {
        return Err(first);
    }
    let Some(renewed) = cfg.login.renew().await else {
        return Err(first);
    };
    let Credential::Token { mechanism, token } = renewed.map_err(token_error)? else {
        return Err(first);
    };
    authenticate(client, cfg, mechanism, &token)
        .await
        .map_err(|(e, _)| classify_token(e))
}

// async-imap gives the client back with its error, as `login` does.
#[allow(clippy::result_large_err)]
async fn authenticate(
    client: Client,
    cfg: &ImapConfig,
    mechanism: Mechanism,
    token: &str,
) -> std::result::Result<Session, (async_imap::error::Error, Client)> {
    let sasl = ImapSasl {
        mechanism,
        initial: sasl_initial(mechanism, &cfg.username, token, &cfg.host, cfg.port),
        sent: false,
    };
    client.authenticate(sasl_name(mechanism), sasl).await
}

/// A provider that refuses to give a token: for good means signing in
/// again, a provider out of reach means trying later.
pub(crate) fn token_error(e: TokenError) -> ImapError {
    match e {
        TokenError::Rejected(_) => ImapError::Auth,
        TokenError::Offline(why) => ImapError::TokenUnavailable(why),
    }
}

/// A `NO` to AUTHENTICATE with a token: the token was refused, unless
/// the server says it is busy. Servers word it in many ways
/// ("AUTHENTICATE failed.", "[AUTHENTICATIONFAILED] Invalid credentials").
fn classify_token(e: async_imap::error::Error) -> ImapError {
    match e {
        async_imap::error::Error::No(text) => {
            let lowered = text.to_ascii_lowercase();
            if LOGIN_BUSY.iter().any(|w| lowered.contains(w))
                && !LOGIN_DENIED.iter().any(|w| lowered.contains(w))
            {
                ImapError::Throttled(text)
            } else {
                ImapError::Auth
            }
        }
        async_imap::error::Error::Bad(_) => ImapError::Auth,
        e => ImapError::Protocol(e),
    }
}

/// Connects to the first of the host's addresses that answers, each given
/// `each` to do so: one address that drops packets (an IPv6 route that
/// goes nowhere) doesn't hold up the others.
async fn connect(host: &str, port: u16, each: Duration) -> Result<TcpStream> {
    let failed = |source| ImapError::Connect {
        host: host.to_owned(),
        source,
    };
    let no_answer = || std::io::Error::new(std::io::ErrorKind::TimedOut, "no answer");
    let addresses: Vec<std::net::SocketAddr> =
        tokio::time::timeout(each, tokio::net::lookup_host((host, port)))
            .await
            .map_err(|_| failed(no_answer()))?
            .map_err(failed)?
            .collect();
    let mut last = std::io::Error::new(std::io::ErrorKind::NotFound, "no address");
    for address in addresses {
        match tokio::time::timeout(each, TcpStream::connect(address)).await {
            Ok(Ok(tcp)) => return Ok(tcp),
            Ok(Err(e)) => last = e,
            Err(_) => last = no_answer(),
        }
    }
    Err(failed(last))
}

/// Words that say the login failed because the credentials are wrong, the
/// only `NO` that may end the account for good.
const LOGIN_DENIED: &[&str] = &[
    "authenticationfailed",
    "authentication failed",
    "authentication failure",
    "authentication error",
    "invalid credentials",
    "invalid username or password",
    "invalid user or password",
    "wrong password",
    "bad password",
    "incorrect password",
    "no such user",
    "user not found",
    "unknown user",
];

/// Words that say the server will take the login again later: throttling,
/// maintenance, or plain busyness.
const LOGIN_BUSY: &[&str] = &[
    "throttl",
    "rate limit",
    "too many",
    "try again",
    "try later",
    "temporar",
    "maintenance",
    "unavailable",
    "overload",
    "busy",
];

/// A `NO` to LOGIN is either a final refusal of the credentials or a
/// temporary one: only the first one ends the account, the other keeps the
/// watcher alive to try again.
fn classify_login(e: async_imap::error::Error) -> ImapError {
    let async_imap::error::Error::No(text) = e else {
        return ImapError::Protocol(e);
    };
    let lowered = text.to_ascii_lowercase();
    if LOGIN_DENIED.iter().any(|w| lowered.contains(w)) {
        ImapError::Auth
    } else if LOGIN_BUSY.iter().any(|w| lowered.contains(w)) {
        ImapError::Throttled(text)
    } else {
        ImapError::Protocol(async_imap::error::Error::No(text))
    }
}

/// APPENDLIMIT=n among the capabilities (RFC 7889); None when the server
/// names no limit.
fn append_limit(caps: &async_imap::types::Capabilities) -> Option<u64> {
    caps.iter().find_map(|c| match c {
        async_imap::types::Capability::Atom(a) => a
            .strip_prefix("APPENDLIMIT=")
            .or_else(|| a.strip_prefix("appendlimit="))
            .and_then(|n| n.parse().ok()),
        _ => None,
    })
}

/// A Message-ID as it is compared: no angle brackets, no spaces around.
pub fn bare_message_id(id: &str) -> String {
    id.trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim()
        .to_owned()
}

/// Deletes `uids` of the selected folder for good: `\Deleted`, then
/// `UID EXPUNGE`. Without UIDPLUS only a plain EXPUNGE is there, which
/// would also remove what another app marked `\Deleted` and meant to
/// keep a while: those lose the mark for the moment and get it back.
async fn expunge_only(session: &mut Session, uids: &[u32], uidplus: bool) -> Result<()> {
    if uids.is_empty() {
        return Ok(());
    }
    let set = uid_set(uids);
    store_checked(session, &set, "+FLAGS.SILENT (\\Deleted)").await?;
    if uidplus {
        let _: Vec<_> = session.uid_expunge(&set).await?.try_collect().await?;
        return Ok(());
    }
    let ours: HashSet<u32> = uids.iter().copied().collect();
    let mut others: Vec<u32> = session
        .uid_search("DELETED")
        .await?
        .into_iter()
        .filter(|u| !ours.contains(u))
        .collect();
    others.sort_unstable();
    if !others.is_empty() {
        store_checked(session, &uid_set(&others), "-FLAGS.SILENT (\\Deleted)").await?;
    }
    let expunged: std::result::Result<Vec<_>, _> = session.expunge().await?.try_collect().await;
    if !others.is_empty() {
        store_checked(session, &uid_set(&others), "+FLAGS.SILENT (\\Deleted)").await?;
    }
    expunged?;
    Ok(())
}

/// `UID STORE` that fails when the server answers NO: async-imap's own
/// `uid_store` stream ends on the tagged answer whatever it says.
async fn store_checked(session: &mut Session, set: &str, op: &str) -> Result<()> {
    session
        .run_command_and_check_ok(format!("UID STORE {set} {op}"))
        .await?;
    Ok(())
}

/// "1:3,7,9:10" for [1, 2, 3, 7, 9, 10].
/// The notes of the sync space to read, by uid, from (uid, size): none
/// over [SPACE_NOTE_MAX], the newest first while they fit
/// [SPACE_NOTES_BUDGET].
fn space_notes_within(mut sizes: Vec<(u32, u32)>) -> Vec<u32> {
    sizes.sort_by_key(|(uid, _)| std::cmp::Reverse(*uid));
    let mut total: u64 = 0;
    let mut wanted = Vec::new();
    for (uid, size) in sizes {
        if size > SPACE_NOTE_MAX || total + u64::from(size) > SPACE_NOTES_BUDGET {
            continue;
        }
        total += u64::from(size);
        wanted.push(uid);
    }
    wanted.sort_unstable();
    wanted
}

fn uid_set(uids: &[u32]) -> String {
    let mut sorted = uids.to_vec();
    sorted.sort_unstable();
    let mut out = String::new();
    let mut i = 0;
    while i < sorted.len() {
        let start = sorted[i];
        let mut end = start;
        while i + 1 < sorted.len() && sorted[i + 1] == end + 1 {
            i += 1;
            end = sorted[i];
        }
        if !out.is_empty() {
            out.push(',');
        }
        if start == end {
            out.push_str(&start.to_string());
        } else {
            out.push_str(&format!("{start}:{end}"));
        }
        i += 1;
    }
    out
}

/// The keyword that carries a snoozed message's time to every device:
/// `$SnoozeUntil-1792310400`.
pub fn snooze_keyword(until: i64) -> String {
    format!("$SnoozeUntil-{until}")
}

/// The snooze time keywords messages of the selected folder carry.
async fn snooze_keywords(session: &mut Session, uids: &[u32]) -> Result<Vec<String>> {
    let fetched: Vec<Fetch> = session
        .uid_fetch(uid_set(uids), "FLAGS")
        .await?
        .try_collect()
        .await?;
    let mut keywords: Vec<String> = fetched
        .iter()
        .flat_map(|f| f.flags())
        .filter_map(|flag| match flag {
            Flag::Custom(k) if k.to_ascii_lowercase().starts_with("$snoozeuntil-") => {
                Some(k.into_owned())
            }
            _ => None,
        })
        .collect();
    keywords.sort();
    keywords.dedup();
    Ok(keywords)
}

/// When a message's keywords say it comes back, if it is snoozed.
fn snooze_until(f: &Fetch) -> Option<i64> {
    f.flags().find_map(|flag| match flag {
        Flag::Custom(k) => k
            .strip_prefix("$SnoozeUntil-")
            .or_else(|| k.strip_prefix("$snoozeuntil-"))
            .and_then(|t| t.parse().ok()),
        _ => None,
    })
}

/// Whether a folder takes keywords it hasn't seen yet: `\*` in its
/// PERMANENTFLAGS. A server that says nothing is taken at its word.
fn keeps_keywords(selected: &async_imap::types::Mailbox) -> bool {
    selected.permanent_flags.is_empty()
        || selected
            .permanent_flags
            .iter()
            .any(|f| matches!(f, Flag::MayCreate))
}

/// The keywords each fetched message carries, for its labels.
fn labels_of(fetches: &[Fetch]) -> Vec<(u32, Vec<String>)> {
    fetches
        .iter()
        .filter_map(|f| {
            let keywords = f
                .flags()
                .filter_map(|flag| match flag {
                    Flag::Custom(k) => Some(k.into_owned()),
                    _ => None,
                })
                .collect();
            Some((f.uid?, keywords))
        })
        .collect()
}

fn flags(f: &Fetch) -> Flags {
    let mut out = Flags::default();
    for flag in f.flags() {
        match flag {
            Flag::Seen => out.seen = true,
            Flag::Flagged => out.flagged = true,
            Flag::Answered => out.answered = true,
            _ => {}
        }
    }
    out
}

/// Turns a FETCH of headers and the start of the body into a list row.
/// Whether the fetched headers say a machine sent it.
fn is_automated(f: &Fetch) -> bool {
    crate::guard::shielded(
        "automated check",
        || false,
        || {
            MessageParser::default()
                .parse_headers(f.header().unwrap_or_default())
                .is_some_and(|m| notify::automated(&m))
        },
    )
}

/// A message's summary, with the preview made from its HTML part when
/// that was fetched on its own.
fn summary_with(
    f: &Fetch,
    account: AccountId,
    mailbox: &str,
    html: &HashMap<u32, String>,
) -> Option<MessageSummary> {
    let mut s = summary(f, account, mailbox)?;
    if let Some(p) = html.get(&s.uid) {
        s.preview = p.clone();
    }
    Some(s)
}

fn summary(f: &Fetch, account: AccountId, mailbox: &str) -> Option<MessageSummary> {
    let uid = f.uid?;
    let mut raw = f.header().unwrap_or_default().to_vec();
    raw.extend_from_slice(f.text().unwrap_or_default());
    // A message the parsers trip on is still listed, with what the
    // server said of it, instead of stopping the sync.
    let (from_name, from_email, to, subject, preview, reply, list) =
        crate::guard::shielded("message summary", Default::default, || summary_fields(raw));
    Some(MessageSummary {
        account,
        mailbox: mailbox.to_owned(),
        uid,
        from_name,
        from_email,
        to,
        subject,
        preview,
        received_at: f.internal_date().map(|d| d.timestamp()).unwrap_or_default(),
        flags: flags(f),
        reply,
        list,
    })
}

type SummaryFields = (String, String, String, String, String, ReplyInfo, ListInfo);

/// Sender, recipients, subject, preview, reply and list details read from
/// the start of a message.
fn summary_fields(raw: Vec<u8>) -> SummaryFields {
    let raw = close_parts(raw);
    let parsed = MessageParser::default().parse(&raw);
    match &parsed {
        Some(m) => {
            let from = m.from().and_then(|a| a.first());
            let from_email = from
                .and_then(|a| a.address())
                .unwrap_or_default()
                .to_owned();
            let to = m
                .to()
                .map(|list| {
                    list.mailboxes()
                        .filter_map(|a| a.name().or(a.address()))
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            (
                from.and_then(|a| a.name()).unwrap_or_default().to_owned(),
                from_email.clone(),
                to,
                m.subject().unwrap_or_default().to_owned(),
                preview_of(m),
                reply_info(m, &from_email),
                ListInfo {
                    receipt: pec::receipt(m),
                    ..newsletter::list_info(m)
                },
            )
        }
        None => Default::default(),
    }
}

/// The start of a message, cut where the preview fetch stopped, made whole
/// again: the last partial line goes and every part still open is closed,
/// so the parser decodes its text instead of showing it raw.
fn close_parts(mut raw: Vec<u8>) -> Vec<u8> {
    let boundaries = boundaries(&raw);
    if boundaries.is_empty() {
        return raw;
    }
    if let Some(end) = raw.iter().rposition(|&b| b == b'\n') {
        raw.truncate(end + 1);
    }
    for b in boundaries.iter().rev() {
        let closer = format!("\r\n--{b}--\r\n");
        if !contains(&raw, format!("--{b}--").as_bytes()) {
            raw.extend_from_slice(closer.as_bytes());
        }
    }
    raw
}

/// True when `marker` occurs in `raw`. Every marker here begins with
/// `--`, so the scan jumps over any byte that cannot start one and
/// checks the full marker only where two dashes already matched: one
/// pass over the message, instead of a sliding window at every offset.
fn contains(raw: &[u8], marker: &[u8]) -> bool {
    if marker.is_empty() {
        return true;
    }
    if raw.len() < marker.len() {
        return false;
    }
    let last = raw.len() - marker.len();
    let mut at = 0;
    while at <= last {
        if raw[at] != b'-' || raw[at + 1] != b'-' {
            at += 1;
            continue;
        }
        let mut matched = true;
        for (j, &want) in marker.iter().enumerate() {
            if raw[at + j] != want {
                matched = false;
                break;
            }
        }
        if matched {
            return true;
        }
        at += 1;
    }
    false
}

/// Every multipart boundary declared in the message, outermost first.
fn boundaries(raw: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(raw);
    let lower = text.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(at) = lower[from..].find("boundary=") {
        let start = from + at + "boundary=".len();
        let rest = &text[start..];
        let value = match rest.strip_prefix('"') {
            Some(quoted) => quoted.split('"').next().unwrap_or_default(),
            None => rest
                .split(|c: char| c == ';' || c.is_whitespace())
                .next()
                .unwrap_or_default(),
        };
        if !value.is_empty() && !out.iter().any(|b| b == value) {
            out.push(value.to_owned());
        }
        from = start;
    }
    out
}

/// Message-ID, References (or In-Reply-To) and a Reply-To that differs
/// from the sender.
fn reply_info(m: &mail_parser::Message, from_email: &str) -> ReplyInfo {
    let ids = |v: Option<mail_parser::TextList<'_>>| -> Vec<String> {
        v.into_iter()
            .flat_map(|v| v.iter().map(|t| format!("<{t}>")).collect::<Vec<_>>())
            .collect()
    };
    let mut references = ids(m.references());
    if references.is_empty() {
        references = ids(m.in_reply_to());
    }
    let reply_to = m
        .reply_to()
        .and_then(|a| a.first())
        .and_then(|a| a.address())
        .filter(|a| !a.eq_ignore_ascii_case(from_email))
        .unwrap_or_default()
        .to_owned();
    ReplyInfo {
        message_id: m
            .message_id()
            .map(|id| format!("<{id}>"))
            .unwrap_or_default(),
        references: references.join(" "),
        reply_to,
        recipients: groups::recipients(m),
        envelope: Some(crate::envelope::Envelope::from_message(m)),
    }
}

/// A message's preview: what the reader shows first. Its HTML wins, as
/// in the reader: the text parts senders make from it run its blocks
/// together ("accountIf this") and keep its markup.
fn preview_of(m: &mail_parser::Message) -> String {
    match first_html(m) {
        Some(h) => reader_preview("", Some(&h)),
        // Whole, not cut by the parser: its cut ends in "...", which
        // would show as a word.
        None => m
            .body_preview(usize::MAX)
            .map(|p| clean_preview(&p))
            .unwrap_or_default(),
    }
}

/// The message's HTML, when its start reached it.
fn first_html(m: &mail_parser::Message) -> Option<String> {
    m.html_body()
        .find(|p| matches!(p.kind(), mail_parser::PartKind::Html))
        .and_then(|p| p.text())
        .map(|t| t.into_owned())
}

/// The preview of a body as the reader draws it.
pub(crate) fn reader_preview(text: &str, html: Option<&str>) -> String {
    crate::guard::shielded("preview", String::new, || {
        clean_preview(&crate::reading::plain_text(&crate::reading::readable(
            text, html,
        )))
    })
}

/// One line of plain words: no quoted replies, no runs of spaces, no
/// style sheet and no invisible padding.
pub(crate) fn clean_preview(text: &str) -> String {
    let words = skip_style_sheet(text)
        .lines()
        .filter(|l| !l.trim_start().starts_with('>'))
        .flat_map(str::split_whitespace)
        .map(|w| w.chars().filter(|&c| !invisible(c)).collect::<String>())
        .filter(|w| !w.is_empty() && !rule_line(w) && !bare_link(w));
    let mut out = String::new();
    for w in words {
        if out.chars().count() + w.chars().count() + 1 > PREVIEW_CHARS {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&w);
    }
    out
}

/// A line drawn with one sign ("=====", "-----"), as text parts set off
/// their sections: nothing to read.
fn rule_line(word: &str) -> bool {
    let mut chars = word.chars();
    let first = chars.next().unwrap_or(' ');
    word.chars().count() >= 3 && !first.is_alphanumeric() && chars.all(|c| c == first)
}

/// A web address written out: text parts spell their links like this,
/// and a line of one says nothing.
fn bare_link(word: &str) -> bool {
    let w = word
        .trim_start_matches(['(', '<', '['])
        .to_ascii_lowercase();
    w.starts_with("http://") || w.starts_with("https://") || w.starts_with("www.")
}

/// Characters that take no room: marketing mail pads its hidden first
/// line with them, so the preview would wrap onto an empty line.
fn invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{17B4}'
            | '\u{17B5}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{3164}'
            | '\u{FEFF}'
    )
}

/// Text parts some senders make by stripping the tags off their HTML keep
/// its style sheet (WordPress does): CSS rules at the start are skipped.
fn skip_style_sheet(text: &str) -> &str {
    let mut rest = text.trim_start();
    let mut skipped = false;
    loop {
        if let Some(comment) = rest.strip_prefix("/*") {
            match comment.find("*/") {
                Some(end) => rest = comment[end + 2..].trim_start(),
                None => return "",
            }
            continue;
        }
        let Some(open) = rest.find('{') else {
            // A selector cut where the text stopped, like "q:befor".
            let cut = skipped
                && rest.contains(':')
                && !rest.contains(char::is_whitespace)
                && looks_like_selector(rest);
            return if cut { "" } else { rest };
        };
        if !looks_like_selector(&rest[..open]) {
            return rest;
        }
        let mut depth = 0;
        let mut close = None;
        for (i, c) in rest[open..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(open + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        // A rule cut where the fetch stopped: no words came yet.
        let Some(close) = close else {
            return "";
        };
        let inside = &rest[open + 1..close];
        let nested = rest.starts_with('@') && inside.contains('{');
        if !nested && !declarations(inside) {
            return rest;
        }
        rest = rest[close + 1..].trim_start();
        skipped = true;
    }
}

/// Whether the inside of a rule reads as `property: value;` pairs.
fn declarations(s: &str) -> bool {
    s.split(';')
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .all(|d| {
            d.split_once(':').is_some_and(|(name, _)| {
                let name = name.trim();
                !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            })
        })
}

/// Whether text before a `{` reads as CSS selectors (or an @ rule).
fn looks_like_selector(s: &str) -> bool {
    let s = s.trim();
    !s.is_empty()
        && s.len() <= 300
        && s.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || c.is_ascii_whitespace()
                || ".#:,>*-_[]=\"'()@%+~/".contains(c)
        })
}

/// Text and HTML of a whole message. Messages with only HTML get their
/// text from the safe reading of it.
/// Fetches and caches the bodies of `uids` that are at most `max_bytes`;
/// returns the ones cached.
/// The headers and the start of each message, enough to list it: a
/// longer start for those whose first bytes held no words (HTML with a
/// long style sheet, a big first part).
async fn fetch_heads(
    session: &mut Session,
    account: AccountId,
    mailbox: &str,
    uids: &[u32],
) -> Result<(Vec<Fetch>, HashMap<u32, String>)> {
    let query = |bytes: usize| {
        format!(
            "(UID FLAGS INTERNALDATE BODYSTRUCTURE BODY.PEEK[HEADER.FIELDS (FROM REPLY-TO SUBJECT DATE MESSAGE-ID REFERENCES IN-REPLY-TO MIME-VERSION CONTENT-TYPE CONTENT-TRANSFER-ENCODING {} {} {} {} {} {})] BODY.PEEK[TEXT]<0.{bytes}>)",
            crate::envelope::HEADER_FIELDS,
            notify::HEADER_FIELDS,
            crate::automation::HEADER_FIELDS,
            newsletter::HEADER_FIELDS,
            pec::HEADER_FIELDS,
            groups::HEADER_FIELDS
        )
    };
    let mut fetches: Vec<Fetch> = session
        .uid_fetch(uid_set(uids), query(PREVIEW_BYTES))
        .await?
        .try_collect()
        .await?;
    let wordless: Vec<u32> = fetches
        .iter()
        .filter(|f| f.text().is_some_and(|t| t.len() >= PREVIEW_BYTES))
        .filter(|f| summary(f, account, mailbox).is_some_and(|s| s.preview.is_empty()))
        .filter_map(|f| f.uid)
        .collect();
    if !wordless.is_empty() {
        let longer: Vec<Fetch> = session
            .uid_fetch(uid_set(&wordless), query(LONG_PREVIEW_BYTES))
            .await?
            .try_collect()
            .await?;
        fetches.retain(|f| f.uid.is_none_or(|u| !wordless.contains(&u)));
        fetches.extend(longer);
    }
    let previews = html_previews(session, &fetches).await?;
    Ok((fetches, previews))
}

/// Previews made from the HTML part of messages whose start held only
/// their text part. Senders make that text from the HTML with every
/// picture's description in it ("Focusrite Logo", "User avatar"), so it
/// isn't what the reader shows first.
async fn html_previews(session: &mut Session, fetches: &[Fetch]) -> Result<HashMap<u32, String>> {
    // One command per section: most messages keep their HTML in the same one.
    let mut wanted: HashMap<String, Vec<(u32, HtmlPart)>> = HashMap::new();
    for f in fetches {
        let (Some(uid), Some(structure)) = (f.uid, f.bodystructure()) else {
            continue;
        };
        let Some(part) = html_part(structure, &mut Vec::new()) else {
            continue;
        };
        let mut raw = f.header().unwrap_or_default().to_vec();
        raw.extend_from_slice(f.text().unwrap_or_default());
        let reached = crate::guard::shielded(
            "html part check",
            || true,
            || {
                MessageParser::default()
                    .parse(&close_parts(raw))
                    .is_some_and(|m| first_html(&m).is_some())
            },
        );
        if !reached {
            wanted
                .entry(part.section.clone())
                .or_default()
                .push((uid, part));
        }
    }
    let mut out = HashMap::new();
    for (section, parts) in wanted {
        let Ok(path) = section
            .split('.')
            .map(str::parse)
            .collect::<std::result::Result<Vec<u32>, _>>()
        else {
            continue;
        };
        let mut ask: Vec<u32> = parts.iter().map(|(u, _)| *u).collect();
        // Longer when the start was all style sheet, as with the text.
        for bytes in [HTML_PREVIEW_BYTES, LONG_PREVIEW_BYTES] {
            if ask.is_empty() {
                break;
            }
            let fetched: Vec<Fetch> = session
                .uid_fetch(
                    uid_set(&ask),
                    format!("(UID BODY.PEEK[{section}]<0.{bytes}>)"),
                )
                .await?
                .try_collect()
                .await?;
            ask.clear();
            for f in &fetched {
                let Some(uid) = f.uid else { continue };
                let Some(data) = f.section(&SectionPath::Part(path.clone(), None)) else {
                    continue;
                };
                let Some((_, part)) = parts.iter().find(|(u, _)| *u == uid) else {
                    continue;
                };
                let cut = data.len() >= bytes;
                let preview = crate::guard::shielded("html preview", String::new, || {
                    reader_preview("", Some(&part.decode(data, cut)))
                });
                if !preview.is_empty() {
                    out.insert(uid, preview);
                } else if cut {
                    ask.push(uid);
                }
            }
        }
    }
    Ok(out)
}

/// Bytes of the HTML part fetched for the preview line.
const HTML_PREVIEW_BYTES: usize = 8 * 1024;

/// Where a message keeps its HTML, from the server's outline.
#[derive(Debug, Clone, PartialEq)]
struct HtmlPart {
    section: String,
    charset: Option<String>,
    encoding: Option<&'static str>,
}

impl HtmlPart {
    /// The start of the part as text. A cut one ends on a whole line, so
    /// no encoded character is split.
    fn decode(&self, data: &[u8], cut: bool) -> String {
        let data = match data.iter().rposition(|&b| b == b'\n') {
            Some(end) if cut && self.encoding.is_some() => &data[..end + 1],
            _ => data,
        };
        let mut raw = format!(
            "Content-Type: text/html; charset=\"{}\"\r\n",
            self.charset
                .as_deref()
                .unwrap_or("utf-8")
                .replace(['"', '\\', '\r', '\n'], "")
        );
        if let Some(e) = self.encoding {
            raw.push_str(&format!("Content-Transfer-Encoding: {e}\r\n"));
        }
        raw.push_str("\r\n");
        let mut raw = raw.into_bytes();
        raw.extend_from_slice(data);
        MessageParser::default()
            .parse(&raw)
            .and_then(|m| m.body_html(0).map(|h| h.into_owned()))
            .unwrap_or_default()
    }
}

/// The first HTML part that is the message's own text: not attached and
/// not inside a forwarded message.
fn html_part(part: &BodyStructure<'_>, path: &mut Vec<u32>) -> Option<HtmlPart> {
    match part {
        BodyStructure::Multipart { bodies, .. } => {
            for (i, body) in bodies.iter().enumerate() {
                path.push(i as u32 + 1);
                let found = html_part(body, path);
                path.pop();
                if found.is_some() {
                    return found;
                }
            }
            None
        }
        BodyStructure::Text { common, other, .. } => {
            let attached = common
                .disposition
                .as_ref()
                .is_some_and(|d| d.ty.eq_ignore_ascii_case("attachment"));
            if attached || !common.ty.subtype.eq_ignore_ascii_case("html") {
                return None;
            }
            // A message that is HTML alone: its start already held it.
            if path.is_empty() {
                return None;
            }
            Some(HtmlPart {
                section: path
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join("."),
                charset: common
                    .ty
                    .params
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("charset"))
                    .map(|(_, v)| v.to_string()),
                encoding: match &other.transfer_encoding {
                    ContentEncoding::Base64 => Some("base64"),
                    ContentEncoding::QuotedPrintable => Some("quoted-printable"),
                    _ => None,
                },
            })
        }
        _ => None,
    }
}

async fn fetch_bodies(
    session: &mut Session,
    store: &Mutex<Store>,
    account: AccountId,
    mailbox: &str,
    uids: &[u32],
    max_bytes: usize,
) -> Result<Vec<u32>> {
    if uids.is_empty() {
        return Ok(Vec::new());
    }
    let sizes: Vec<Fetch> = session
        .uid_fetch(uid_set(uids), "(UID RFC822.SIZE)")
        .await?
        .try_collect()
        .await?;
    let small: Vec<u32> = sizes
        .iter()
        .filter(|f| f.size.is_some_and(|n| n as usize <= max_bytes))
        .filter_map(|f| f.uid)
        .collect();
    if small.is_empty() {
        return Ok(Vec::new());
    }
    let fetches: Vec<Fetch> = session
        .uid_fetch(uid_set(&small), "(UID BODY.PEEK[])")
        .await?
        .try_collect()
        .await?;
    let mut cached = Vec::new();
    for f in &fetches {
        if let (Some(uid), Some(raw)) = (f.uid, f.body()) {
            lock(store).set_full_body(account, mailbox, uid, &parse_body(raw))?;
            cached.push(uid);
        }
    }
    Ok(cached)
}

/// Text and HTML of a whole message. When the readers trip on it, what a
/// plain reading gives is kept instead, so the message counts as read and
/// is never fetched and parsed again in a loop.
pub fn parse_body(raw: &[u8]) -> Body {
    crate::guard::shielded("message body", || plain_body(raw), || parse_body_whole(raw))
}

/// The text part alone, as the parser gives it: the fallback of a body
/// the readers couldn't handle.
fn plain_body(raw: &[u8]) -> Body {
    crate::guard::shielded("plain message body", Body::default, || {
        let text = MessageParser::default()
            .parse(raw)
            .and_then(|m| m.body_text(0).map(|t| t.into_owned()))
            .unwrap_or_default();
        Body {
            text,
            ..Body::default()
        }
    })
}

pub(crate) fn parse_body_whole(raw: &[u8]) -> Body {
    let Some(m) = MessageParser::default().parse(raw) else {
        return Body::default();
    };
    // mail-parser offers text as HTML (and HTML as text) when a message
    // lacks one of them: look at what the parts really are.
    let html = first_html(&m);
    let text_part = m
        .text_body()
        .find(|p| matches!(p.kind(), mail_parser::PartKind::Text));
    let text = match (text_part, &html) {
        (Some(part), _) => {
            let kind = part.content_type();
            let parameter = |name, value| {
                kind.and_then(|k| k.attribute(name))
                    .is_some_and(|v| v.eq_ignore_ascii_case(value))
            };
            let text = part.text().unwrap_or_default();
            crate::reading::normalize_text(
                &text,
                parameter("format", "flowed"),
                parameter("delsp", "yes"),
            )
        }
        (None, Some(h)) => crate::reading::plain_text(&crate::reading::from_html(h)),
        _ => String::new(),
    };
    let attachments = attachments(&m, html.as_deref());
    let inline = html
        .as_deref()
        .map(|h| inline_images(&m, h))
        .unwrap_or_default();
    Body {
        // Leading spaces can protect literal quote markers in flowed text.
        text: text.trim_matches(['\r', '\n']).to_owned(),
        html,
        attachments,
        calendar: calendar(&m),
        inline,
        auth: crate::sender_auth::trail(&m, raw),
        asks: crate::mdn::asks(&m),
        receipt_signed: pec::signed(&m, raw),
    }
}

/// Largest picture kept from inside a message, and all of them together.
const INLINE_MAX: usize = 2_000_000;
const INLINE_TOTAL: usize = 8_000_000;

/// The pictures `html` shows from inside the message (`cid:`), as long
/// as they are images and not too big.
fn inline_images(m: &mail_parser::Message, html: &str) -> Vec<InlineImage> {
    let mut out = Vec::new();
    let mut total = 0;
    for part in m.root().parts() {
        let Some(cid) = part.content_id().map(|c| c.trim_matches(['<', '>']).trim()) else {
            continue;
        };
        if cid.is_empty() || !html.contains(&format!("cid:{cid}")) {
            continue;
        }
        let Some(kind) = part.content_type() else {
            continue;
        };
        if !kind.ctype().eq_ignore_ascii_case("image") {
            continue;
        }
        let data = part.decoded();
        if data.is_empty()
            || data.len() > INLINE_MAX
            || total + data.len() > INLINE_TOTAL
            || !crate::images::fits(&data)
        {
            continue;
        }
        total += data.len();
        out.push(InlineImage {
            cid: cid.to_owned(),
            mime: format!(
                "image/{}",
                kind.subtype().unwrap_or("png").to_ascii_lowercase()
            ),
            data: data.to_vec(),
        });
    }
    out
}

/// A saved draft, back in the shape it is written in: its recipients,
/// text, thread and files. From, Date and Message-ID are made again when
/// it is saved or sent.
pub fn parse_draft(raw: &[u8]) -> crate::smtp::Draft {
    let Some(m) = MessageParser::default().parse(raw) else {
        return crate::smtp::Draft::default();
    };
    let list = |a: Option<mail_parser::AddressList<'_>>| -> Vec<String> {
        a.map(|a| {
            a.mailboxes()
                .filter_map(|addr| {
                    let email = addr.address()?;
                    Some(match addr.name().filter(|n| !n.trim().is_empty()) {
                        Some(name) => format!("{name} <{email}>"),
                        None => email.to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
    };
    let reply = reply_info(&m, "");
    let body = parse_body(raw);
    let files = body
        .attachments
        .iter()
        .filter_map(|a| {
            Some(crate::smtp::OutgoingFile {
                name: a.name.clone(),
                mime: a.mime.clone(),
                data: m.part(a.part)?.decoded().to_vec(),
            })
        })
        .collect();
    crate::smtp::Draft {
        from_email: m
            .from()
            .and_then(|a| a.first())
            .and_then(|a| a.address())
            .unwrap_or_default()
            .to_owned(),
        to: list(m.to()),
        cc: list(m.cc()),
        bcc: list(m.bcc()),
        subject: m.subject().unwrap_or_default().to_owned(),
        body: m.body_text(0).map(|t| t.into_owned()).unwrap_or_default(),
        in_reply_to: m
            .in_reply_to()
            .and_then(|l| l.iter().last())
            .map(|t| format!("<{t}>")),
        references: reply
            .references
            .split_whitespace()
            .map(str::to_owned)
            .collect(),
        files,
        marks: m
            .headers()
            .get(crate::rich::HEADER)
            .and_then(|h| std::str::from_utf8(h.raw_value()).ok())
            .map(crate::rich::decode)
            .unwrap_or_default(),
        images: draft_images(&body),
        plain_text: m.headers().get(crate::smtp::PLAIN_HEADER).is_some(),
        read_receipt: m.headers().get(crate::mdn::REQUEST).is_some(),
        high_priority: crate::mdn::asks(&m).high_priority,
        ..Default::default()
    }
}

/// The pictures a saved draft carries inside its text, in the order its
/// HTML shows them, with the names they had.
fn draft_images(body: &Body) -> Vec<crate::compose_image::InlineImage> {
    let html = body.html.as_deref().unwrap_or_default();
    let mut found: Vec<(usize, crate::compose_image::InlineImage)> = body
        .inline
        .iter()
        .filter(|i| i.cid.starts_with(crate::compose_image::CID_PREFIX))
        .filter_map(|i| {
            let at = html.find(&format!("cid:{}", i.cid))?;
            // The name is in the picture's alt text, as compose wrote it.
            let name = html[at..]
                .split_once("alt=\"")
                .and_then(|(_, rest)| rest.split_once('"'))
                .map(|(name, _)| {
                    name.replace("&quot;", "\"")
                        .replace("&lt;", "<")
                        .replace("&gt;", ">")
                        .replace("&amp;", "&")
                })
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "image".into());
            Some((
                at,
                crate::compose_image::InlineImage {
                    cid: i.cid.clone(),
                    name,
                    mime: i.mime.clone(),
                    data: i.data.clone(),
                },
            ))
        })
        .collect();
    found.sort_by_key(|(at, _)| *at);
    found.into_iter().map(|(_, i)| i).collect()
}

/// The files attached to a message. Images the HTML shows inline
/// (`cid:`) are part of the message, not attachments.
/// The invite a message carries: its first `text/calendar` part (inline,
/// as calendars send it, or as an .ics file) that holds an event.
fn calendar(m: &mail_parser::Message) -> Option<String> {
    m.root().parts().find_map(|part| {
        let kind = part.content_type()?;
        let sub = kind.subtype().unwrap_or_default();
        let ics = (kind.ctype().eq_ignore_ascii_case("text")
            && sub.eq_ignore_ascii_case("calendar"))
            || (kind.ctype().eq_ignore_ascii_case("application")
                && sub.eq_ignore_ascii_case("ics"));
        if !ics {
            return None;
        }
        let text = part
            .text()
            .map(|t| t.into_owned())
            .unwrap_or_else(|| String::from_utf8_lossy(&part.decoded()).into_owned());
        text.contains("BEGIN:VEVENT").then_some(text)
    })
}

fn attachments(m: &mail_parser::Message, html: Option<&str>) -> Vec<Attachment> {
    // Only root-message parts belong to this message; forwarded contents
    // have their own namespace. RFC 8621 also puts media in body lists.
    let candidates: HashSet<_> = m
        .attachments()
        .map(|p| p.id())
        .chain(
            m.text_body()
                .chain(m.html_body())
                .filter(|p| {
                    matches!(
                        p.kind(),
                        mail_parser::PartKind::Binary | mail_parser::PartKind::InlineBinary
                    )
                })
                .map(|p| p.id()),
        )
        .collect();
    m.root()
        .parts()
        .filter(|part| candidates.contains(&part.id()))
        .filter_map(|part| {
            let id = part.id();
            let shown = match (part.content_id(), html) {
                (Some(cid), Some(html)) => {
                    html.contains(&format!("cid:{}", cid.trim_matches(['<', '>'])))
                }
                _ => false,
            };
            if shown {
                return None;
            }
            let mime = part
                .content_type()
                .map(|c| match c.subtype() {
                    Some(sub) => format!("{}/{}", c.ctype(), sub),
                    None => c.ctype().to_owned(),
                })
                .unwrap_or_else(|| "application/octet-stream".into())
                .to_ascii_lowercase();
            // Signatures are not files, as in the server's outline.
            if matches!(
                mime.rsplit('/').next(),
                Some("pkcs7-signature" | "x-pkcs7-signature" | "pgp-signature" | "pgp-encrypted")
            ) {
                return None;
            }
            let name = match part.attachment_name() {
                Some(n) if !n.trim().is_empty() => file_name(n),
                _ => match part.nested() {
                    Some(inner) => {
                        let subject = file_name(
                            inner
                                .subject()
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or("message"),
                        );
                        format!("{subject}.eml")
                    }
                    None => "attachment".into(),
                },
            };
            Some(Attachment {
                part: id,
                name,
                mime,
                size: part.decoded_len() as u64,
                ..Default::default()
            })
        })
        .collect()
}

/// The files a message carries, read from the server's outline of it
/// (BODYSTRUCTURE) so they are known before the body is here. Text the
/// message reads as, pictures an HTML part shows (`cid:` parts of a
/// multipart/related) and signatures are not files.
pub fn listed_files(structure: &BodyStructure<'_>) -> Vec<Attachment> {
    let mut files = Vec::new();
    walk_parts(structure, &mut Vec::new(), false, &mut files);
    files
}

fn walk_parts(
    part: &BodyStructure<'_>,
    path: &mut Vec<u32>,
    related: bool,
    files: &mut Vec<Attachment>,
) {
    let (common, other, subject) = match part {
        BodyStructure::Multipart { common, bodies, .. } => {
            let related = common.ty.subtype.eq_ignore_ascii_case("related");
            for (i, body) in bodies.iter().enumerate() {
                path.push(i as u32 + 1);
                walk_parts(body, path, related, files);
                path.pop();
            }
            return;
        }
        BodyStructure::Basic { common, other, .. } | BodyStructure::Text { common, other, .. } => {
            (common, other, None)
        }
        BodyStructure::Message {
            common,
            other,
            envelope,
            ..
        } => (
            common,
            other,
            Some(envelope.subject.as_deref().unwrap_or_default()),
        ),
    };
    let ty = common.ty.ty.to_ascii_lowercase();
    let sub = common.ty.subtype.to_ascii_lowercase();
    let attached = common
        .disposition
        .as_ref()
        .is_some_and(|d| d.ty.eq_ignore_ascii_case("attachment"));
    let name = part_name(common);
    let file = match (ty.as_str(), sub.as_str()) {
        (_, "pkcs7-signature" | "x-pkcs7-signature" | "pgp-signature" | "pgp-encrypted") => false,
        ("text", "plain" | "html") => attached,
        ("text", _) => attached || name.is_some(),
        _ if related && other.id.is_some() && !attached => false,
        _ => true,
    };
    if !file {
        return;
    }
    let name = match (name, subject) {
        (Some(n), _) => n,
        (None, Some(subject)) => {
            let subject = decode_header_text(subject);
            format!(
                "{}.eml",
                file_name(if subject.is_empty() {
                    "message"
                } else {
                    &subject
                })
            )
        }
        (None, None) => "attachment".into(),
    };
    let encoding = match &other.transfer_encoding {
        ContentEncoding::Base64 => Some("base64"),
        ContentEncoding::QuotedPrintable => Some("quoted-printable"),
        _ => None,
    };
    let octets = other.octets as u64;
    files.push(Attachment {
        part: files.len() as u32,
        name,
        mime: format!("{ty}/{sub}"),
        // Base64 carries 57 bytes in each 78-byte line.
        size: if encoding == Some("base64") {
            octets * 57 / 78
        } else {
            octets
        },
        section: Some(if path.is_empty() {
            "1".into()
        } else {
            path.iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(".")
        }),
        encoding: encoding.map(str::to_owned),
    });
}

/// A part's file name from its parameters, decoded as the header would
/// be (RFC 2047 words, RFC 2231 continuations and charsets).
fn part_name(common: &BodyContentCommon<'_>) -> Option<String> {
    let mut head = format!("Content-Type: {}/{}", common.ty.ty, common.ty.subtype);
    push_params(&mut head, common.ty.params.as_deref());
    if let Some(d) = &common.disposition {
        head.push_str("\r\nContent-Disposition: ");
        head.push_str(&d.ty);
        push_params(&mut head, d.params.as_deref());
    }
    head.push_str("\r\n\r\n.");
    let m = MessageParser::default().parse(head.as_bytes())?;
    let name = m.part(0)?.attachment_name()?;
    (!name.trim().is_empty()).then(|| file_name(name))
}

fn push_params(head: &mut String, params: Option<&[(Cow<'_, str>, Cow<'_, str>)]>) {
    for (key, value) in params.unwrap_or_default() {
        let value: String = value.chars().filter(|c| !c.is_control()).collect();
        if key.ends_with('*') {
            head.push_str(&format!("; {key}={value}"));
        } else {
            head.push_str(&format!("; {key}=\"{}\"", value.replace(['"', '\\'], "")));
        }
    }
}

/// Header text with its encoded words decoded.
fn decode_header_text(raw: &[u8]) -> String {
    let mut head = b"Subject: ".to_vec();
    head.extend(raw.iter().filter(|b| !b.is_ascii_control()));
    head.extend_from_slice(b"\r\n\r\n.");
    MessageParser::default()
        .parse(&head[..])
        .and_then(|m| m.subject().map(str::to_owned))
        .unwrap_or_default()
}

/// The decoded content of a part fetched alone.
pub fn decode_part(data: &[u8], encoding: Option<&str>) -> Option<Vec<u8>> {
    match encoding {
        Some("base64") => encodify::base64::MIME.decode(data).ok(),
        Some("quoted-printable") => encodify::qp::BODY.decode(data).ok().map(|v| v.into_owned()),
        _ => Some(data.to_vec()),
    }
}

/// A name that is safe as a file name: no folders, no control characters.
pub fn file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let clean: String = base
        .chars()
        .map(|c| match c {
            c if c.is_control() => '_',
            ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c => c,
        })
        .collect();
    let clean = clean.trim().trim_start_matches('.').trim();
    let clean: String = clean.chars().take(120).collect();
    // Windows drops a final dot or space, so "a.exe." would open as "a.exe".
    let clean = clean.trim_end_matches(['.', ' ']).trim();
    if clean.is_empty() {
        return "attachment".into();
    }
    // "NUL", "con.txt", "COM1.pdf" name devices on Windows, not files:
    // saving there would report success and keep nothing.
    let stem = clean.split('.').next().unwrap_or(clean).trim_end();
    if windows_device(stem) {
        format!("_{clean}")
    } else {
        clean.to_owned()
    }
}

/// Whether a name (without its extension) is one of Windows' devices.
fn windows_device(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    let (Some(head), Some(digit)) = (upper.get(..3), upper.get(3..)) else {
        return false;
    };
    matches!(head, "COM" | "LPT")
        && matches!(
            digit,
            "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
        )
}

/// Namespace tag used by the attachment-ID schema migration.
pub(crate) const LEGACY_PART_ID: u32 = 1 << 31;

/// The decoded content of one attachment part of a whole message.
pub fn attachment_data(raw: &[u8], part: u32) -> Option<Vec<u8>> {
    attachment_data_checked(raw, part, None)
}

/// Historical IDs are only safe if the resolved file still matches its row.
pub(crate) fn attachment_data_checked(
    raw: &[u8],
    part: u32,
    expected: Option<&Attachment>,
) -> Option<Vec<u8>> {
    let m = MessageParser::default().parse(raw)?;
    // Schema migration tags historical root-local IDs rather than guessing
    // global IDs from a rendered body. Nested message parts must not count.
    let part = if part & LEGACY_PART_ID != 0 {
        m.root()
            .parts()
            .nth((part & !LEGACY_PART_ID) as usize)?
            .id()
    } else {
        part
    };
    let html = first_html(&m);
    let file = attachments(&m, html.as_deref())
        .into_iter()
        .find(|a| a.part == part)?;
    if expected.is_some_and(|a| a.name != file.name || !a.mime.eq_ignore_ascii_case(&file.mime)) {
        return None;
    }
    Some(m.part(part)?.decoded().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reselect_notices_any_change_since_the_last_sync() {
        let seen = async_imap::types::Mailbox {
            exists: 10,
            uid_next: Some(41),
            uid_validity: Some(7),
            highest_modseq: Some(900),
            ..Default::default()
        };
        let synced = Selected::of(&seen);
        assert!(!changed_since(Some(&synced), &seen));
        assert!(changed_since(None, &seen));
        // New mail, mail gone with the same count, a flag change, a
        // recreated mailbox: each one is synced before IDLE.
        for now in [
            async_imap::types::Mailbox {
                exists: 11,
                uid_next: Some(42),
                ..seen.clone()
            },
            async_imap::types::Mailbox {
                uid_next: Some(42),
                ..seen.clone()
            },
            async_imap::types::Mailbox {
                highest_modseq: Some(901),
                ..seen.clone()
            },
            async_imap::types::Mailbox {
                uid_validity: Some(8),
                ..seen.clone()
            },
        ] {
            assert!(changed_since(Some(&synced), &now), "{now:?}");
        }
        // RECENT and UNSEEN alone are not a change to sync for.
        let now = async_imap::types::Mailbox {
            recent: 3,
            unseen: Some(2),
            ..seen.clone()
        };
        assert!(!changed_since(Some(&synced), &now));
    }

    #[test]
    fn folder_names_under_inbox_are_compared_by_character() {
        // The fifth byte falls inside "é".
        assert!(!inside_inbox("INBO\u{e9}xx"));
        assert!(inside_inbox("INBOX.Work"));
        assert!(inside_inbox("inbox/Work"));
        assert!(!inside_inbox("Work"));
    }

    #[test]
    fn windows_device_names_and_trailing_dots_are_neutralised() {
        assert_eq!(file_name("NUL"), "_NUL");
        assert_eq!(file_name("con.txt"), "_con.txt");
        assert_eq!(file_name("Com1.pdf"), "_Com1.pdf");
        assert_eq!(file_name("lpt9"), "_lpt9");
        assert_eq!(file_name("aux .doc"), "_aux .doc");
        assert_eq!(file_name("invoice.exe."), "invoice.exe");
        assert_eq!(file_name("report . . "), "report");
        assert_eq!(file_name("console.txt"), "console.txt");
        assert_eq!(file_name("COM10.txt"), "COM10.txt");
        assert_eq!(file_name("..."), "attachment");
    }

    #[test]
    fn a_body_the_readers_trip_on_is_kept_as_plain_text() {
        crate::guard::install();
        let raw = b"Subject: x\r\nContent-Type: text/plain\r\n\r\nHello there\r\n";
        let body = crate::guard::shielded(
            "test body",
            || plain_body(raw),
            || -> Body { panic!("a reader tripped") },
        );
        assert_eq!(body.text.trim(), "Hello there");
        assert!(body.html.is_none());
    }

    #[test]
    fn inline_pictures_too_big_to_draw_are_left_out() {
        let huge = crate::images::tests::png_header(20_000, 20_000);
        let raw = format!(
            "Content-Type: multipart/related; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/html\r\n\r\n<img src=\"cid:p@x\">\r\n--b\r\nContent-Type: image/png\r\nContent-ID: <p@x>\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n--b--\r\n",
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &huge)
        );
        let body = parse_body(raw.as_bytes());
        assert!(body.html.is_some());
        assert!(body.inline.is_empty());
    }

    #[test]
    fn calendar_decodes_its_declared_charset() {
        let body = parse_body(b"Content-Type: text/calendar; charset=windows-1252\r\n\r\nBEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nSUMMARY:citt\xe0\r\nEND:VEVENT\r\nEND:VCALENDAR");
        assert!(body.calendar.unwrap().contains("SUMMARY:città"));
    }

    #[test]
    fn forward_before_pdf_uses_global_ids_for_new_sync() {
        let raw = include_bytes!("../tests/fixtures/forward-before-pdf.eml");
        let body = parse_body(raw);
        let pdf = body
            .attachments
            .iter()
            .find(|a| a.name == "report.pdf")
            .unwrap();
        assert!(pdf.part > 3, "nested parts must shift the global ID");
        assert_eq!(attachment_data(raw, pdf.part).unwrap(), b"%PDF-OUTER");
        assert_eq!(
            attachment_data(raw, LEGACY_PART_ID | 3).unwrap(),
            b"%PDF-OUTER"
        );
        let forward = body
            .attachments
            .iter()
            .find(|a| a.name == "forward.eml")
            .unwrap();
        let data = attachment_data(raw, forward.part).unwrap();
        assert!(String::from_utf8_lossy(&data).contains("Subject: Forwarded"));
        assert_eq!(attachment_data(raw, LEGACY_PART_ID | 2).unwrap(), data);
        assert!(attachment_data(raw, LEGACY_PART_ID | 100).is_none());
    }

    #[test]
    fn rfc8621_related_image_is_inline_in_both_body_lists() {
        let raw = b"Subject: inline\r\nContent-Type: multipart/related; boundary=x\r\n\r\n--x\r\nContent-Type: text/html\r\n\r\n<p>Hello<img src=\"cid:pic\"></p>\r\n--x\r\nContent-Type: image/png\r\nContent-ID: <pic>\r\nContent-Transfer-Encoding: base64\r\n\r\naW1hZ2U=\r\n--x--\r\n";
        let m = MessageParser::default().parse(raw).unwrap();
        assert!(m
            .root()
            .parts()
            .any(|p| matches!(p.kind(), mail_parser::PartKind::InlineBinary)));
        // Related media stays in the parser's attachment list; Piuma
        // embeds referenced CIDs and leaves them out of the Files list.
        // In multipart/mixed, inline media shown in both body lists must
        // instead be absent from the parser's attachment list (RFC 8621).
        let mixed = String::from_utf8_lossy(raw)
            .replace("multipart/related", "multipart/mixed")
            .replace("Content-ID:", "Content-Disposition: inline\r\nContent-ID:");
        let mixed_message = MessageParser::default().parse(mixed.as_bytes()).unwrap();
        assert!(mixed_message
            .text_body()
            .any(|p| matches!(p.kind(), mail_parser::PartKind::InlineBinary)));
        assert!(mixed_message
            .html_body()
            .any(|p| matches!(p.kind(), mail_parser::PartKind::InlineBinary)));
        assert_eq!(mixed_message.attachments().len(), 0);
        let body = parse_body(raw);
        assert!(body.attachments.is_empty());
        assert_eq!(body.inline.len(), 1);
        assert_eq!(body.inline[0].data, b"image");
    }

    #[test]
    fn named_html_alternative_is_an_attachment() {
        let raw = b"Subject: alternative\r\nContent-Type: multipart/alternative; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\nPlain body\r\n--x\r\nContent-Type: text/html; name=version.html\r\n\r\n<p>Named HTML</p>\r\n--x--\r\n";
        let body = parse_body(raw);
        assert_eq!(body.text.trim(), "Plain body");
        assert!(body.html.is_none());
        assert_eq!(body.attachments.len(), 1);
        assert_eq!(body.attachments[0].name, "version.html");
        assert!(
            String::from_utf8_lossy(&attachment_data(raw, body.attachments[0].part).unwrap())
                .contains("Named HTML")
        );
    }

    #[test]
    fn parser_header_changes_are_explicit() {
        let raw = b"Subject:\r\nX-Name: =?utf-8?Q?Hello?=  =?utf-8?Q?world?=\r\nFr om: wrong@example.org\r\n\r\nBody";
        let m = MessageParser::default().parse(raw).unwrap();
        assert_eq!(m.subject(), Some(""));
        assert_eq!(parse_draft(raw).subject, "");
        assert!(m.from().is_none());
        let encoded = MessageParser::default()
            .parse(b"Subject: =?utf-8?Q?Hello?=  =?utf-8?Q?world?=\r\n\r\nBody")
            .unwrap();
        assert_eq!(encoded.subject(), Some("Helloworld"));
    }

    #[test]
    fn folder_names_in_modified_utf7() {
        assert_eq!(utf7_encode("Città"), "Citt&AOA-");
        assert_eq!(utf7_encode("Tom & Jerry"), "Tom &- Jerry");
        assert_eq!(utf7_encode("日本語"), "&ZeVnLIqe-");
        for name in [
            "Città",
            "Tom & Jerry",
            "日本語",
            "Quotes 2026",
            "Caffè & tè",
        ] {
            assert_eq!(utf7_decode(&utf7_encode(name)), name);
        }
        assert_eq!(utf7_decode("Broken &AOA"), "Broken &AOA");
    }

    #[test]
    fn finds_the_spam_folder_by_its_marker_or_name() {
        let none: &[NameAttribute<'_>] = &[];
        let junk: &[NameAttribute<'_>] = &[NameAttribute::Junk];
        // The marker wins over a usual name.
        let marked = [("Spam", none), ("[Gmail]/Spam", junk), ("INBOX", none)];
        assert_eq!(
            pick_named(&marked, FolderRole::Junk).as_deref(),
            Some("[Gmail]/Spam")
        );
        for name in ["Junk", "spam", "INBOX.Spam", "Posta indesiderata"] {
            let named = [("INBOX", none), (name, none)];
            assert_eq!(pick_named(&named, FolderRole::Junk).as_deref(), Some(name));
        }
        let plain = [("INBOX", none), ("Clients", none), ("Trash", none)];
        assert_eq!(pick_named(&plain, FolderRole::Junk), None);
    }

    #[test]
    fn the_sync_folder_can_live_under_inbox() {
        assert!(is_space_folder("Piuma Sync"));
        assert!(is_space_folder("INBOX.Piuma Sync"));
        assert!(is_space_folder("INBOX/Piuma Sync"));
        assert!(!is_space_folder("INBOX.Clients.Piuma Sync"));
        assert!(!is_space_folder("Piuma Syncs"));
    }

    #[test]
    fn own_folders_keep_the_tree_and_leave_out_the_rest() {
        let l = |name: &str, d: &str, selectable: bool| Listed {
            name: name.into(),
            delimiter: Some(d.into()),
            selectable,
            subscribed: true,
        };
        let skip: HashSet<String> = ["INBOX.Sent".to_owned()].into();
        let listed = [
            l("INBOX", ".", true),
            l("INBOX.Sent", ".", true),
            l("INBOX.Spam", ".", true),
            l("INBOX.projects", ".", true),
            l("INBOX.Clients.Acme", ".", true),
            l("INBOX.Clients", ".", true),
            l("Old/2019/Q1", "/", true),
        ];
        let got: Vec<_> = own_folders(&listed, &skip)
            .into_iter()
            .map(|f| (f.mailbox, f.name, f.depth, f.selectable))
            .collect();
        let row = |m: &str, n: &str, d: u32, s: bool| (m.to_owned(), n.to_owned(), d, s);
        assert_eq!(
            got,
            [
                row("INBOX.Clients", "Clients", 0, true),
                row("INBOX.Clients.Acme", "Acme", 1, true),
                row("Old", "Old", 0, false),
                row("Old/2019", "2019", 1, false),
                row("Old/2019/Q1", "Q1", 2, true),
                row("INBOX.projects", "projects", 0, true),
            ]
        );
    }

    fn readable_plain(parameters: &str, text: &str) -> crate::reading::Readable {
        let raw = format!("Content-Type: text/plain{parameters}\r\n\r\n{text}");
        let body = parse_body(raw.as_bytes());
        assert!(body.html.is_none());
        crate::reading::readable(&body.text, body.html.as_deref())
    }

    #[test]
    fn plain_text_lists_are_separate_from_the_intro_and_each_other() {
        use crate::reading::BlockKind;
        let r = readable_plain("", concat!(
            "The following plugins were updated automatically to the latest version:\r\n",
            "- CookieYes | GDPR Cookie Consent (from version 3.5.7 to 3.5.8) : https://wordpress.org/plugins/cookie-law-info/\r\n",
            "* Another plugin\r\n• A third plugin\r\n1. Check the site\r\n",
            "\r\nEverything is up to date.\r\n\r\nThanks,\r\nWordPress"
        ));
        assert_eq!(r.blocks.len(), 7);
        assert_eq!(r.blocks[0].kind, BlockKind::Paragraph);
        assert!(r.blocks[0].text().ends_with("version:"));
        for (block, marker) in r.blocks[1..5].iter().zip(["-", "*", "•", "1."]) {
            assert_eq!(block.kind, BlockKind::ListItem);
            assert_eq!(block.marker, marker);
        }
        assert!(r.blocks[1].text().starts_with("CookieYes | GDPR"));
        assert_eq!(
            r.blocks[1].spans.last().unwrap().link.as_deref(),
            Some("https://wordpress.org/plugins/cookie-law-info/")
        );
        assert_eq!(r.blocks[5].text(), "Everything is up to date.");
        assert_eq!(r.blocks[6].text(), "Thanks,\nWordPress");
    }

    #[test]
    fn plain_text_reflows_long_prose_but_preserves_short_and_blank_lines() {
        let first = "This is ordinary hard-wrapped prose which reaches the usual mail width";
        let r = readable_plain(
            "",
            &format!("{first}\r\nand continues here.\r\n\r\nShort line\r\nNext line"),
        );
        assert_eq!(r.blocks.len(), 2);
        assert_eq!(r.blocks[0].text(), format!("{first} and continues here."));
        assert_eq!(r.blocks[1].text(), "Short line\nNext line");
    }

    #[test]
    fn flowed_text_joins_only_soft_breaks_and_keeps_fixed_lists() {
        let r = readable_plain(
            "; format=FLOWED",
            "Intro \r\ncontinued:\r\n- One\r\n- Two\r\n\r\nNew paragraph\r\nFixed break",
        );
        assert_eq!(r.blocks.len(), 4);
        assert_eq!(r.blocks[0].text(), "Intro continued:");
        assert_eq!(r.blocks[1].text(), "One");
        assert_eq!(r.blocks[2].text(), "Two");
        assert_eq!(r.blocks[3].text(), "New paragraph\nFixed break");
    }

    #[test]
    fn flowed_text_handles_delsp_stuffing_quotes_and_signature() {
        let r = readable_plain(
            "; format=flowed; delsp=yes",
            concat!(
                "A long wo \r\nrd\r\n From here\r\n",
                "> quoted \r\n> words\r\n>> deeper \r\n> changed depth\r\n",
                "-- \r\nSignature"
            ),
        );
        assert_eq!(r.blocks[0].text(), "A long word\nFrom here");
        assert_eq!(r.blocks[1].text(), "quotedwords");
        assert_eq!(r.blocks[1].quote, 1);
        assert_eq!(r.blocks[2].text(), "deeper");
        assert_eq!(r.blocks[2].quote, 2);
        assert_eq!(r.blocks[3].text(), "changed depth");
        assert_eq!(r.blocks[4].text(), "--\nSignature");
        let r = readable_plain("; format=flowed", "Before \r\n-- \r\nName");
        assert_eq!(r.blocks[0].text(), "Before\n--\nName");
    }

    #[test]
    fn flowed_stuffed_quote_markers_remain_literal_text() {
        let r = readable_plain("; format=flowed", " >literal\r\n>  >quoted literal");
        assert_eq!(r.blocks.len(), 2);
        assert_eq!(r.blocks[0].quote, 0);
        assert_eq!(r.blocks[0].text(), ">literal");
        assert_eq!(r.blocks[1].quote, 1);
        assert_eq!(r.blocks[1].text(), ">quoted literal");
    }

    #[test]
    fn flowed_parameters_belong_to_the_selected_mime_part() {
        let raw = concat!(
            "Content-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\n",
            "Content-Type: text/plain; format=flowed; delsp=yes\r\n",
            "Content-Transfer-Encoding: quoted-printable\r\n\r\n",
            "A wo=20\r\nrd\r\n\r\nParagraph\r\n--x--\r\n"
        );
        let body = parse_body(raw.as_bytes());
        let r = crate::reading::readable(&body.text, body.html.as_deref());
        assert_eq!(r.blocks[0].text(), "A word");
        assert_eq!(r.blocks[1].text(), "Paragraph");
    }

    #[test]
    fn bodies_keep_html_and_text() {
        let both = b"From: a@b.c\r\nContent-Type: multipart/alternative; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\nHello plain\r\n--x\r\nContent-Type: text/html\r\n\r\n<p>Hello <b>html</b></p>\r\n--x--\r\n";
        let b = parse_body(both);
        assert_eq!(b.text, "Hello plain");
        assert!(b.html.unwrap().contains("<b>html</b>"));

        let html_only =
            b"From: a@b.c\r\nContent-Type: text/html\r\n\r\n<style>p{}</style><p>One</p><p>Two</p>";
        let b = parse_body(html_only);
        assert_eq!(b.text, "One\n\nTwo");
        assert!(b.html.is_some());

        let text_only = b"From: a@b.c\r\nContent-Type: text/plain\r\n\r\nJust text";
        assert_eq!(
            Body {
                auth: Default::default(),
                ..parse_body(text_only)
            },
            Body {
                text: "Just text".into(),
                ..Body::default()
            }
        );
    }

    #[test]
    fn pictures_inside_the_html_are_kept() {
        let raw = concat!(
            "From: a@b.c\r\n",
            "Content-Type: multipart/related; boundary=\"r\"\r\n\r\n",
            "--r\r\n",
            "Content-Type: text/html\r\n\r\n",
            "<p>Hi <img src=\"cid:logo@studio\"></p>\r\n",
            "--r\r\n",
            "Content-Type: image/png\r\n",
            "Content-ID: <logo@studio>\r\n",
            "Content-Transfer-Encoding: base64\r\n\r\n",
            "cG5n\r\n",
            "--r\r\n",
            "Content-Type: image/png\r\n",
            "Content-ID: <unused@studio>\r\n",
            "Content-Transfer-Encoding: base64\r\n\r\n",
            "cG5n\r\n",
            "--r--\r\n",
        );
        let b = parse_body(raw.as_bytes());
        assert_eq!(
            b.inline,
            [InlineImage {
                cid: "logo@studio".into(),
                mime: "image/png".into(),
                data: b"png".to_vec(),
            }]
        );
        // The one the HTML doesn't show stays an attachment.
        assert_eq!(b.attachments.len(), 1);
    }

    #[test]
    fn an_invite_keeps_its_calendar_part() {
        let raw = concat!(
            "From: g@studio.it\r\nSubject: Invite\r\n",
            "Content-Type: multipart/mixed; boundary=m\r\n\r\n",
            "--m\r\nContent-Type: multipart/alternative; boundary=a\r\n\r\n",
            "--a\r\nContent-Type: text/plain\r\n\r\nSee you Thursday\r\n",
            "--a\r\nContent-Type: text/calendar; charset=UTF-8; method=REQUEST\r\n\r\n",
            "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:x\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
            "--a--\r\n",
            "--m\r\nContent-Type: application/ics; name=\"invite.ics\"\r\n",
            "Content-Disposition: attachment; filename=\"invite.ics\"\r\n\r\n",
            "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:x\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
            "--m--\r\n",
        )
        .as_bytes();
        let b = parse_body(raw);
        assert_eq!(b.text, "See you Thursday");
        assert!(b.calendar.unwrap().contains("UID:x"));
        assert!(b.attachments.iter().any(|a| a.name == "invite.ics"));
        assert_eq!(parse_body(b"Subject: x\r\n\r\nHi").calendar, None);
    }

    #[test]
    fn attachments_are_listed_and_fetched() {
        let raw = concat!(
            "From: a@b.c\r\nSubject: Quote\r\n",
            "Content-Type: multipart/mixed; boundary=m\r\n\r\n",
            "--m\r\nContent-Type: multipart/related; boundary=r\r\n\r\n",
            "--r\r\nContent-Type: text/html\r\n\r\n<p>Hi <img src=\"cid:logo@x\"></p>\r\n",
            "--r\r\nContent-Type: image/png\r\nContent-ID: <logo@x>\r\n",
            "Content-Transfer-Encoding: base64\r\n\r\niVBORw==\r\n",
            "--r--\r\n",
            "--m\r\nContent-Type: application/pdf; name=\"q.pdf\"\r\n",
            "Content-Disposition: attachment; filename=\"../../Quote: final.pdf\"\r\n",
            "Content-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQ=\r\n",
            "--m\r\nContent-Type: message/rfc822\r\n\r\n",
            "From: x@y.z\r\nSubject: Earlier/notes\r\n\r\nOld text\r\n",
            "--m--\r\n",
        )
        .as_bytes();
        let b = parse_body(raw);
        let names: Vec<_> = b.attachments.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Quote_ final.pdf", "notes.eml"]);
        let pdf = &b.attachments[0];
        assert_eq!(pdf.mime, "application/pdf");
        assert_eq!(pdf.size, 8);
        assert_eq!(
            attachment_data(raw, pdf.part).as_deref(),
            Some(&b"%PDF-1.4"[..])
        );
        assert_eq!(b.attachments[1].mime, "message/rfc822");
        // Only attachment parts can be read this way.
        assert_eq!(attachment_data(raw, 0), None);
    }

    #[test]
    fn file_names_stay_in_their_folder() {
        assert_eq!(file_name("..\\..\\boot.ini"), "boot.ini");
        assert_eq!(file_name("/etc/passwd"), "passwd");
        assert_eq!(file_name("..."), "attachment");
        assert_eq!(file_name(".hidden"), "hidden");
        assert_eq!(file_name("a\u{0}b?.txt"), "a_b_.txt");
    }

    #[test]
    fn space_notes_have_a_size_cap_and_a_budget() {
        let mb = 1024 * 1024;
        // None over 16 MiB, then the newest that fit 64 MiB together.
        let wanted = space_notes_within(vec![
            (1, 10 * mb),
            (2, 14 * mb),
            (3, 17 * mb),
            (4, 15 * mb),
            (5, 15 * mb),
            (6, 15 * mb),
            (7, 12 * mb),
        ]);
        assert_eq!(wanted, [4, 5, 6, 7]);
        assert!(space_notes_within(vec![(9, 16 * mb + 1)]).is_empty());
    }

    #[test]
    fn uid_sets_compress_runs() {
        assert_eq!(uid_set(&[10, 9, 7, 3, 2, 1]), "1:3,7,9:10");
        assert_eq!(uid_set(&[5]), "5");
    }

    #[test]
    fn previews_of_cut_parts_are_decoded() {
        let preview = |head: &str, text: &str| {
            let mut raw = head.as_bytes().to_vec();
            raw.extend_from_slice(&text.as_bytes()[..text.len().min(PREVIEW_BYTES)]);
            let raw = close_parts(raw);
            MessageParser::default()
                .parse(&raw)
                .and_then(|m| m.body_preview(PREVIEW_CHARS * 2).map(|v| v.into_owned()))
                .map(|p| clean_preview(&p))
                .unwrap_or_default()
        };
        let head = "Subject: a\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"YY\"\r\n\r\n";
        let b64 = "Q2lhbyBNYXR0ZW8sIGVjY28gbGEgZmF0dHVyYS4=\r\n".repeat(80);
        let text = format!(
            "--YY\r\nContent-Type: multipart/alternative; boundary=XX\r\n\r\n--XX\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{b64}--XX--\r\n--YY--\r\n"
        );
        assert!(preview(head, &text).starts_with("Ciao Matteo, ecco la fattura."));
        let qp = "Ciao Matteo, =C3=A8 tutto ok.\r\n".repeat(100);
        let text = format!(
            "--YY\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n{qp}--YY--\r\n"
        );
        assert!(preview(head, &text).starts_with("Ciao Matteo, è tutto ok."));
        // Whole messages are left as they are.
        let whole = b"Subject: a\r\n\r\nHello".to_vec();
        assert_eq!(close_parts(whole.clone()), whole);
    }

    #[test]
    fn previews_come_from_the_html_as_the_reader_shows_it() {
        let raw = concat!(
            "From: Shop <shop@example.com>\r\n",
            "Subject: Hi\r\n",
            "Content-Type: multipart/alternative; boundary=\"b\"\r\n\r\n",
            "--b\r\nContent-Type: text/plain\r\n\r\n",
            "<!--[if !mso]><!--> [View in Your browser](https://x.example.com/v)\r\n",
            "--b\r\nContent-Type: text/html\r\n\r\n",
            "<html><body><!--[if !mso]><!--><p>Your account</p><p>If this was you, relax.</p>",
            "</body></html>\r\n--b--\r\n",
        );
        let m = MessageParser::default().parse(raw.as_bytes()).unwrap();
        assert_eq!(preview_of(&m), "Your account If this was you, relax.");
    }

    #[test]
    fn cut_html_parts_are_decoded_whole_lines_only() {
        let part = HtmlPart {
            section: "1.2".into(),
            charset: Some("iso-8859-1".into()),
            encoding: Some("quoted-printable"),
        };
        let data = b"<p>Caff=E8 pronto.</p>\r\n<p>Altro=E";
        assert_eq!(part.decode(data, true).trim(), "<p>Caff\u{e8} pronto.</p>");
        assert!(part.decode(b"<p>Fine</p>", false).contains("Fine"));
    }

    #[test]
    fn previews_drop_lines_drawn_with_one_sign() {
        assert_eq!(
            clean_preview("==========\nAmazon Music\n----------\nNew this week ***"),
            "Amazon Music New this week"
        );
        assert_eq!(clean_preview("Wait... 3-2-1 -> go"), "Wait... 3-2-1 -> go");
        assert_eq!(
            clean_preview(
                "Watch it here: https://shotdeck.example/v?id=12&utm=x <www.shotdeck.example> now"
            ),
            "Watch it here: now"
        );
    }

    #[test]
    fn previews_drop_quotes_and_extra_space() {
        let text = "Hi Julia,\n\n  the new   version is attached.\n> old reply\nThanks";
        assert_eq!(
            clean_preview(text),
            "Hi Julia, the new version is attached. Thanks"
        );
        let long = "word ".repeat(100);
        assert!(clean_preview(&long).chars().count() <= PREVIEW_CHARS);
    }

    #[test]
    fn previews_skip_style_sheets() {
        let text = "blockquote:before { content: none !important; }\n\
                    blockquote:after { content: none !important; } q:before, q:after { quotes: none; }\n\
                    @media only screen and (max-width: 600px) { .wrap { width: 100% !important; } }\n\
                    /* footer */ Wordfence activity for your site.";
        assert_eq!(clean_preview(text), "Wordfence activity for your site.");
        // Cut inside a rule: nothing to show yet.
        assert_eq!(clean_preview("p { margin: 0; } td { padding"), "");
        // Braces in words stay.
        assert_eq!(
            clean_preview("Hi {name}, your code is {1234}"),
            "Hi {name}, your code is {1234}"
        );
        assert_eq!(
            clean_preview("Note: the total {see below: 12 EUR}"),
            "Note: the total {see below: 12 EUR}"
        );
    }

    #[test]
    fn previews_drop_invisible_padding() {
        let pad = "\u{034F}\u{200C}\u{00A0}".repeat(150);
        let text = format!("Guarda le scelte degli altri {pad}");
        assert_eq!(clean_preview(&text), "Guarda le scelte degli altri");
        // A long part is not cut with dots that would read as a word.
        let raw = format!(
            "Subject: a\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n7% di sconto {pad} {}",
            "parola ".repeat(80)
        );
        let m = MessageParser::default().parse(raw.as_bytes()).unwrap();
        let preview = clean_preview(&m.body_preview(usize::MAX).unwrap());
        assert!(preview.starts_with("7% di sconto parola"), "{preview}");
        assert!(!preview.contains("..."), "{preview}");
    }

    #[test]
    fn a_throttled_login_is_offline_not_a_rejection() {
        assert!(ImapError::Throttled("busy".into()).is_offline());
        assert!(!ImapError::Auth.is_offline());
        assert_eq!(
            ImapError::Throttled("try again later".into()).to_string(),
            "the server is busy and will not accept the login just now: try again later"
        );
    }

    #[test]
    fn the_login_reply_says_denied_or_busy() {
        let no = |t: &str| async_imap::error::Error::No(t.to_owned());
        // Only wrong credentials end the account for good.
        for t in [
            "AUTHENTICATIONFAILED",
            "Invalid username or password",
            "No such user",
            "wrong password",
            "Authentication failed (temporary error)",
            "Unknown user",
        ] {
            assert!(matches!(classify_login(no(t)), ImapError::Auth), "{t}");
        }
        // A server that will take the login again later.
        for t in [
            "Too many login attempts. Please try again in a few minutes.",
            "Rate limit exceeded, try later",
            "Server is down for maintenance",
            "Service temporarily unavailable",
            "Internal error: overload",
            "System busy",
        ] {
            assert!(
                matches!(classify_login(no(t)), ImapError::Throttled(_)),
                "{t}"
            );
        }
        // Anything else stays a protocol problem, as does any non-NO error.
        assert!(matches!(
            classify_login(no("Bogus reason")),
            ImapError::Protocol(_)
        ));
        assert!(matches!(
            classify_login(async_imap::error::Error::ConnectionLost),
            ImapError::Protocol(_)
        ));
    }

    /// The quadratic pass, as it used to be, to prove the linear one does
    /// the same byte for byte.
    fn close_parts_slow(mut raw: Vec<u8>) -> Vec<u8> {
        let boundaries = boundaries(&raw);
        if boundaries.is_empty() {
            return raw;
        }
        if let Some(end) = raw.iter().rposition(|&b| b == b'\n') {
            raw.truncate(end + 1);
        }
        for b in boundaries.iter().rev() {
            let closer = format!("\r\n--{b}--\r\n");
            let open = format!("--{b}--");
            if !raw.windows(open.len()).any(|w| w == open.as_bytes()) {
                raw.extend_from_slice(closer.as_bytes());
            }
        }
        raw
    }

    #[test]
    fn the_marker_scan_is_byte_identical_to_the_old_window() {
        let raw = b"no dashes here at all";
        assert!(!contains(raw, b"--aa--"));
        assert!(contains(b"x--aa--y", b"--aa--"));
        // Near misses do not count, and the marker must fit whole.
        assert!(!contains(b"x--aa-x", b"--aa--"));
        assert!(!contains(b"--aa-", b"--aa--"));
        assert!(contains(b"--aa--", b"--aa--"));
        assert!(contains(b"anything", b""));
    }

    #[test]
    fn the_boundary_scan_keeps_the_old_output() {
        // Nested parts, cut in the middle of a line: both boundaries are
        // still open.
        let nested = format!(
            concat!(
                "From: Shop <shop@example.com>\r\n",
                "Subject: Hi\r\n",
                "Content-Type: multipart/mixed; boundary=\"aa\"\r\n\r\n",
                "--aa\r\n",
                "Content-Type: multipart/alternative; boundary=bb\r\n\r\n",
                "--bb\r\nContent-Type: text/plain\r\n\r\nPlain text part\r\n",
                "--bb\r\nContent-Type: text/html\r\n\r\n",
                "<html><body><p>first line</p>\r\n",
                "<p>second line with a long run {}",
            ),
            "word ".repeat(2000)
        );
        // One boundary already closed, the other not: only the open one
        // gets a closer, and the one appended earlier is seen by the
        // later check.
        let half_closed = format!(
            concat!(
                "Subject: a\r\n",
                "Content-Type: multipart/mixed; boundary=aa\r\n\r\n",
                "--aa\r\n",
                "Content-Type: multipart/alternative; boundary=bb\r\n\r\n",
                "--bb\r\nContent-Type: text/plain\r\n\r\nHi\r\n--bb--\r\n",
                "--aa\r\nContent-Type: text/html\r\n\r\n",
                "<html><body><p>line</p>\r\n",
                "<p>cut mid {}",
            ),
            "dash ".repeat(2000)
        );
        // Dashes that only look like a boundary: the closer is still due.
        let lookalike = format!(
            concat!(
                "Subject: a\r\n",
                "Content-Type: multipart/mixed; boundary=aa\r\n\r\n",
                "--aa\r\n",
                "Content-Type: multipart/alternative; boundary=bb\r\n\r\n",
                "--bb\r\nContent-Type: text/plain\r\n\r\n",
                "dashes --bb- and --bb-x here {}\r\n",
                "--aa\r\nsecond part, cut",
            ),
            "filler ".repeat(2000)
        );
        for body in [nested, half_closed, lookalike] {
            let raw = body.into_bytes();
            assert_eq!(close_parts_slow(raw.clone()), close_parts(raw));
        }
        // And the nested one does get both closers, inner first.
        let whole = format!(
            concat!(
                "Subject: a\r\nContent-Type: multipart/mixed; boundary=aa\r\n\r\n",
                "--aa\r\nContent-Type: multipart/alternative; boundary=bb\r\n\r\n",
                "--bb\r\nContent-Type: text/plain\r\n\r\nHi\r\n--bb--\r\n",
                "--aa\r\nContent-Type: text/html\r\n\r\n<html><body><p>line</p>\r\n",
                "<p>open {}",
            ),
            "filler ".repeat(2000)
        );
        assert!(close_parts(whole.into_bytes()).ends_with(b"\r\n--aa--\r\n"));
    }
}
