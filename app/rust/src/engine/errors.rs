//! Engine errors as the app sees them.

use piuma_core::imap::ImapError;
use piuma_core::jmap::JmapError;
use piuma_core::remote::RemoteError;
use piuma_core::smtp::SendError;

use crate::api::engine::{EngineError, ErrorKind};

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

impl From<RemoteError> for EngineError {
    fn from(e: RemoteError) -> Self {
        match e {
            RemoteError::Imap(e) => e.into(),
            RemoteError::Jmap(e) => e.into(),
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
