//! IMAP: connect to a server, mirror one folder into the local database and
//! wait for changes with IDLE.
//!
//! The sync is offline-first: the database is the source the app draws from,
//! and every sync brings it in line with the server in three steps (forget
//! what was deleted, download what is new, refresh flags).

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};

use crate::auth::Login;
use crate::model::AccountId;
use crate::store::{Store, StoreError};

mod attachments;
mod changes;
mod fetch_message;
mod folder_names;
mod folder_search;
mod folders;
mod login;
mod message_body;
mod preview_line;
mod space_notes;
mod summary;
mod sync_round;
#[cfg(test)]
mod tests;
mod uid_commands;
mod watcher;

pub use crate::model::Security;
pub use attachments::{attachment_data, decode_part, file_name, listed_files};
pub(crate) use attachments::{attachment_data_checked, LEGACY_PART_ID};
pub use changes::{snooze_keyword, EmptyLimit};
pub use fetch_message::{bare_message_id, Whole};
#[cfg(test)]
pub(crate) use folder_names::{inside_inbox, is_space_folder, own_folders, Listed};
pub use folder_names::{utf7_decode, utf7_encode, FolderRole};
pub use folder_search::FolderFound;
pub use login::check_login;
#[cfg(test)]
pub(crate) use message_body::parse_body_whole;
pub use message_body::{parse_body, parse_draft};
pub(crate) use preview_line::{clean_preview, reader_preview};
pub use sync_round::{Round, SyncReport, ROUND};
pub(crate) use sync_round::{
    FILES_LOOK, INBOX_BODIES, INBOX_BYTES, NEWSLETTER_BODIES, NEWSLETTER_BYTES, VAULT_BODIES,
    VAULT_BYTES, VAULT_LOOK,
};
pub use watcher::{watch, watch_timed, WatchEvent, FOLDERS_EVERY, IDLE_RENEW};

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
/// Messages fetched per round trip while downloading a folder.
const BATCH: usize = 250;

impl Connection {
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

    fn session(&mut self) -> Result<&mut Session> {
        self.session.as_mut().ok_or(ImapError::Protocol(
            async_imap::error::Error::ConnectionLost,
        ))
    }
}

fn lock(store: &Mutex<Store>) -> std::sync::MutexGuard<'_, Store> {
    store.lock().unwrap_or_else(|e| e.into_inner())
}
