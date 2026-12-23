//! Connecting and logging in: the greeting, TLS, the password or OAuth
//! sign-in, and what a refusal means.

use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

use crate::auth::{sasl_initial, sasl_name, Credential, ImapSasl};
use crate::model::Security;
use crate::oauth::{Mechanism, TokenError};
use crate::tls::Pin;

use super::{Connection, ImapConfig, ImapError, Io, Result, Session, Timing, RESPONSE_BUDGET};

/// Checks that the settings work: connects, logs in and logs out.
pub async fn check_login(cfg: &ImapConfig) -> Result<()> {
    Connection::open(cfg).await?.logout().await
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

    pub fn supports_idle(&self) -> bool {
        self.idle
    }

    pub async fn logout(mut self) -> Result<()> {
        self.session()?.logout().await?;
        Ok(())
    }
}

/// A `NO` to LOGIN is either a final refusal of the credentials or a
/// temporary one: only the first one ends the account, the other keeps the
/// watcher alive to try again.
pub(super) fn classify_login(e: async_imap::error::Error) -> ImapError {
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
pub(super) fn append_limit(caps: &async_imap::types::Capabilities) -> Option<u64> {
    caps.iter().find_map(|c| match c {
        async_imap::types::Capability::Atom(a) => a
            .strip_prefix("APPENDLIMIT=")
            .or_else(|| a.strip_prefix("appendlimit="))
            .and_then(|n| n.parse().ok()),
        _ => None,
    })
}
