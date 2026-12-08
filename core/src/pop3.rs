//! POP3 (RFC 1939, 2449, 2595, 5034): a small client for servers that keep
//! only an inbox. One [`Session`] is one visit to the mailbox: connect,
//! sign in, list, download, mark for deletion, and [`Session::quit`].
//!
//! What the client holds to, whatever the server says:
//!
//! - **TLS only.** [`Security::Tls`] is TLS from the first byte (995);
//!   [`Security::StartTls`] needs `STLS` in the server's `CAPA` and stops
//!   before any credential when it is missing or refused: an attacker who
//!   strips it gets nothing, and there is no fallback to plain text.
//!   [`Security::None`] is refused outside debug and test builds, and even
//!   there only for a loopback address.
//! - **The upgrade starts clean.** Bytes the server sent after its `+OK` to
//!   `STLS` are never read as answers from inside TLS (the connection is
//!   dropped), and what `CAPA` said before TLS is thrown away.
//! - **Signing in** picks, among what the server offers: an OAuth token
//!   (`XOAUTH2`, `OAUTHBEARER`) for accounts that sign in with a provider,
//!   else `SCRAM-SHA-256`, `PLAIN`, `USER`/`PASS`, and `LOGIN` only when
//!   nothing else is offered. `APOP` is never used.
//! - **`UIDL` is required**: the inbox is kept by those ids, so a server
//!   without them is refused at sign-in ([`Pop3Error::NoUidl`]).
//! - **Deletions happen only at a clean `QUIT`.** `DELE` marks; a session
//!   dropped without [`Session::quit`] deletes nothing, as POP3 says.
//! - **Bounded reading.** Status and listing lines are at most
//!   [`LINE_MAX`] bytes; listings are read one line at a time (only the
//!   `UIDL`s are held, packed, to find repeated ones), and can't name a
//!   message the mailbox didn't have ([`LISTING_MAX`] entries at most,
//!   never more than `STAT` counted);
//!   `CAPA` is read up to [`CAPA_LINES`] lines. A `UIDL` RFC 1939 doesn't
//!   allow, or one listed twice, is left out: never downloaded, never
//!   deleted. A body is cut at the limit the caller gives
//!   ([`AUTO_DOWNLOAD_MAX`], [`MESSAGE_MAX`] at most) while it streams in,
//!   whatever `LIST` claimed; `TOP n 0` keeps [`HEADERS_MAX`] bytes. Any
//!   broken answer ends the session: nothing more is sent on it, `QUIT`
//!   included.
//! - **No downgrade.** Another way of signing in is tried only when the
//!   server refuses the mechanism itself, before any secret was sent; a
//!   refused password, a SCRAM exchange gone wrong or a response code ends
//!   the sign-in. A user name, password or token with CR, LF or NUL is
//!   never sent.
//! - **Deadlines**: 15 s to connect, a minute for the whole sign-in, and a
//!   minute of silence while any answer is awaited (a long download that
//!   keeps arriving is fine).

use std::fmt;
use std::net::IpAddr;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

use aws_lc_rs::{hmac, pbkdf2};
use base64::Engine as _;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use zeroize::Zeroizing;

use crate::auth::{sasl_abort, sasl_initial_base64, sasl_name, Credential, Login};
use crate::oauth::{Mechanism, TokenError};
use crate::tls::Pin;
use crate::watchdog::{Limits, Watched};

pub use crate::model::Security;

/// The longest status or listing line read (RFC 1939 allows 512 bytes;
/// some servers say more in their greeting or their errors).
pub const LINE_MAX: usize = 8 * 1024;
/// Messages up to this size (by `LIST`) are downloaded on their own;
/// larger ones wait for the person to ask.
pub const AUTO_DOWNLOAD_MAX: u64 = 25 * 1024 * 1024;
/// The largest message downloaded at all, even when asked for: the
/// engine's ceiling for any whole message ([`crate::guard::MESSAGE_MAX`]).
pub const MESSAGE_MAX: u64 = crate::guard::MESSAGE_MAX as u64;
/// The most of a `TOP n 0` (a message's header) kept; the rest of the
/// answer is read and dropped, up to [`MESSAGE_MAX`].
pub const HEADERS_MAX: u64 = 256 * 1024;
/// Lines of a `CAPA` answer read at most.
pub const CAPA_LINES: usize = 64;
/// Entries of a `UIDL` or `LIST` answer read at most (and never more than
/// `STAT` counted).
pub const LISTING_MAX: u32 = 1_000_000;
/// A first download of a big mailbox is cut into sessions of at most this
/// many messages…
pub const SESSION_MESSAGES: usize = 500;
/// …or this long, so progress and deletions are saved often and the
/// server's lock on the mailbox is let go.
pub const SESSION_TIME: Duration = Duration::from_secs(10 * 60);

/// The longest command sent (RFC 2449 section 4); a longer `AUTH` sends its
/// first message after the server's go-ahead instead (RFC 5034 section 4).
const COMMAND_MAX: usize = 255;
/// The longest unique-id (RFC 1939 section 7).
const UIDL_MAX: usize = 70;
/// What one command may bring back, as the stream counts it: a listing of
/// a few million messages, or the largest message and its lines around.
const RESPONSE_BUDGET: u64 = 256 * 1024 * 1024;
/// SCRAM iterations a server may ask for: fewer is too weak (RFC 7677
/// asks for 4096 at least), more would keep the device busy for seconds.
const SCRAM_ITERATIONS: std::ops::RangeInclusive<u32> = 4_096..=600_000;
/// The longest SCRAM salt taken.
const SCRAM_SALT_MAX: usize = 1024;

/// How to reach the account's POP3 server.
#[derive(Clone)]
pub struct Pop3Config {
    pub host: String,
    pub port: u16,
    pub security: Security,
    pub username: String,
    /// The password or OAuth sign-in, and the certificates trusted.
    pub login: Login,
}

impl fmt::Debug for Pop3Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pop3Config")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("security", &self.security)
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Pop3Error {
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
    /// The account asks for STARTTLS and the server did not offer it, or
    /// refused it: nothing else was sent.
    #[error("the server did not offer a secure connection, so nothing was sent")]
    NoStartTls,
    /// A connection without TLS, outside a test with a local server.
    #[error("POP3 is only used over a secure connection")]
    Insecure,
    #[error("the server rejected the user name or password")]
    Auth,
    /// The user name, password or token holds CR, LF or NUL: nothing was
    /// sent.
    #[error("the user name or password holds a character that can't be sent")]
    Unsendable,
    /// The OAuth provider could not give a token just now.
    #[error("could not get a sign-in token: {0}")]
    TokenUnavailable(String),
    /// The server will take the login later (`[SYS/TEMP]`,
    /// `[LOGIN-DELAY]`, or its words say so).
    #[error("the server is busy and will not accept the login just now: {0}")]
    Throttled(String),
    /// Another client holds the mailbox (`[IN-USE]`): try again later.
    #[error("another app is reading this mailbox just now: {0}")]
    InUse(String),
    /// The server keeps no stable ids for its messages.
    #[error("the server does not give its messages stable ids (UIDL)")]
    NoUidl,
    /// The server offers no way to sign in that the app uses.
    #[error("the server offers no way to sign in that the app uses")]
    NoMechanism,
    #[error("the server stopped answering")]
    TimedOut,
    #[error("the message is larger than the app downloads")]
    TooLarge,
    #[error("the message is no longer on the server")]
    Gone,
    /// `-ERR` to a command, with what the server said.
    #[error("the server refused: {0}")]
    Refused(String),
    /// An answer that is not POP3, or breaks its rules.
    #[error("POP3: {0}")]
    Protocol(String),
    /// The connection closed or failed in the middle, or was given up
    /// after an earlier broken answer.
    #[error("the connection was lost: {0}")]
    Lost(String),
}

impl Pop3Error {
    /// The server could not be reached, or is busy for now, rather than
    /// the login being refused for good.
    pub fn is_offline(&self) -> bool {
        matches!(
            self,
            Pop3Error::Connect { .. }
                | Pop3Error::Throttled(_)
                | Pop3Error::InUse(_)
                | Pop3Error::TokenUnavailable(_)
                | Pop3Error::TimedOut
                | Pop3Error::Lost(_)
        )
    }
}

pub type Result<T> = std::result::Result<T, Pop3Error>;

/// How long the connection waits on the server. [`Timing::default`]
/// everywhere but in tests, which shorten it.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// To reach one of the server's addresses.
    pub connect: Duration,
    /// For the whole of connecting, the greeting, TLS and the login.
    pub open: Duration,
    /// Silence allowed while the greeting, TLS or the login is awaited.
    pub handshake_stall: Duration,
    /// Silence allowed while any later answer is awaited.
    pub command_stall: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            connect: Duration::from_secs(15),
            open: Duration::from_secs(60),
            handshake_stall: Duration::from_secs(30),
            command_stall: Duration::from_secs(60),
        }
    }
}

/// How the session signed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// `XOAUTH2` or `OAUTHBEARER`, with a provider's token.
    OAuth,
    ScramSha256,
    Plain,
    /// `USER` and `PASS`.
    User,
    /// SASL `LOGIN`, only when nothing else is offered.
    Login,
}

/// What the server said it can do (`CAPA`, RFC 2449), after TLS and after
/// signing in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capabilities {
    lines: Vec<String>,
}

impl Capabilities {
    fn parse(lines: Vec<String>) -> Self {
        Capabilities { lines }
    }

    /// Whether the server named `name` (`UIDL`, `TOP`, `STLS`…).
    pub fn has(&self, name: &str) -> bool {
        self.lines.iter().any(|l| {
            l.split_ascii_whitespace()
                .next()
                .is_some_and(|w| w.eq_ignore_ascii_case(name))
        })
    }

    /// Whether `SASL` lists `mechanism`.
    pub fn sasl(&self, mechanism: &str) -> bool {
        self.lines.iter().any(|l| {
            let mut words = l.split_ascii_whitespace();
            words.next().is_some_and(|w| w.eq_ignore_ascii_case("SASL"))
                && words.any(|m| m.eq_ignore_ascii_case(mechanism))
        })
    }

    fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

/// The mailbox at a glance (`STAT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat {
    pub count: u32,
    /// Bytes, as the server counts them.
    pub size: u64,
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// One answer's first line.
#[derive(Debug, PartialEq, Eq)]
enum Reply {
    Ok(String),
    Err(String),
    /// `+ ` during `AUTH`: the server's challenge, still base64.
    More(String),
}

/// A connection, with its own reading rules.
struct Conn<S> {
    io: BufReader<S>,
    /// An answer broke: nothing more is sent on this connection.
    broken: bool,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Conn<S> {
    fn new(stream: S) -> Self {
        Conn {
            io: BufReader::with_capacity(LINE_MAX, stream),
            broken: false,
        }
    }

    /// Notes a failure that leaves the connection in an unknown place.
    fn broke<T>(&mut self, result: Result<T>) -> Result<T> {
        if result.is_err() {
            self.broken = true;
        }
        result
    }

    async fn send(&mut self, line: &str) -> Result<()> {
        if self.broken {
            return Err(Pop3Error::Lost("given up after a broken answer".to_owned()));
        }
        // A user name with a line break would be a second command.
        if line.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0)) {
            return Err(Pop3Error::Protocol(
                "a command can't hold a line break".to_owned(),
            ));
        }
        let mut data = Zeroizing::new(Vec::with_capacity(line.len() + 2));
        data.extend_from_slice(line.as_bytes());
        data.extend_from_slice(b"\r\n");
        let sent = async {
            self.io.write_all(&data).await?;
            self.io.flush().await
        }
        .await
        .map_err(io_error);
        self.broke(sent)
    }

    /// One line, without its CRLF (a bare LF is taken too).
    async fn line(&mut self) -> Result<Vec<u8>> {
        let read = self.line_now().await;
        self.broke(read)
    }

    async fn line_now(&mut self) -> Result<Vec<u8>> {
        let mut line = Vec::new();
        loop {
            let buf = self.io.fill_buf().await.map_err(io_error)?;
            if buf.is_empty() {
                return Err(Pop3Error::Lost("the server closed the connection".into()));
            }
            let (take, end) = match buf.iter().position(|&b| b == b'\n') {
                Some(i) => (i, true),
                None => (buf.len(), false),
            };
            if line.len() + take > LINE_MAX {
                return Err(Pop3Error::Protocol("a line is too long".to_owned()));
            }
            line.extend_from_slice(&buf[..take]);
            self.io.consume(take + usize::from(end));
            if end {
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(line);
            }
        }
    }

    async fn reply(&mut self) -> Result<Reply> {
        let line = self.line().await?;
        let parsed = parse_reply(&line);
        self.broke(parsed)
    }

    async fn command(&mut self, line: &str) -> Result<Reply> {
        self.send(line).await?;
        self.reply().await
    }

    /// The lines of a multi-line answer, dot-unstuffed, up to the lone
    /// `.`; more than `max` of them breaks the connection.
    async fn listing(
        &mut self,
        max: usize,
        mut each: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        let read = async {
            let mut n = 0usize;
            loop {
                let line = self.line_now().await?;
                if line == b"." {
                    return Ok(());
                }
                n += 1;
                if n > max {
                    return Err(Pop3Error::Protocol("a listing is too long".to_owned()));
                }
                let line = line.strip_prefix(b".").unwrap_or(&line);
                each(line)?;
            }
        }
        .await;
        self.broke(read)
    }

    /// A message (or its header), dot-unstuffed, with its CRLFs as sent.
    /// The first `keep` bytes are kept and the rest read and dropped; past
    /// `limit` bytes, counted as they arrive, the read stops with
    /// [`Pop3Error::TooLarge`]. Lines of any length are taken, a piece at
    /// a time, so a body is never more than `keep` in memory.
    async fn body(&mut self, keep: u64, limit: u64) -> Result<Vec<u8>> {
        let read = self.body_now(keep, limit).await;
        self.broke(read)
    }

    async fn body_now(&mut self, keep: u64, limit: u64) -> Result<Vec<u8>> {
        // RFC 1939 section 3: lines end with CRLF, a line starts only after
        // one, and only CRLF "." CRLF ends the answer. A bare LF or CR is
        // the line's own: a message holding "\n.\r\n" (passed through by
        // a server that doesn't fix bare LFs) never ends the answer early,
        // so what follows it is never read as the server's next reply.
        #[derive(Clone, Copy)]
        enum At {
            /// The first byte, or right after CRLF.
            LineStart,
            Middle,
            /// A CR, not at the start of a line.
            Cr,
            /// A `.` at the start of a line.
            Dot,
            /// `.` and CR at the start of a line.
            DotCr,
        }
        let keep = usize::try_from(keep.min(limit)).unwrap_or(usize::MAX);
        let mut out = Vec::new();
        // Every byte of the message, kept or not.
        let mut seen = 0u64;
        let mut take = |out: &mut Vec<u8>, data: &[u8]| {
            seen += data.len() as u64;
            let room = keep.saturating_sub(out.len());
            out.extend_from_slice(&data[..data.len().min(room)]);
            seen
        };
        let mut at = At::LineStart;
        loop {
            let buf = self.io.fill_buf().await.map_err(io_error)?;
            if buf.is_empty() {
                return Err(Pop3Error::Lost("the message was cut short".to_owned()));
            }
            let mut i = 0;
            let mut done = false;
            while i < buf.len() {
                match at {
                    At::LineStart => match buf[i] {
                        b'.' => {
                            at = At::Dot;
                            i += 1;
                        }
                        b'\r' => {
                            take(&mut out, b"\r");
                            at = At::Cr;
                            i += 1;
                        }
                        _ => at = At::Middle,
                    },
                    At::Middle => match buf[i..].iter().position(|&b| b == b'\r') {
                        Some(p) => {
                            take(&mut out, &buf[i..=i + p]);
                            i += p + 1;
                            at = At::Cr;
                        }
                        None => {
                            take(&mut out, &buf[i..]);
                            i = buf.len();
                        }
                    },
                    At::Cr => {
                        if buf[i] == b'\n' {
                            take(&mut out, b"\n");
                            i += 1;
                            at = At::LineStart;
                        } else {
                            // A bare CR: the line goes on (and a second CR
                            // is looked at again, for "\r\r\n").
                            at = At::Middle;
                        }
                    }
                    // Not the end: the dot goes (`..` stands for `.`, and
                    // RFC 1939 section 3 drops it from any other line too),
                    // what follows is the line's own, ".\n" included.
                    At::Dot => {
                        if buf[i] == b'\r' {
                            at = At::DotCr;
                            i += 1;
                        } else {
                            at = At::Middle;
                        }
                    }
                    At::DotCr => {
                        if buf[i] == b'\n' {
                            i += 1;
                            done = true;
                            break;
                        }
                        // `.` CR and more: not the end, the CR is the
                        // line's own (and may start a CRLF).
                        take(&mut out, b"\r");
                        at = At::Cr;
                    }
                }
                if take(&mut out, &[]) > limit {
                    return Err(Pop3Error::TooLarge);
                }
            }
            self.io.consume(i);
            if done {
                return Ok(out);
            }
        }
    }
}

fn parse_reply(line: &[u8]) -> Result<Reply> {
    let text = |rest: &[u8]| String::from_utf8_lossy(rest).trim().to_owned();
    if let Some(rest) = line.strip_prefix(b"+OK") {
        if rest.is_empty() || rest[0] == b' ' {
            return Ok(Reply::Ok(text(rest)));
        }
    }
    if let Some(rest) = line.strip_prefix(b"-ERR") {
        if rest.is_empty() || rest[0] == b' ' {
            return Ok(Reply::Err(text(rest)));
        }
    }
    if line == b"+" {
        return Ok(Reply::More(String::new()));
    }
    if let Some(rest) = line.strip_prefix(b"+ ") {
        return Ok(Reply::More(text(rest)));
    }
    Err(Pop3Error::Protocol("an answer that is not POP3".to_owned()))
}

/// The stream's own failures by name: silence, too much, or a break.
fn io_error(e: std::io::Error) -> Pop3Error {
    if crate::watchdog::stalled(&e) {
        Pop3Error::TimedOut
    } else if crate::watchdog::overflowed(&e) {
        Pop3Error::TooLarge
    } else {
        Pop3Error::Lost(e.to_string())
    }
}

/// A response code POP3 defines (RFC 2449 section 8, RFC 3206).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Code {
    InUse,
    LoginDelay,
    SysTemp,
    SysPerm,
    Auth,
}

/// The response code at the start of an `-ERR` text. Codes are
/// hierarchical (`SYS/TEMP/…`): one is known by its name or by its name
/// followed by `/`. A bracket POP3 doesn't define (`[1024] Invalid
/// password`) is no code.
fn code(text: &str) -> Option<Code> {
    let rest = text.strip_prefix('[')?;
    let end = rest.find(']')?;
    let found = rest[..end].to_ascii_uppercase();
    let is = |name: &str| {
        found
            .strip_prefix(name)
            .is_some_and(|more| more.is_empty() || more.starts_with('/'))
    };
    [
        ("IN-USE", Code::InUse),
        ("LOGIN-DELAY", Code::LoginDelay),
        ("SYS/TEMP", Code::SysTemp),
        ("SYS/PERM", Code::SysPerm),
        ("AUTH", Code::Auth),
    ]
    .into_iter()
    .find_map(|(name, code)| is(name).then_some(code))
}

/// An `-ERR` to a command, by its response code.
fn refusal(text: String) -> Pop3Error {
    match code(&text) {
        Some(Code::InUse) => Pop3Error::InUse(text),
        Some(Code::LoginDelay | Code::SysTemp) => Pop3Error::Throttled(text),
        Some(Code::Auth) => Pop3Error::Auth,
        Some(Code::SysPerm) | None => Pop3Error::Refused(text),
    }
}

/// An `-ERR` to a message's number: gone, unless the code says more.
fn message_refusal(text: String) -> Pop3Error {
    match code(&text) {
        Some(_) => refusal(text),
        None => Pop3Error::Gone,
    }
}

/// Words that say another client holds the mailbox.
const IN_USE: &[&str] = &["in use", "in-use", "locked", "lock "];
/// Words that say the server will take the login again later.
const BUSY: &[&str] = &[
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

/// An `-ERR` without a code that still says what it is: a mailbox someone
/// else holds, or a busy server, told apart by their words.
fn by_words(text: &str) -> Option<Pop3Error> {
    let lowered = text.to_ascii_lowercase();
    if IN_USE.iter().any(|w| lowered.contains(w)) {
        Some(Pop3Error::InUse(text.to_owned()))
    } else if BUSY.iter().any(|w| lowered.contains(w)) {
        Some(Pop3Error::Throttled(text.to_owned()))
    } else {
        None
    }
}

/// An `-ERR` to signing in. With a code it says what it is; without one,
/// a mailbox someone else holds and a busy server are told apart by their
/// words, and everything else is a refused password.
fn login_refusal(text: String) -> Pop3Error {
    if code(&text).is_some() {
        return refusal(text);
    }
    by_words(&text).unwrap_or(Pop3Error::Auth)
}

fn token_error(e: TokenError) -> Pop3Error {
    match e {
        TokenError::Rejected(_) => Pop3Error::Auth,
        TokenError::Offline(why) => Pop3Error::TokenUnavailable(why),
    }
}

/// Plain connections only for a test server on this machine, and only in
/// debug and test builds.
fn check_security(cfg: &Pop3Config) -> Result<()> {
    if cfg.security != Security::None {
        return Ok(());
    }
    let local = cfg.host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if local && cfg!(any(test, debug_assertions, feature = "test-support")) {
        Ok(())
    } else {
        Err(Pop3Error::Insecure)
    }
}

async fn tls<T>(host: &str, pins: &[Pin], stream: T) -> Result<tokio_rustls::client::TlsStream<T>>
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    crate::tls::connect(host, pins, stream)
        .await
        .map_err(|f| match f {
            crate::tls::Failure::Certificate(r) => Pop3Error::Certificate(r),
            crate::tls::Failure::Stalled => Pop3Error::TimedOut,
            crate::tls::Failure::Other(e) => Pop3Error::Tls(e),
        })
}

/// Connects to the first of the host's addresses that answers, each given
/// `each` to do so.
async fn connect(host: &str, port: u16, each: Duration) -> Result<TcpStream> {
    let failed = |source| Pop3Error::Connect {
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

async fn greeting<S: AsyncRead + AsyncWrite + Unpin>(conn: &mut Conn<S>) -> Result<()> {
    // An APOP timestamp in it is ignored: APOP is never used.
    match conn.reply().await? {
        Reply::Ok(_) => Ok(()),
        // Nothing was sent yet: never a refused password.
        Reply::Err(text) => Err(match code(&text) {
            Some(Code::InUse) => Pop3Error::InUse(text),
            Some(Code::LoginDelay | Code::SysTemp) => Pop3Error::Throttled(text),
            Some(Code::Auth | Code::SysPerm) => Pop3Error::Refused(text),
            None => by_words(&text).unwrap_or(Pop3Error::Refused(text)),
        }),
        Reply::More(_) => conn.broke(Err(Pop3Error::Protocol(
            "a greeting that is not POP3".to_owned(),
        ))),
    }
}

/// `CAPA`; a server that predates it (`-ERR`) can do nothing optional.
async fn capa<S: AsyncRead + AsyncWrite + Unpin>(conn: &mut Conn<S>) -> Result<Capabilities> {
    match conn.command("CAPA").await? {
        Reply::Ok(_) => {
            let mut lines = Vec::new();
            conn.listing(CAPA_LINES, |l| {
                lines.push(String::from_utf8_lossy(l).trim().to_owned());
                Ok(())
            })
            .await?;
            Ok(Capabilities::parse(lines))
        }
        Reply::Err(_) => Ok(Capabilities::default()),
        Reply::More(_) => conn.broke(Err(unexpected())),
    }
}

fn unexpected() -> Pop3Error {
    Pop3Error::Protocol("an answer out of place".to_owned())
}

fn b64(data: &[u8]) -> Zeroizing<String> {
    Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(data))
}

fn unb64(text: &str) -> Result<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(text.trim())
        .map_err(|_| Pop3Error::Protocol("a challenge that is not base64".to_owned()))
}

/// An `-ERR` to `AUTH mechanism`, before anything of the account was
/// sent. Without a response code, and without words of a held mailbox or
/// a busy server, it refuses the mechanism, and the next may be tried;
/// otherwise (`[AUTH]`, `[IN-USE]`, `[SYS/TEMP]`, "mailbox locked"…) it is
/// about the account or the server, and ends the sign-in: never a reason
/// to try a weaker way.
fn mechanism_refusal(text: String) -> Result<Tried> {
    if code(&text).is_some() {
        return Err(refusal(text));
    }
    match by_words(&text) {
        Some(e) => Err(e),
        None => Ok(Tried::Unsupported),
    }
}

/// Refuses, before anything is sent, a user name, password or token with
/// CR, LF or NUL: in a command it would end the line, and inside SASL
/// `PLAIN` a NUL would split the message differently.
fn check_sendable(parts: &[&str]) -> Result<()> {
    if parts
        .iter()
        .any(|p| p.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0)))
    {
        return Err(Pop3Error::Unsendable);
    }
    Ok(())
}

/// How a try at one way of signing in ended.
enum Tried {
    Done,
    /// The server refused the mechanism itself, before any secret was
    /// sent: the next one may be tried.
    Unsupported,
}

/// `AUTH mechanism` with its first message: on the same line when it
/// fits, else after the server's go-ahead. The answer to the first
/// message comes back (an `-ERR` before it was sent is `Unsupported`).
async fn auth_begin<S: AsyncRead + AsyncWrite + Unpin>(
    conn: &mut Conn<S>,
    mechanism: &str,
    initial: &str,
) -> Result<std::result::Result<Reply, Tried>> {
    // An empty first message is "=" (RFC 5034 section 4).
    let initial = if initial.is_empty() { "=" } else { initial };
    let line = Zeroizing::new(format!("AUTH {mechanism} {initial}"));
    // The limit counts the CRLF (RFC 2449 section 4, RFC 5034 section 4).
    if line.len() + 2 <= COMMAND_MAX {
        return Ok(Ok(conn.command(&line).await?));
    }
    match conn.command(&format!("AUTH {mechanism}")).await? {
        Reply::More(_) => Ok(Ok(conn.command(initial).await?)),
        Reply::Err(text) => mechanism_refusal(text).map(Err),
        Reply::Ok(_) => conn.broke(Err(unexpected())),
    }
}

/// The order to try, for a password.
fn password_methods(caps: &Capabilities, only: Option<Method>) -> Vec<Method> {
    if let Some(only) = only {
        return vec![only];
    }
    let mut methods = Vec::new();
    if caps.sasl("SCRAM-SHA-256") {
        methods.push(Method::ScramSha256);
    }
    if caps.sasl("PLAIN") {
        methods.push(Method::Plain);
    }
    // USER is optional, but nearly every server has it, and one that
    // lists no SASL at all (or no CAPA) has nothing else.
    if caps.has("USER") || !caps.has("SASL") {
        methods.push(Method::User);
    }
    if methods.is_empty() && caps.sasl("LOGIN") {
        methods.push(Method::Login);
    }
    methods
}

async fn sign_in<S: AsyncRead + AsyncWrite + Unpin>(
    conn: &mut Conn<S>,
    cfg: &Pop3Config,
    caps: &Capabilities,
    only: Option<Method>,
) -> Result<Method> {
    cfg.login
        .may_send_to(&cfg.host, cfg.security != Security::None)
        .map_err(Pop3Error::Tls)?;
    check_sendable(&[&cfg.username])?;
    let password = match cfg.login.credential().await.map_err(token_error)? {
        Credential::Password(password) => {
            check_sendable(&[&password])?;
            password
        }
        Credential::Token { mechanism, token } => {
            check_sendable(&[&token])?;
            let first = oauth(conn, cfg, caps, mechanism, &token).await;
            if !matches!(first, Err(Pop3Error::Auth)) {
                return first.map(|()| Method::OAuth);
            }
            let Some(renewed) = cfg.login.renew().await else {
                return Err(Pop3Error::Auth);
            };
            let Credential::Token { mechanism, token } = renewed.map_err(token_error)? else {
                return Err(Pop3Error::Auth);
            };
            check_sendable(&[&token])?;
            oauth(conn, cfg, caps, mechanism, &token).await?;
            return Ok(Method::OAuth);
        }
    };
    for method in password_methods(caps, only) {
        let tried = match method {
            Method::ScramSha256 => scram(conn, &cfg.username, &password).await?,
            Method::Plain => plain(conn, &cfg.username, &password).await?,
            Method::User => user_pass(conn, &cfg.username, &password).await?,
            Method::Login => login(conn, &cfg.username, &password).await?,
            Method::OAuth => Tried::Unsupported,
        };
        if let Tried::Done = tried {
            return Ok(method);
        }
    }
    Err(Pop3Error::NoMechanism)
}

/// The end of an exchange: `+OK`, or why not.
fn finished(reply: Reply) -> Result<Tried> {
    match reply {
        Reply::Ok(_) => Ok(Tried::Done),
        Reply::Err(text) => Err(login_refusal(text)),
        Reply::More(_) => Err(unexpected()),
    }
}

async fn oauth<S: AsyncRead + AsyncWrite + Unpin>(
    conn: &mut Conn<S>,
    cfg: &Pop3Config,
    caps: &Capabilities,
    mechanism: Mechanism,
    token: &str,
) -> Result<()> {
    let name = sasl_name(mechanism);
    if !caps.sasl(name) {
        return Err(Pop3Error::NoMechanism);
    }
    let initial = sasl_initial_base64(mechanism, &cfg.username, token, &cfg.host, cfg.port);
    let reply = match auth_begin(conn, name, &initial).await? {
        Ok(reply) => reply,
        Err(Tried::Unsupported | Tried::Done) => return Err(Pop3Error::NoMechanism),
    };
    let reply = match reply {
        // The server's error report: answered so it ends with -ERR.
        Reply::More(_) => conn.command(&b64(sasl_abort(mechanism))).await?,
        other => other,
    };
    match reply {
        Reply::Ok(_) => Ok(()),
        // A refused token is a refused sign-in, unless the server is busy.
        Reply::Err(text) => match login_refusal(text) {
            Pop3Error::Throttled(t) => Err(Pop3Error::Throttled(t)),
            Pop3Error::InUse(t) => Err(Pop3Error::InUse(t)),
            _ => Err(Pop3Error::Auth),
        },
        Reply::More(_) => conn.broke(Err(unexpected())),
    }
}

async fn plain<S: AsyncRead + AsyncWrite + Unpin>(
    conn: &mut Conn<S>,
    user: &str,
    password: &str,
) -> Result<Tried> {
    // Without the first message on the line, so a refused mechanism is
    // told apart from a refused password.
    match conn.command("AUTH PLAIN").await? {
        Reply::More(_) => {}
        Reply::Err(text) => return mechanism_refusal(text),
        Reply::Ok(_) => return conn.broke(Err(unexpected())),
    }
    let message = Zeroizing::new(format!("\0{user}\0{password}"));
    let reply = conn.command(&b64(message.as_bytes())).await?;
    finished(reply)
}

async fn user_pass<S: AsyncRead + AsyncWrite + Unpin>(
    conn: &mut Conn<S>,
    user: &str,
    password: &str,
) -> Result<Tried> {
    match conn.command(&format!("USER {user}")).await? {
        Reply::Ok(_) => {}
        Reply::Err(text) => return Err(login_refusal(text)),
        Reply::More(_) => return conn.broke(Err(unexpected())),
    }
    let line = Zeroizing::new(format!("PASS {password}"));
    let reply = conn.command(&line).await?;
    finished(reply)
}

async fn login<S: AsyncRead + AsyncWrite + Unpin>(
    conn: &mut Conn<S>,
    user: &str,
    password: &str,
) -> Result<Tried> {
    match conn.command("AUTH LOGIN").await? {
        Reply::More(_) => {}
        Reply::Err(text) => return mechanism_refusal(text),
        Reply::Ok(_) => return conn.broke(Err(unexpected())),
    }
    match conn.command(&b64(user.as_bytes())).await? {
        Reply::More(_) => {}
        other => return finished(other),
    }
    let reply = conn.command(&b64(password.as_bytes())).await?;
    finished(reply)
}

async fn scram<S: AsyncRead + AsyncWrite + Unpin>(
    conn: &mut Conn<S>,
    user: &str,
    password: &str,
) -> Result<Tried> {
    let mut nonce = [0u8; 24];
    getrandom::fill(&mut nonce).expect("the system has randomness");
    let nonce = base64::engine::general_purpose::STANDARD.encode(nonce);
    let (first, bare) = scram_first(user, &nonce);
    // Without the first message on the line, as for PLAIN: only an -ERR to
    // the bare `AUTH` refuses the mechanism. Once the server said go
    // ahead, any -ERR is about the account or the server, and no weaker
    // way is tried after it.
    match conn.command("AUTH SCRAM-SHA-256").await? {
        Reply::More(_) => {}
        Reply::Err(text) => return mechanism_refusal(text),
        Reply::Ok(_) => return conn.broke(Err(unexpected())),
    }
    let reply = match conn.command(&b64(first.as_bytes())).await? {
        Reply::More(challenge) => challenge,
        Reply::Err(text) => return Err(login_refusal(text)),
        Reply::Ok(_) => return conn.broke(Err(unexpected())),
    };
    let server_first = String::from_utf8(unb64(&reply)?)
        .map_err(|_| Pop3Error::Protocol("a challenge that is not text".to_owned()))?;
    // Up to 600,000 rounds of PBKDF2: off the async workers.
    let password = Zeroizing::new(password.to_owned());
    let derived =
        tokio::task::spawn_blocking(move || scram_final(&password, &nonce, &bare, &server_first))
            .await
            .unwrap_or_else(|_| Err(Pop3Error::Protocol("SCRAM: the proof failed".to_owned())));
    let step = match derived {
        Ok(step) => step,
        Err(e) => {
            // Ends the exchange before anything else is said.
            let _ = conn.command("*").await;
            return Err(e);
        }
    };
    let server_final = match conn.command(&b64(step.message.as_bytes())).await? {
        Reply::More(challenge) => unb64(&challenge)?,
        // A server that says yes without proving it knows the password
        // is not believed.
        Reply::Ok(_) => {
            return conn.broke(Err(Pop3Error::Protocol(
                "the server did not prove itself".to_owned(),
            )))
        }
        Reply::Err(text) => return Err(login_refusal(text)),
    };
    if let Err(e) = scram_verify(&server_final, &step.server_signature) {
        let _ = conn.command("*").await;
        return Err(e);
    }
    let reply = conn.command("").await?;
    finished(reply)
}

/// A name inside a SCRAM message (RFC 5802 section 5.1).
fn scram_name(user: &str) -> String {
    user.replace('=', "=3D").replace(',', "=2C")
}

/// The client's first message, whole and without its GS2 header.
fn scram_first(user: &str, nonce: &str) -> (String, String) {
    let bare = format!("n={},r={nonce}", scram_name(user));
    (format!("n,,{bare}"), bare)
}

struct ScramStep {
    /// The client's final message, with its proof.
    message: Zeroizing<String>,
    /// What the server must answer with.
    server_signature: [u8; 32],
}

fn hmac256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let tag = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), data);
    let mut out = [0u8; 32];
    out.copy_from_slice(tag.as_ref());
    out
}

/// The client's final message for the server's first (RFC 5802 and 7677).
/// The password is used as typed: SASLprep changes only passwords with
/// unusual spaces or characters, which servers mostly don't normalise
/// either.
fn scram_final(
    password: &str,
    nonce: &str,
    client_bare: &str,
    server_first: &str,
) -> Result<ScramStep> {
    let bad = |why: &str| Pop3Error::Protocol(format!("SCRAM: {why}"));
    let mut combined = None;
    let mut salt = None;
    let mut iterations = None;
    for (i, part) in server_first.split(',').enumerate() {
        let (key, value) = part
            .split_once('=')
            .ok_or_else(|| bad("a broken challenge"))?;
        match (i, key) {
            (0, "m") => return Err(bad("an extension the app doesn't know")),
            (0, "r") => combined = Some(value),
            (1, "s") => salt = Some(unb64(value)?),
            (2, "i") => iterations = value.parse::<u32>().ok(),
            _ => {}
        }
    }
    let combined = combined.ok_or_else(|| bad("no nonce"))?;
    if combined.len() <= nonce.len() || !combined.starts_with(nonce) {
        return Err(bad("the server's nonce is not ours"));
    }
    // RFC 5802 section 5.1: printable, without a comma (split above).
    if !combined.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(bad("a nonce that is not printable"));
    }
    let salt = salt
        .filter(|s| !s.is_empty() && s.len() <= SCRAM_SALT_MAX)
        .ok_or_else(|| bad("no salt, or one too long"))?;
    let iterations = iterations
        .filter(|i| SCRAM_ITERATIONS.contains(i))
        .and_then(NonZeroU32::new)
        .ok_or_else(|| bad("an iteration count out of range"))?;
    let mut salted = Zeroizing::new([0u8; 32]);
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        iterations,
        &salt,
        password.as_bytes(),
        salted.as_mut(),
    );
    let client_key = Zeroizing::new(hmac256(salted.as_ref(), b"Client Key"));
    let stored_key = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, client_key.as_ref());
    let without_proof = format!("c=biws,r={combined}");
    let auth_message = format!("{client_bare},{server_first},{without_proof}");
    let signature = hmac256(stored_key.as_ref(), auth_message.as_bytes());
    let proof: Zeroizing<Vec<u8>> = Zeroizing::new(
        client_key
            .iter()
            .zip(signature.iter())
            .map(|(a, b)| a ^ b)
            .collect(),
    );
    let server_key = Zeroizing::new(hmac256(salted.as_ref(), b"Server Key"));
    Ok(ScramStep {
        message: Zeroizing::new(format!("{without_proof},p={}", b64(&proof).as_str())),
        server_signature: hmac256(server_key.as_ref(), auth_message.as_bytes()),
    })
}

/// The server's final message must carry the signature only a server that
/// knows the password can make.
fn scram_verify(server_final: &[u8], expected: &[u8; 32]) -> Result<()> {
    let text = std::str::from_utf8(server_final)
        .map_err(|_| Pop3Error::Protocol("SCRAM: an answer that is not text".to_owned()))?;
    if text.starts_with("e=") {
        return Err(Pop3Error::Auth);
    }
    // `v=` comes first (RFC 5802 section 7).
    let value = text
        .split(',')
        .next()
        .and_then(|p| p.strip_prefix("v="))
        .ok_or_else(|| Pop3Error::Protocol("SCRAM: no server signature".to_owned()))?;
    let got = unb64(value)?;
    // In constant time (subtle), so the answer says nothing of how much
    // of a forged signature was right.
    if crate::oauth::same(&got, expected) {
        Ok(())
    } else {
        Err(Pop3Error::Protocol(
            "SCRAM: the server's signature is wrong".to_owned(),
        ))
    }
}

/// A unique-id as RFC 1939 allows it: 1 to 70 printable characters.
fn valid_uidl(uidl: &[u8]) -> Option<&str> {
    let valid =
        (1..=UIDL_MAX).contains(&uidl.len()) && uidl.iter().all(|b| (0x21..=0x7e).contains(b));
    // Printable ASCII is always UTF-8.
    valid.then(|| std::str::from_utf8(uidl).ok()).flatten()
}

/// Digits only (no sign, no spaces), as a number.
fn digits<T: std::str::FromStr>(text: &[u8]) -> Option<T> {
    if text.is_empty() || !text.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(text).ok()?.parse().ok()
}

/// `n rest` from a listing or a single answer: the message number, and
/// all that follows the first space.
fn number_and_rest(line: &[u8]) -> Option<(u32, &[u8])> {
    let space = line.iter().position(|&b| b == b' ')?;
    Some((digits(&line[..space])?, &line[space + 1..]))
}

/// A size from what follows the number in a `LIST` line: its first word
/// (RFC 1939 section 5 lets the server add more after it).
fn size_of(rest: &[u8]) -> Option<u64> {
    digits(rest.split(|&b| b == b' ').next()?)
}

/// Entries a listing may hold: what `STAT` counted, and never more than
/// [`LISTING_MAX`].
fn listing_max(highest: u32) -> usize {
    highest.min(LISTING_MAX) as usize
}

/// A signed-in visit to the mailbox.
pub struct Session {
    conn: Conn<Box<dyn Io>>,
    caps: Capabilities,
    method: Method,
    /// The highest message number of this session: the count at its first
    /// `STAT` (numbers never change within a session).
    highest: Option<u32>,
    limits: Arc<Limits>,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("method", &self.method)
            .field("highest", &self.highest)
            .finish_non_exhaustive()
    }
}

impl Session {
    /// Connects, signs in, and checks that the server keeps `UIDL`.
    pub async fn open(cfg: &Pop3Config) -> Result<Self> {
        Self::open_with(cfg, Timing::default(), None).await
    }

    /// [`Self::open`] with other deadlines, and only one way of signing
    /// in, for tests.
    #[doc(hidden)]
    pub async fn open_with(cfg: &Pop3Config, timing: Timing, only: Option<Method>) -> Result<Self> {
        check_security(cfg)?;
        tokio::time::timeout(timing.open, async {
            let tcp = connect(&cfg.host, cfg.port, timing.connect).await?;
            tcp.set_nodelay(true).ok();
            crate::watchdog::keep_alive(&tcp);
            Self::start(tcp, cfg, timing, only).await
        })
        .await
        .unwrap_or(Err(Pop3Error::TimedOut))
    }

    /// Everything after the connection is made, over any stream.
    async fn start<S>(
        stream: S,
        cfg: &Pop3Config,
        timing: Timing,
        only: Option<Method>,
    ) -> Result<Self>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        check_security(cfg)?;
        let limits = Limits::new(timing.handshake_stall, RESPONSE_BUDGET);
        let stream = Watched::new(stream, limits.clone());
        let pins = &cfg.login.pins;
        let (mut conn, caps): (Conn<Box<dyn Io>>, Capabilities) = match cfg.security {
            Security::Tls => {
                let stream = tls(&cfg.host, pins, stream).await?;
                let mut conn = Conn::new(Box::new(stream) as Box<dyn Io>);
                greeting(&mut conn).await?;
                let caps = capa(&mut conn).await?;
                (conn, caps)
            }
            Security::None => {
                let mut conn = Conn::new(Box::new(stream) as Box<dyn Io>);
                greeting(&mut conn).await?;
                let caps = capa(&mut conn).await?;
                (conn, caps)
            }
            Security::StartTls => {
                let mut plain = Conn::new(stream);
                greeting(&mut plain).await?;
                if !capa(&mut plain).await?.has("STLS") {
                    return Err(Pop3Error::NoStartTls);
                }
                if !matches!(plain.command("STLS").await?, Reply::Ok(_)) {
                    return Err(Pop3Error::NoStartTls);
                }
                // Whatever came after the +OK was sent in the clear, by
                // the server or someone in the way: never read as
                // answers from inside TLS.
                if !plain.io.buffer().is_empty() {
                    return Err(Pop3Error::Protocol(
                        "the server sent more before the secure connection began".to_owned(),
                    ));
                }
                let stream = tls(&cfg.host, pins, plain.io.into_inner()).await?;
                let mut conn = Conn::new(Box::new(stream) as Box<dyn Io>);
                // What CAPA said before TLS counts for nothing.
                let caps = capa(&mut conn).await?;
                (conn, caps)
            }
        };
        let method = sign_in(&mut conn, cfg, &caps, only).await?;
        // Signing in may change what the server offers (RFC 2449 section 5).
        let caps = match capa(&mut conn).await? {
            after if !after.is_empty() => after,
            _ => caps,
        };
        limits.set_stall(timing.command_stall);
        let mut session = Session {
            conn,
            caps,
            method,
            highest: None,
            limits,
        };
        session.require_uidl().await?;
        Ok(session)
    }

    /// What the server offers, as it said after signing in.
    pub fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    /// How this session signed in.
    pub fn method(&self) -> Method {
        self.method
    }

    /// Refuses a server without `UIDL`: neither in `CAPA` nor answering
    /// the command.
    async fn require_uidl(&mut self) -> Result<()> {
        if self.caps.has("UIDL") {
            return Ok(());
        }
        let stat = self.stat().await?;
        if stat.count == 0 {
            return match self.conn.command("UIDL").await? {
                Reply::Ok(_) => self.conn.listing(0, |_| Ok(())).await,
                Reply::Err(_) => Err(Pop3Error::NoUidl),
                Reply::More(_) => self.conn.broke(Err(unexpected())),
            };
        }
        match self.conn.command("UIDL 1").await? {
            Reply::Ok(_) => Ok(()),
            Reply::Err(_) => Err(Pop3Error::NoUidl),
            Reply::More(_) => self.conn.broke(Err(unexpected())),
        }
    }

    /// A one-line command that must say `+OK`; its text comes back.
    async fn ok(&mut self, line: &str, refused: fn(String) -> Pop3Error) -> Result<String> {
        match self.conn.command(line).await? {
            Reply::Ok(text) => Ok(text),
            Reply::Err(text) => Err(refused(text)),
            Reply::More(_) => self.conn.broke(Err(unexpected())),
        }
    }

    /// How many messages the mailbox holds, and their size (`STAT`).
    pub async fn stat(&mut self) -> Result<Stat> {
        let text = self.ok("STAT", refusal).await?;
        let mut words = text.split_ascii_whitespace();
        let count = words.next().and_then(|w| w.parse().ok());
        let size = words.next().and_then(|w| w.parse().ok());
        let (Some(count), Some(size)) = (count, size) else {
            return self.conn.broke(Err(Pop3Error::Protocol(
                "a STAT answer without numbers".into(),
            )));
        };
        self.highest.get_or_insert(count);
        Ok(Stat { count, size })
    }

    async fn highest(&mut self) -> Result<u32> {
        match self.highest {
            Some(n) => Ok(n),
            None => Ok(self.stat().await?.count),
        }
    }

    /// Reads a listing of `n word` lines, in rising order and only for
    /// messages this session has.
    async fn numbered(
        &mut self,
        command: &str,
        mut each: impl FnMut(u32, &[u8]) -> Result<()>,
    ) -> Result<()> {
        let highest = self.highest().await?;
        self.ok(command, refusal).await?;
        let mut last = 0u32;
        self.conn
            .listing(listing_max(highest), |line| {
                let (n, word) = number_and_rest(line)
                    .ok_or_else(|| Pop3Error::Protocol("a broken listing line".into()))?;
                if n <= last || n > highest {
                    return Err(Pop3Error::Protocol(
                        "a listing out of order, or of a message the mailbox doesn't have".into(),
                    ));
                }
                last = n;
                each(n, word)
            })
            .await
    }

    /// Every message's unique-id (`UIDL`), oldest first. A unique-id RFC
    /// 1939 doesn't allow (1 to 70 characters in `0x21..=0x7E`), and every
    /// one listed twice, is left out: those messages are never downloaded
    /// or deleted. The answer is read a line at a time, but its ids are
    /// held (packed in one string, about 80 bytes each at most) to find
    /// the repeated ones before any is given out.
    pub async fn uidl(&mut self, mut each: impl FnMut(u32, &str)) -> Result<()> {
        // Every valid id, one after the other, and where each one is.
        let mut ids = String::new();
        let mut all: Vec<(u32, u32, u8)> = Vec::new();
        self.numbered("UIDL", |n, rest| {
            if let Some(uidl) = valid_uidl(rest) {
                // At most LISTING_MAX ids of at most 70 bytes: fits a u32.
                let at = u32::try_from(ids.len())
                    .map_err(|_| Pop3Error::Protocol("a listing is too long".into()))?;
                ids.push_str(uidl);
                all.push((n, at, uidl.len() as u8));
            }
            Ok(())
        })
        .await?;
        let id = |&(_, at, len): &(u32, u32, u8)| &ids[at as usize..at as usize + len as usize];
        // Sorted by id, so repeated ones sit next to each other.
        let mut order: Vec<u32> = (0..all.len() as u32).collect();
        order.sort_unstable_by(|&a, &b| id(&all[a as usize]).cmp(id(&all[b as usize])));
        let mut repeated = vec![false; all.len()];
        for pair in order.windows(2) {
            let (a, b) = (pair[0] as usize, pair[1] as usize);
            if id(&all[a]) == id(&all[b]) {
                repeated[a] = true;
                repeated[b] = true;
            }
        }
        for (entry, repeated) in all.iter().zip(repeated) {
            if !repeated {
                each(entry.0, id(entry));
            }
        }
        Ok(())
    }

    /// Every message's size (`LIST`), one at a time, oldest first.
    pub async fn list(&mut self, mut each: impl FnMut(u32, u64)) -> Result<()> {
        self.numbered("LIST", |n, rest| {
            let size = size_of(rest)
                .ok_or_else(|| Pop3Error::Protocol("a size that is not a number".into()))?;
            each(n, size);
            Ok(())
        })
        .await
    }

    fn check_number(n: u32) -> Result<()> {
        if n == 0 {
            return Err(Pop3Error::Gone);
        }
        Ok(())
    }

    /// One message's unique-id.
    pub async fn uidl_of(&mut self, n: u32) -> Result<String> {
        Self::check_number(n)?;
        let text = self.ok(&format!("UIDL {n}"), message_refusal).await?;
        let found = number_and_rest(text.as_bytes())
            .filter(|&(m, _)| m == n)
            .and_then(|(_, rest)| valid_uidl(rest));
        match found {
            Some(uidl) => Ok(uidl.to_owned()),
            _ => self
                .conn
                .broke(Err(Pop3Error::Protocol("a broken UIDL answer".into()))),
        }
    }

    /// One message's size.
    pub async fn list_of(&mut self, n: u32) -> Result<u64> {
        Self::check_number(n)?;
        let text = self.ok(&format!("LIST {n}"), message_refusal).await?;
        let found = number_and_rest(text.as_bytes())
            .filter(|&(m, _)| m == n)
            .and_then(|(_, rest)| size_of(rest));
        match found {
            Some(size) => Ok(size),
            _ => self
                .conn
                .broke(Err(Pop3Error::Protocol("a broken LIST answer".into()))),
        }
    }

    /// Message `n`, whole (`RETR`), up to `limit` bytes (never above
    /// [`MESSAGE_MAX`]). A longer one fails with [`Pop3Error::TooLarge`]
    /// and ends the session: the rest is never read, and nothing marked
    /// for deletion is deleted.
    pub async fn retr(&mut self, n: u32, limit: u64) -> Result<Vec<u8>> {
        Self::check_number(n)?;
        self.ok(&format!("RETR {n}"), message_refusal).await?;
        let limit = limit.min(MESSAGE_MAX);
        self.conn.body(limit, limit).await
    }

    /// Message `n`'s header (`TOP n 0`), for one too large to download on
    /// its own: its first [`HEADERS_MAX`] bytes, the rest read and dropped
    /// (a server sending more than [`MESSAGE_MAX`] ends the session).
    pub async fn top_headers(&mut self, n: u32) -> Result<Vec<u8>> {
        Self::check_number(n)?;
        self.ok(&format!("TOP {n} 0"), message_refusal).await?;
        self.conn.body(HEADERS_MAX, MESSAGE_MAX).await
    }

    /// Marks message `n` for deletion: the server deletes it only at a
    /// clean [`Self::quit`].
    pub async fn dele(&mut self, n: u32) -> Result<()> {
        Self::check_number(n)?;
        self.ok(&format!("DELE {n}"), message_refusal).await?;
        Ok(())
    }

    /// Unmarks every message marked for deletion in this session.
    pub async fn rset(&mut self) -> Result<()> {
        self.ok("RSET", refusal).await?;
        Ok(())
    }

    pub async fn noop(&mut self) -> Result<()> {
        self.ok("NOOP", refusal).await?;
        Ok(())
    }

    /// Ends the session: the server deletes what was marked, and says so
    /// with `+OK`. An `-ERR` means some were not deleted (RFC 1939
    /// section 6). A session given up after a broken answer sends nothing.
    pub async fn quit(mut self) -> Result<()> {
        self.ok("QUIT", refusal).await?;
        Ok(())
    }

    /// Shortens the silence allowed while an answer is awaited.
    #[doc(hidden)]
    pub fn set_command_stall(&self, stall: Duration) {
        self.limits.set_stall(stall);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
    use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    use tokio_rustls::rustls::ServerConfig;
    use tokio_rustls::TlsAcceptor;

    const CERT: &[u8] = include_bytes!("../tests/fixtures/tls/first.der");
    const KEY: &[u8] = include_bytes!("../tests/fixtures/tls/first.key.der");

    /// What the fake server does with a command.
    enum Then {
        Say(String),
        /// Say this, then start TLS.
        StartTls(String),
        /// Close the connection.
        Hang,
        /// Say nothing and wait.
        Silence,
    }

    fn say(text: &str) -> Then {
        Then::Say(text.replace('\n', "\r\n"))
    }

    type Heard = Arc<Mutex<Vec<String>>>;

    fn acceptor() -> TlsAcceptor {
        crate::tls::use_one_crypto_provider();
        let config = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(CERT.to_vec())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(KEY.to_vec())),
            )
            .unwrap();
        TlsAcceptor::from(Arc::new(config))
    }

    /// A server over an in-memory stream that greets, then answers each
    /// line with `on`. What it heard is kept.
    fn fake(
        tls_first: bool,
        greeting: &str,
        mut on: impl FnMut(&str) -> Then + Send + 'static,
    ) -> (DuplexStream, Heard) {
        let (client, server) = tokio::io::duplex(1 << 16);
        let heard: Heard = Arc::default();
        let log = heard.clone();
        let greeting = format!("{greeting}\r\n");
        tokio::spawn(async move {
            let mut stream: Box<dyn Io> = Box::new(server);
            if tls_first {
                // A refused certificate ends the handshake: nothing to do.
                let Ok(tls) = acceptor().accept(stream).await else {
                    return;
                };
                stream = Box::new(tls);
            }
            let mut io = BufReader::new(stream);
            io.write_all(greeting.as_bytes()).await.unwrap();
            loop {
                let mut line = String::new();
                if io.read_line(&mut line).await.unwrap_or(0) == 0 {
                    return;
                }
                let line = line.trim_end_matches(['\r', '\n']).to_owned();
                log.lock().unwrap().push(line.clone());
                match on(&line) {
                    Then::Say(text) => {
                        if io.write_all(text.as_bytes()).await.is_err() {
                            return;
                        }
                    }
                    Then::StartTls(text) => {
                        io.write_all(text.as_bytes()).await.unwrap();
                        io.flush().await.unwrap();
                        let inner = io.into_inner();
                        let Ok(tls) = acceptor().accept(inner).await else {
                            return;
                        };
                        io = BufReader::new(Box::new(tls) as Box<dyn Io>);
                    }
                    Then::Hang => return,
                    Then::Silence => std::future::pending::<()>().await,
                }
            }
        });
        (client, heard)
    }

    fn cfg(security: Security, host: &str) -> Pop3Config {
        Pop3Config {
            host: host.into(),
            port: 995,
            security,
            username: "alice".into(),
            login: Login::password("secret").with_pins(vec![Pin {
                host: "localhost".into(),
                sha256: crate::cert::sha256(CERT),
            }]),
        }
    }

    fn plain_cfg() -> Pop3Config {
        cfg(Security::None, "127.0.0.1")
    }

    const CAPA: &str = "+OK\nUSER\nUIDL\nTOP\n.\n";

    /// A server that takes USER alice / PASS secret and has `messages`.
    fn mailbox(messages: &'static [(&'static str, &'static str)]) -> impl FnMut(&str) -> Then {
        move |line| {
            let mut words = line.split(' ');
            let verb = words.next().unwrap_or_default().to_ascii_uppercase();
            let n: Option<usize> = words.next().and_then(|w| w.parse().ok());
            let message = n.and_then(|n| messages.get(n.wrapping_sub(1)));
            match (verb.as_str(), message) {
                ("CAPA", _) => say("+OK\nUSER\nUIDL\nTOP\n.\n"),
                ("USER", _) => say("+OK\n"),
                ("PASS", _) if line == "PASS secret" => say("+OK in\n"),
                ("PASS", _) => say("-ERR [AUTH] no\n"),
                ("STAT", _) => {
                    let size: usize = messages.iter().map(|m| m.1.len()).sum();
                    say(&format!("+OK {} {size}\n", messages.len()))
                }
                ("UIDL", None) if n.is_none() => {
                    let mut out = "+OK\n".to_owned();
                    for (i, m) in messages.iter().enumerate() {
                        out += &format!("{} {}\n", i + 1, m.0);
                    }
                    say(&(out + ".\n"))
                }
                ("LIST", None) if n.is_none() => {
                    let mut out = "+OK\n".to_owned();
                    for (i, m) in messages.iter().enumerate() {
                        out += &format!("{} {}\n", i + 1, m.1.len());
                    }
                    say(&(out + ".\n"))
                }
                ("UIDL", Some(m)) => say(&format!("+OK {} {}\n", n.unwrap(), m.0)),
                ("LIST", Some(m)) => say(&format!("+OK {} {}\n", n.unwrap(), m.1.len())),
                ("RETR", Some(m)) => Then::Say(format!("+OK\r\n{}\r\n.\r\n", m.1)),
                ("TOP", Some(m)) => {
                    let head = m.1.split("\r\n\r\n").next().unwrap();
                    Then::Say(format!("+OK\r\n{head}\r\n\r\n.\r\n"))
                }
                ("DELE", Some(_)) => say("+OK marked\n"),
                ("RSET", _) | ("NOOP", _) => say("+OK\n"),
                ("QUIT", _) => say("+OK bye\n"),
                _ => say("-ERR no such message\n"),
            }
        }
    }

    async fn open(stream: DuplexStream, cfg: &Pop3Config) -> Result<Session> {
        Session::start(stream, cfg, Timing::default(), None).await
    }

    #[tokio::test]
    async fn lists_downloads_and_deletes_only_at_quit() {
        static MESSAGES: &[(&str, &str)] = &[
            ("a1", "Subject: one\r\n\r\nfirst\r\n..dot\r\n.\r\nx"),
            ("b2", "Subject: two\r\n\r\nsecond"),
        ];
        // The server stuffs the dots: what the client gets back is the
        // message as it was.
        let mut on = mailbox(MESSAGES);
        let (stream, heard) = fake(false, "+OK ready <1.2@example.org>", move |line| {
            if line == "RETR 1" {
                Then::Say(
                    "+OK\r\nSubject: one\r\n\r\nfirst\r\n....dot\r\n..\r\nx\r\n.\r\n".to_owned(),
                )
            } else {
                on(line)
            }
        });
        let mut s = open(stream, &plain_cfg()).await.unwrap();
        assert_eq!(s.method(), Method::User);
        assert!(s.capabilities().has("top"));
        assert_eq!(s.stat().await.unwrap().count, 2);
        let mut ids = Vec::new();
        s.uidl(|n, id| ids.push((n, id.to_owned()))).await.unwrap();
        assert_eq!(ids, [(1, "a1".to_owned()), (2, "b2".to_owned())]);
        let mut sizes = Vec::new();
        s.list(|n, size| sizes.push((n, size))).await.unwrap();
        assert_eq!(sizes.len(), 2);
        assert_eq!(s.uidl_of(2).await.unwrap(), "b2");
        assert_eq!(s.list_of(2).await.unwrap(), MESSAGES[1].1.len() as u64);
        let body = s.retr(1, AUTO_DOWNLOAD_MAX).await.unwrap();
        assert_eq!(body, b"Subject: one\r\n\r\nfirst\r\n...dot\r\n.\r\nx\r\n");
        let head = s.top_headers(2).await.unwrap();
        assert_eq!(head, b"Subject: two\r\n\r\n");
        assert!(matches!(s.retr(9, MESSAGE_MAX).await, Err(Pop3Error::Gone)));
        s.dele(1).await.unwrap();
        s.noop().await.unwrap();
        s.quit().await.unwrap();
        let heard = heard.lock().unwrap().clone();
        assert!(heard.contains(&"PASS secret".to_owned()));
        assert!(!heard.iter().any(|l| l.starts_with("APOP")));
        assert_eq!(heard.last().unwrap(), "QUIT");
    }

    #[tokio::test]
    async fn a_dropped_session_never_says_quit() {
        static MESSAGES: &[(&str, &str)] = &[("a1", "Subject: x\r\n\r\ny")];
        let (stream, heard) = fake(false, "+OK", mailbox(MESSAGES));
        let mut s = open(stream, &plain_cfg()).await.unwrap();
        s.dele(1).await.unwrap();
        drop(s);
        tokio::task::yield_now().await;
        assert!(!heard.lock().unwrap().iter().any(|l| l == "QUIT"));
    }

    #[tokio::test]
    async fn plain_text_is_refused_for_real_servers() {
        let (stream, heard) = fake(false, "+OK", mailbox(&[]));
        let e = open(stream, &cfg(Security::None, "pop.example.com"))
            .await
            .unwrap_err();
        assert!(matches!(e, Pop3Error::Insecure));
        assert!(heard.lock().unwrap().is_empty());
        let e = Session::open(&cfg(Security::None, "pop.example.com"))
            .await
            .unwrap_err();
        assert!(matches!(e, Pop3Error::Insecure));
    }

    #[tokio::test]
    async fn starttls_missing_from_capa_sends_nothing_more() {
        let (stream, heard) = fake(false, "+OK", |line| match line {
            "CAPA" => say("+OK\nUSER\nUIDL\n.\n"),
            _ => say("+OK\n"),
        });
        let e = open(stream, &cfg(Security::StartTls, "localhost"))
            .await
            .unwrap_err();
        assert!(matches!(e, Pop3Error::NoStartTls));
        assert_eq!(*heard.lock().unwrap(), ["CAPA"]);
    }

    #[tokio::test]
    async fn starttls_refused_sends_nothing_more() {
        let (stream, heard) = fake(false, "+OK", |line| match line {
            "CAPA" => say("+OK\nSTLS\nUSER\n.\n"),
            "STLS" => say("-ERR not today\n"),
            _ => say("+OK\n"),
        });
        let e = open(stream, &cfg(Security::StartTls, "localhost"))
            .await
            .unwrap_err();
        assert!(matches!(e, Pop3Error::NoStartTls));
        assert_eq!(*heard.lock().unwrap(), ["CAPA", "STLS"]);
    }

    #[tokio::test]
    async fn bytes_after_the_stls_ok_end_the_connection() {
        let (stream, heard) = fake(false, "+OK", |line| match line {
            "CAPA" => say("+OK\nSTLS\nUSER\n.\n"),
            "STLS" => say("+OK go\n+OK injected\n"),
            _ => say("+OK\n"),
        });
        let e = open(stream, &cfg(Security::StartTls, "localhost"))
            .await
            .unwrap_err();
        assert!(matches!(e, Pop3Error::Protocol(_)), "{e:?}");
        assert_eq!(*heard.lock().unwrap(), ["CAPA", "STLS"]);
    }

    #[tokio::test]
    async fn starttls_upgrades_and_forgets_what_capa_said_before() {
        let mut secure = false;
        let (stream, heard) = fake(false, "+OK", move |line| match line {
            // Before TLS it offers only USER; inside, only PLAIN.
            "CAPA" if !secure => say("+OK\nSTLS\nUSER\nUIDL\n.\n"),
            "CAPA" => say("+OK\nSASL PLAIN\nUIDL\n.\n"),
            "STLS" => {
                secure = true;
                Then::StartTls("+OK begin\r\n".into())
            }
            "AUTH PLAIN" => say("+ \n"),
            l if l == b64(b"\0alice\0secret").as_str() => say("+OK in\n"),
            _ => say("-ERR\n"),
        });
        let s = open(stream, &cfg(Security::StartTls, "localhost"))
            .await
            .unwrap();
        assert_eq!(s.method(), Method::Plain);
        assert!(!heard.lock().unwrap().iter().any(|l| l.starts_with("USER")));
    }

    #[tokio::test]
    async fn implicit_tls_checks_the_certificate() {
        let (stream, _) = fake(true, "+OK", mailbox(&[]));
        let s = open(stream, &cfg(Security::Tls, "localhost"))
            .await
            .unwrap();
        assert_eq!(s.method(), Method::User);

        // Without the pin the certificate is refused, for the person to
        // look at, and nothing is sent.
        let (stream, heard) = fake(true, "+OK", mailbox(&[]));
        let mut untrusted = cfg(Security::Tls, "localhost");
        untrusted.login = Login::password("secret");
        let e = open(stream, &untrusted).await.unwrap_err();
        assert!(matches!(e, Pop3Error::Certificate(_)), "{e:?}");
        assert!(heard.lock().unwrap().is_empty());
    }

    /// The server side of SCRAM-SHA-256, for the password "secret".
    fn scram_server(proof_ok: bool, sign_right: bool) -> impl FnMut(&str) -> Then {
        let mut started = false;
        let mut client_bare = String::new();
        let mut server_first = String::new();
        let salt = b"pepper-salt";
        move |line| {
            if line == "CAPA" {
                return say("+OK\nSASL SCRAM-SHA-256 PLAIN\nUSER\nUIDL\n.\n");
            }
            if line == "AUTH SCRAM-SHA-256" {
                started = true;
                return say("+ \n");
            }
            if started && client_bare.is_empty() {
                let first = String::from_utf8(unb64(line).unwrap()).unwrap();
                client_bare = first.strip_prefix("n,,").unwrap().to_owned();
                let nonce = client_bare.split(",r=").nth(1).unwrap();
                server_first = format!("r={nonce}server,s={},i=4096", b64(salt).as_str());
                return Then::Say(format!("+ {}\r\n", b64(server_first.as_bytes()).as_str()));
            }
            if line.is_empty() {
                return say("+OK signed in\n");
            }
            if line == "*" {
                return say("-ERR cancelled\n");
            }
            if !server_first.is_empty() {
                let last = String::from_utf8(unb64(line).unwrap()).unwrap();
                let (without, proof) = last.rsplit_once(",p=").unwrap();
                let nonce = &client_bare.split(",r=").nth(1).unwrap();
                let step = scram_final("secret", nonce, &client_bare, &server_first).unwrap();
                let expected = step
                    .message
                    .as_str()
                    .rsplit_once(",p=")
                    .unwrap()
                    .1
                    .to_owned();
                assert!(without.starts_with("c=biws,r="));
                server_first.clear();
                if !proof_ok || proof != expected {
                    return say("-ERR [AUTH] Authentication failed\n");
                }
                let mut signature = step.server_signature;
                if !sign_right {
                    signature[0] ^= 1;
                }
                let last = format!("v={}", b64(&signature).as_str());
                return Then::Say(format!("+ {}\r\n", b64(last.as_bytes()).as_str()));
            }
            say("-ERR\n")
        }
    }

    #[tokio::test]
    async fn scram_comes_first_and_the_server_must_prove_itself() {
        let (stream, heard) = fake(false, "+OK", scram_server(true, true));
        let s = open(stream, &plain_cfg()).await.unwrap();
        assert_eq!(s.method(), Method::ScramSha256);
        assert!(!heard.lock().unwrap().iter().any(|l| l.contains("secret")));

        let (stream, _) = fake(false, "+OK", scram_server(false, true));
        let e = open(stream, &plain_cfg()).await.unwrap_err();
        assert!(matches!(e, Pop3Error::Auth), "{e:?}");

        let (stream, heard) = fake(false, "+OK", scram_server(true, false));
        let e = open(stream, &plain_cfg()).await.unwrap_err();
        assert!(matches!(e, Pop3Error::Protocol(_)), "{e:?}");
        assert_eq!(heard.lock().unwrap().last().unwrap(), "*");
    }

    #[test]
    fn scram_matches_rfc_7677() {
        let nonce = "rOprNGfwEbeRWgbNEkqO";
        let (first, bare) = scram_first("user", nonce);
        assert_eq!(first, "n,,n=user,r=rOprNGfwEbeRWgbNEkqO");
        let server_first =
            "r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096";
        let step = scram_final("pencil", nonce, &bare, server_first).unwrap();
        assert_eq!(
            step.message.as_str(),
            "c=biws,r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,\
             p=dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ="
        );
        scram_verify(
            b"v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=",
            &step.server_signature,
        )
        .unwrap();
        assert!(matches!(
            scram_verify(b"e=invalid-proof", &step.server_signature),
            Err(Pop3Error::Auth)
        ));
        // A nonce that isn't ours, or a server asking for too much work.
        assert!(scram_final("pencil", nonce, &bare, "r=other,s=AAAA,i=4096").is_err());
        assert!(scram_final(
            "pencil",
            nonce,
            &bare,
            "r=rOprNGfwEbeRWgbNEkqOx,s=AAAA,i=999999999"
        )
        .is_err());
        assert_eq!(scram_name("a=b,c"), "a=3Db=2Cc");
    }

    #[tokio::test]
    async fn a_refused_mechanism_falls_back_before_any_secret() {
        let (stream, heard) = fake(false, "+OK", |line| match line {
            "CAPA" => say("+OK\nSASL SCRAM-SHA-256 PLAIN\nUIDL\n.\n"),
            l if l.starts_with("AUTH SCRAM-SHA-256") => say("-ERR not for you\n"),
            "AUTH PLAIN" => say("+\n"),
            l if l == b64(b"\0alice\0secret").as_str() => say("+OK\n"),
            _ => say("-ERR\n"),
        });
        let s = open(stream, &plain_cfg()).await.unwrap();
        assert_eq!(s.method(), Method::Plain);
        assert_eq!(heard.lock().unwrap().len(), 5);
    }

    #[tokio::test]
    async fn login_only_when_nothing_else_is_offered() {
        let caps = Capabilities::parse(vec!["SASL LOGIN".into(), "UIDL".into()]);
        assert_eq!(password_methods(&caps, None), [Method::Login]);
        let caps = Capabilities::parse(vec!["SASL LOGIN PLAIN".into()]);
        assert_eq!(password_methods(&caps, None), [Method::Plain]);
        assert_eq!(
            password_methods(&Capabilities::default(), None),
            [Method::User]
        );

        let user = b64(b"alice");
        let pass = b64(b"secret");
        let (stream, _) = fake(false, "+OK", move |line| match line {
            "CAPA" => say("+OK\nSASL LOGIN\nUIDL\n.\n"),
            "AUTH LOGIN" => say("+ VXNlcm5hbWU6\n"),
            l if l == user.as_str() => say("+ UGFzc3dvcmQ6\n"),
            l if l == pass.as_str() => say("+OK\n"),
            _ => say("-ERR\n"),
        });
        assert_eq!(
            open(stream, &plain_cfg()).await.unwrap().method(),
            Method::Login
        );
    }

    #[tokio::test]
    async fn sign_in_refusals_keep_their_meaning() {
        for (answer, check) in [
            ("-ERR [IN-USE] locked", "in use"),
            ("-ERR [SYS/TEMP] later", "busy"),
            ("-ERR [LOGIN-DELAY] wait", "busy"),
            ("-ERR [AUTH] bad", "auth"),
            ("-ERR maildrop already locked", "in use"),
            ("-ERR Too many connections, try again", "busy"),
            ("-ERR invalid password", "auth"),
        ] {
            let answer = format!("{answer}\n");
            let (stream, _) = fake(false, "+OK", move |line| match line {
                "CAPA" => say("+OK\nUSER\nUIDL\n.\n"),
                "USER alice" => say("+OK\n"),
                _ => say(&answer),
            });
            let e = open(stream, &plain_cfg()).await.unwrap_err();
            // Only a refused password is for good.
            assert_eq!(e.is_offline(), check != "auth");
            let got = match e {
                Pop3Error::InUse(_) => "in use",
                Pop3Error::Throttled(_) => "busy",
                Pop3Error::Auth => "auth",
                other => panic!("{other:?}"),
            };
            assert_eq!(got, check);
        }
    }

    #[tokio::test]
    async fn a_server_without_uidl_is_refused() {
        let (stream, _) = fake(false, "+OK", |line| match line {
            "CAPA" => say("+OK\nUSER\n.\n"),
            "USER alice" | "PASS secret" => say("+OK\n"),
            "STAT" => say("+OK 1 10\n"),
            _ => say("-ERR unknown command\n"),
        });
        assert!(matches!(
            open(stream, &plain_cfg()).await.unwrap_err(),
            Pop3Error::NoUidl
        ));

        // No CAPA at all, but UIDL answers: fine.
        let (stream, _) = fake(false, "+OK", |line| match line {
            "USER alice" | "PASS secret" => say("+OK\n"),
            "STAT" => say("+OK 0 0\n"),
            "UIDL" => say("+OK\n.\n"),
            _ => say("-ERR unknown command\n"),
        });
        open(stream, &plain_cfg()).await.unwrap();
    }

    #[tokio::test]
    async fn a_user_name_with_a_line_break_is_never_sent() {
        let (stream, heard) = fake(false, "+OK", mailbox(&[]));
        let mut cfg = plain_cfg();
        cfg.username = "alice\r\nDELE 1".into();
        let e = open(stream, &cfg).await.unwrap_err();
        assert!(matches!(e, Pop3Error::Unsendable), "{e:?}");
        assert_eq!(*heard.lock().unwrap(), ["CAPA"]);
    }

    #[tokio::test]
    async fn credentials_with_cr_lf_or_nul_are_never_sent() {
        // Inside SASL they would be base64 and pass the line check: they
        // are refused before any mechanism starts.
        for (user, password) in [
            ("alice", "sec\nret"),
            ("alice", "sec\rret"),
            ("alice\0admin", "secret"),
            ("alice", "secret\0"),
        ] {
            let (stream, heard) = fake(false, "+OK", |line| match line {
                "CAPA" => say("+OK\nSASL SCRAM-SHA-256 PLAIN LOGIN\nUSER\nUIDL\n.\n"),
                _ => say("+ \n"),
            });
            let mut cfg = plain_cfg();
            cfg.username = user.into();
            cfg.login = Login::password(password);
            let e = open(stream, &cfg).await.unwrap_err();
            assert!(matches!(e, Pop3Error::Unsendable), "{e:?}");
            assert_eq!(*heard.lock().unwrap(), ["CAPA"]);
        }
    }

    #[tokio::test]
    async fn a_refused_password_never_falls_back_to_a_weaker_way() {
        // SCRAM refused after the proof: no PLAIN, no USER.
        let (stream, heard) = fake(false, "+OK", scram_server(false, true));
        let e = open(stream, &plain_cfg()).await.unwrap_err();
        assert!(matches!(e, Pop3Error::Auth), "{e:?}");
        let heard = heard.lock().unwrap().clone();
        assert!(!heard
            .iter()
            .any(|l| l.starts_with("AUTH PLAIN") || l.starts_with("USER")));

        // PLAIN refused with the password: no USER/PASS after it.
        let (stream, heard) = fake(false, "+OK", |line| match line {
            "CAPA" => say("+OK\nSASL PLAIN\nUSER\nUIDL\n.\n"),
            "AUTH PLAIN" => say("+ \n"),
            _ => say("-ERR [AUTH] no\n"),
        });
        let e = open(stream, &plain_cfg()).await.unwrap_err();
        assert!(matches!(e, Pop3Error::Auth), "{e:?}");
        assert!(!heard.lock().unwrap().iter().any(|l| l.starts_with("USER")));

        // A response code to the mechanism itself is about the account or
        // the server, not the mechanism: no next one either.
        for (answer, busy) in [
            ("-ERR [SYS/TEMP] later\n", true),
            ("-ERR [AUTH] no\n", false),
        ] {
            let (stream, heard) = fake(false, "+OK", move |line| match line {
                "CAPA" => say("+OK\nSASL SCRAM-SHA-256 PLAIN\nUSER\nUIDL\n.\n"),
                l if l.starts_with("AUTH SCRAM-SHA-256") => say(answer),
                _ => say("+OK\n"),
            });
            let e = open(stream, &plain_cfg()).await.unwrap_err();
            assert_eq!(matches!(e, Pop3Error::Throttled(_)), busy, "{e:?}");
            assert_eq!(matches!(e, Pop3Error::Auth), !busy, "{e:?}");
            assert_eq!(heard.lock().unwrap().len(), 2);
        }
    }

    #[test]
    fn scram_bounds_the_work_and_the_salt() {
        let nonce = "rOprNGfwEbeRWgbNEkqO";
        let (_, bare) = scram_first("user", nonce);
        let salt = b64(b"salt");
        let first = |i: u32, salt: &str| format!("r={nonce}x,s={salt},i={i}");
        assert!(scram_final("pencil", nonce, &bare, &first(4096, &salt)).is_ok());
        for i in [0, 1, 4095, 600_001, u32::MAX] {
            assert!(scram_final("pencil", nonce, &bare, &first(i, &salt)).is_err());
        }
        let long_salt = b64(&[7u8; SCRAM_SALT_MAX + 1]);
        assert!(scram_final("pencil", nonce, &bare, &first(4096, &long_salt)).is_err());
        let max_salt = b64(&[7u8; SCRAM_SALT_MAX]);
        assert!(scram_final("pencil", nonce, &bare, &first(4096, &max_salt)).is_ok());
    }

    #[tokio::test]
    async fn capa_is_read_up_to_its_limit() {
        for (lines, ok) in [(CAPA_LINES, true), (CAPA_LINES + 1, false)] {
            let mut capa = "+OK\nUSER\nUIDL\n".to_owned();
            for i in 2..lines {
                capa += &format!("X-EXTRA-{i}\n");
            }
            capa += ".\n";
            let (stream, _) = fake(false, "+OK", move |line| match line {
                "CAPA" => say(&capa),
                _ => say("+OK\n"),
            });
            let got = open(stream, &plain_cfg()).await;
            assert_eq!(got.is_ok(), ok, "{lines}: {:?}", got.err());
            if !ok {
                assert!(matches!(got.unwrap_err(), Pop3Error::Protocol(_)));
            }
        }
    }

    #[test]
    fn listings_hold_at_most_what_stat_counted_and_a_million() {
        assert_eq!(listing_max(0), 0);
        assert_eq!(listing_max(12), 12);
        assert_eq!(listing_max(LISTING_MAX), 1_000_000);
        assert_eq!(listing_max(u32::MAX), 1_000_000);
    }

    #[tokio::test]
    async fn bad_and_repeated_uidls_are_left_out() {
        let (stream, _) = fake(false, "+OK", |line| match line {
            "CAPA" => say(CAPA),
            "USER alice" | "PASS secret" => say("+OK\n"),
            "STAT" => say("+OK 6 60\n"),
            "UIDL" => say(&format!(
                "+OK\n1 a\n2 bad\u{7f}id\n3 dup\n4 {}\n5 dup\n6 e\n.\n",
                "x".repeat(UIDL_MAX + 1)
            )),
            _ => say("+OK\n"),
        });
        let mut s = open(stream, &plain_cfg()).await.unwrap();
        let mut ids = Vec::new();
        s.uidl(|n, id| ids.push((n, id.to_owned()))).await.unwrap();
        assert_eq!(ids, [(1, "a".to_owned()), (6, "e".to_owned())]);
        // The session goes on.
        s.quit().await.unwrap();
    }

    #[tokio::test]
    async fn top_keeps_only_the_first_bytes_of_a_header() {
        let big = format!("X-Big: {}\r\n", "h".repeat(300 * 1024));
        let answer = format!("+OK\r\nSubject: s\r\n{big}\r\n.\r\n");
        let (stream, _) = fake(false, "+OK", move |line| match line {
            "CAPA" => say(CAPA),
            "USER alice" | "PASS secret" => say("+OK\n"),
            "TOP 1 0" => Then::Say(answer.clone()),
            _ => say("+OK 1 10\n"),
        });
        let mut s = open(stream, &plain_cfg()).await.unwrap();
        let head = s.top_headers(1).await.unwrap();
        assert_eq!(head.len() as u64, HEADERS_MAX);
        assert!(head.starts_with(b"Subject: s\r\nX-Big: hhh"));
        // The rest was read: the next answer is the next command's.
        s.noop().await.unwrap();
    }

    #[test]
    fn the_hard_ceiling_is_the_engines() {
        assert_eq!(MESSAGE_MAX, crate::guard::MESSAGE_MAX as u64);
        assert_eq!(MESSAGE_MAX, 160 * 1024 * 1024);
        assert_eq!(AUTO_DOWNLOAD_MAX, 25 * 1024 * 1024);
    }

    #[tokio::test]
    async fn listings_cannot_run_away() {
        // A number above the mailbox's, out of order, repeated without
        // end, or a line without its id.
        for listing in [
            "+OK\n1 a\n3 c\n.\n",
            "+OK\n2 b\n1 a\n.\n",
            "+OK\n1 a\n2 b\n2 b\n2 b\n",
            "+OK\n1 a b\n2\n.\n",
        ] {
            let listing = listing.to_owned();
            let (stream, _) = fake(false, "+OK", move |line| match line {
                "CAPA" => say(CAPA),
                "USER alice" | "PASS secret" => say("+OK\n"),
                "STAT" => say("+OK 2 20\n"),
                "UIDL" => say(&listing),
                _ => say("+OK\n"),
            });
            let mut s = open(stream, &plain_cfg()).await.unwrap();
            let e = s.uidl(|_, _| {}).await.unwrap_err();
            assert!(matches!(e, Pop3Error::Protocol(_)), "{e:?}");
            // The session is given up: nothing more is sent, QUIT included.
            assert!(matches!(s.quit().await, Err(Pop3Error::Lost(_))));
        }
    }

    #[tokio::test]
    async fn over_long_lines_and_bodies_end_the_session() {
        let long = format!("+OK {}\r\n", "x".repeat(LINE_MAX + 10));
        let (stream, _) = fake(false, "+OK", move |line| match line {
            "CAPA" => say(CAPA),
            "USER alice" | "PASS secret" => say("+OK\n"),
            "NOOP" => Then::Say(long.clone()),
            // One line of 2 MB, never ended.
            "RETR 1" => Then::Say(format!("+OK\r\n{}", "y".repeat(2 << 20))),
            _ => say("+OK 1 10\n"),
        });
        let mut s = open(stream, &plain_cfg()).await.unwrap();
        assert!(matches!(s.noop().await, Err(Pop3Error::Protocol(_))));

        let (stream, _) = fake(false, "+OK", move |line| match line {
            "CAPA" => say(CAPA),
            "USER alice" | "PASS secret" => say("+OK\n"),
            "RETR 1" => Then::Say(format!("+OK\r\n{}", "y".repeat(2 << 20))),
            _ => say("+OK 1 10\n"),
        });
        let mut s = open(stream, &plain_cfg()).await.unwrap();
        assert!(matches!(
            s.retr(1, 1024 * 1024).await,
            Err(Pop3Error::TooLarge)
        ));
        assert!(matches!(s.noop().await, Err(Pop3Error::Lost(_))));
    }

    #[tokio::test]
    async fn a_hang_up_mid_body_is_lost() {
        let (stream, _) = fake(false, "+OK", |line| match line {
            "CAPA" => say(CAPA),
            "USER alice" | "PASS secret" => say("+OK\n"),
            "RETR 1" => Then::Hang,
            _ => say("+OK 1 10\n"),
        });
        let mut s = open(stream, &plain_cfg()).await.unwrap();
        assert!(matches!(
            s.retr(1, MESSAGE_MAX).await,
            Err(Pop3Error::Lost(_))
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_server_times_out() {
        let (stream, _) = fake(false, "+OK", |line| match line {
            "CAPA" => say(CAPA),
            "USER alice" | "PASS secret" => say("+OK\n"),
            "NOOP" => Then::Silence,
            _ => say("+OK 1 10\n"),
        });
        let mut s = open(stream, &plain_cfg()).await.unwrap();
        assert!(matches!(s.noop().await, Err(Pop3Error::TimedOut)));

        // A greeting that never comes.
        let (client, _server) = tokio::io::duplex(1024);
        let e = Session::start(client, &plain_cfg(), Timing::default(), None)
            .await
            .unwrap_err();
        assert!(matches!(e, Pop3Error::TimedOut), "{e:?}");
    }

    #[test]
    fn answers_and_codes_are_read_strictly() {
        assert_eq!(parse_reply(b"+OK").unwrap(), Reply::Ok(String::new()));
        assert_eq!(parse_reply(b"+OK 2 30").unwrap(), Reply::Ok("2 30".into()));
        assert_eq!(parse_reply(b"-ERR no").unwrap(), Reply::Err("no".into()));
        assert_eq!(parse_reply(b"+ abc").unwrap(), Reply::More("abc".into()));
        assert!(parse_reply(b"+OKAY").is_err());
        assert!(parse_reply(b"* OK").is_err());
        assert!(parse_reply(b"").is_err());
        assert!(matches!(message_refusal("no such".into()), Pop3Error::Gone));
        assert!(matches!(
            message_refusal("[IN-USE] x".into()),
            Pop3Error::InUse(_)
        ));
        assert_eq!(valid_uidl(b"00000001abcd"), Some("00000001abcd"));
        assert!(valid_uidl(b"").is_none());
        assert!(valid_uidl("x".repeat(71).as_bytes()).is_none());
        assert!(valid_uidl(b"a b").is_none());
        assert!(valid_uidl(b"\xff\xfe").is_none());
    }

    #[test]
    fn response_codes_are_known_by_name_and_hierarchy() {
        assert_eq!(code("[SYS/TEMP] later"), Some(Code::SysTemp));
        assert_eq!(code("[sys/temp/disk] later"), Some(Code::SysTemp));
        assert_eq!(code("[SYS/PERM] gone"), Some(Code::SysPerm));
        assert_eq!(code("[AUTH/EXPIRED] renew it"), Some(Code::Auth));
        assert_eq!(code("[AUTHX] no"), None);
        assert_eq!(code("[SYS] what"), None);
        assert_eq!(code("[1024] Invalid password"), None);
        assert!(matches!(
            refusal("[SYS/PERM] gone".into()),
            Pop3Error::Refused(_)
        ));
        assert!(matches!(
            refusal("[SYS/TEMP/X] x".into()),
            Pop3Error::Throttled(_)
        ));
        // A bracket POP3 doesn't define is read by its words.
        assert!(matches!(
            login_refusal("[1024] Invalid password".into()),
            Pop3Error::Auth
        ));
        assert!(matches!(
            login_refusal("[1024] server busy".into()),
            Pop3Error::Throttled(_)
        ));
        assert!(matches!(
            message_refusal("[1024] no such".into()),
            Pop3Error::Gone
        ));
    }

    #[test]
    fn listing_lines_are_read_as_bytes() {
        assert_eq!(number_and_rest(b"1 abc"), Some((1, &b"abc"[..])));
        assert_eq!(number_and_rest(b"2 \xff"), Some((2, &b"\xff"[..])));
        assert_eq!(number_and_rest(b"1 a b"), Some((1, &b"a b"[..])));
        assert_eq!(number_and_rest(b"+1 a"), None);
        assert_eq!(number_and_rest(b"1"), None);
        assert_eq!(number_and_rest(b"x a"), None);
        // A UIDL is the whole rest: "1 foo bar" is no "foo".
        assert!(valid_uidl(b"foo bar").is_none());
        // A size is the first word; RFC 1939 lets more follow it.
        assert_eq!(size_of(b"120"), Some(120));
        assert_eq!(size_of(b"120 extra info"), Some(120));
        assert_eq!(size_of(b"-1"), None);
        assert_eq!(size_of(b""), None);
    }

    /// A multi-line answer read by `Conn::body`, and the line after it.
    async fn body_and_next(wire: &'static [u8], chunk: usize) -> (Vec<u8>, Vec<u8>) {
        // A duplex of `chunk` bytes hands over at most that many a read:
        // with 1, every state is carried across reads.
        let (client, mut server) = tokio::io::duplex(chunk);
        tokio::spawn(async move {
            server.write_all(wire).await.unwrap();
            server.write_all(b"+OK next\r\n").await.unwrap();
            std::future::pending::<()>().await;
        });
        let mut conn = Conn::new(client);
        let body = conn.body(MESSAGE_MAX, MESSAGE_MAX).await.unwrap();
        let next = conn.line().await.unwrap();
        (body, next)
    }

    #[tokio::test]
    async fn a_body_ends_only_at_crlf_dot_crlf() {
        for (wire, body) in [
            // A bare LF and a dot: the line goes on, nothing is smuggled.
            (
                &b"a\n.\r\n+OK smuggled\r\nb\r\n.\r\n"[..],
                &b"a\n.\r\n+OK smuggled\r\nb\r\n"[..],
            ),
            (b"a\n.\n+OK smuggled\r\n.\r\n", b"a\n.\n+OK smuggled\r\n"),
            (b"a\n.dot\r\n.\r\n", b"a\n.dot\r\n"),
            (b"x\r.\r\n.\r\n", b"x\r.\r\n"),
            // Dot-unstuffing only at the start of a line.
            (b"..x\r\n.\r\n", b".x\r\n"),
            (b"a\r\n..\r\n.\r\n", b"a\r\n.\r\n"),
            (b".\r\r\n.\r\n", b"\r\r\n"),
            // ".\n" is no end: the dot goes, the line goes on.
            (b".\n.\r\n.\r\n", b"\n.\r\n"),
            (b"\r\n.\r\n", b"\r\n"),
            (b".\r\n", b""),
        ] {
            for chunk in [1, 2, 3, 1 << 16] {
                let (got, next) = body_and_next(wire, chunk).await;
                assert_eq!(got, body, "{:?} by {chunk}", String::from_utf8_lossy(wire));
                assert_eq!(next, b"+OK next", "{:?}", String::from_utf8_lossy(wire));
            }
        }
    }

    #[tokio::test]
    async fn a_hostile_message_cannot_answer_for_the_server() {
        // The message holds "\n.\r\n" and fake answers; a server that
        // passes bare LFs through sends them as they are.
        let (stream, heard) = fake(false, "+OK", |line| match line {
            "CAPA" => say(CAPA),
            "USER alice" | "PASS secret" => say("+OK\n"),
            "STAT" => say("+OK 1 60\n"),
            "RETR 1" => Then::Say("+OK\r\nSubject: x\r\n\r\nhi\n.\r\n+OK\r\n-ERR\r\n.\r\n".into()),
            "DELE 1" => say("+OK marked\n"),
            "QUIT" => say("+OK bye\n"),
            _ => say("-ERR\n"),
        });
        let mut s = open(stream, &plain_cfg()).await.unwrap();
        let body = s.retr(1, MESSAGE_MAX).await.unwrap();
        assert_eq!(body, b"Subject: x\r\n\r\nhi\n.\r\n+OK\r\n-ERR\r\n");
        s.dele(1).await.unwrap();
        s.quit().await.unwrap();
        assert_eq!(heard.lock().unwrap().last().unwrap(), "QUIT");
    }

    #[tokio::test]
    async fn a_refused_greeting_is_no_refused_password() {
        for (greeting, check) in [
            ("-ERR server shutting down", "refused"),
            ("-ERR [SYS/TEMP] later", "busy"),
            ("-ERR [SYS/PERM] closed", "refused"),
            ("-ERR [AUTH] not today", "refused"),
            ("-ERR mailbox locked", "in use"),
            ("-ERR too many connections", "busy"),
        ] {
            let (stream, heard) = fake(false, greeting, mailbox(&[]));
            let got = match open(stream, &plain_cfg()).await.unwrap_err() {
                Pop3Error::Refused(_) => "refused",
                Pop3Error::Throttled(_) => "busy",
                Pop3Error::InUse(_) => "in use",
                other => panic!("{greeting}: {other:?}"),
            };
            assert_eq!(got, check, "{greeting}");
            assert!(heard.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn scram_after_the_go_ahead_never_falls_back() {
        // The server took the mechanism, then refused the account: no
        // PLAIN, no USER after it.
        let (stream, heard) = fake(false, "+OK", |line| match line {
            "CAPA" => say("+OK\nSASL SCRAM-SHA-256 PLAIN\nUSER\nUIDL\n.\n"),
            "AUTH SCRAM-SHA-256" => say("+ \n"),
            _ => say("-ERR no such user\n"),
        });
        let e = open(stream, &plain_cfg()).await.unwrap_err();
        assert!(matches!(e, Pop3Error::Auth), "{e:?}");
        assert_eq!(heard.lock().unwrap().len(), 3);

        // Refused before the go-ahead, but held or busy: about the
        // mailbox, not the mechanism.
        for (answer, in_use) in [
            ("-ERR mailbox locked by another session\n", true),
            ("-ERR server busy, try later\n", false),
        ] {
            let (stream, heard) = fake(false, "+OK", move |line| match line {
                "CAPA" => say("+OK\nSASL SCRAM-SHA-256 PLAIN\nUSER\nUIDL\n.\n"),
                _ => say(answer),
            });
            let e = open(stream, &plain_cfg()).await.unwrap_err();
            assert_eq!(matches!(e, Pop3Error::InUse(_)), in_use, "{e:?}");
            assert_eq!(matches!(e, Pop3Error::Throttled(_)), !in_use, "{e:?}");
            assert_eq!(*heard.lock().unwrap(), ["CAPA", "AUTH SCRAM-SHA-256"]);
        }
    }

    #[test]
    fn scram_reads_the_server_strictly() {
        let nonce = "rOprNGfwEbeRWgbNEkqO";
        let (_, bare) = scram_first("user", nonce);
        // A nonce with a byte RFC 5802 doesn't allow.
        let first = format!("r={nonce}x\u{7f},s=AAAA,i=4096");
        assert!(scram_final("pencil", nonce, &bare, &first).is_err());
        let first = format!("r={nonce}x y,s=AAAA,i=4096");
        assert!(scram_final("pencil", nonce, &bare, &first).is_err());
        // `v=` must come first.
        let step =
            scram_final("pencil", nonce, &bare, &format!("r={nonce}x,s=AAAA,i=4096")).unwrap();
        let v = format!("v={}", b64(&step.server_signature).as_str());
        scram_verify(v.as_bytes(), &step.server_signature).unwrap();
        let late = format!("x=1,{v}");
        assert!(scram_verify(late.as_bytes(), &step.server_signature).is_err());
    }

    #[tokio::test]
    async fn the_auth_line_counts_its_crlf() {
        // 255 bytes with the CRLF fit on one line; one more goes after the
        // server's go-ahead.
        for (extra, lines) in [(0, 1), (1, 2)] {
            let initial = "a".repeat(COMMAND_MAX - 2 - "AUTH X ".len() + extra);
            let (client, server) = tokio::io::duplex(1 << 16);
            let heard = tokio::spawn(async move {
                let mut io = BufReader::new(server);
                let mut heard = Vec::new();
                loop {
                    let mut line = String::new();
                    io.read_line(&mut line).await.unwrap();
                    heard.push(line.clone());
                    let answer: &[u8] = if line == "AUTH X\r\n" {
                        b"+ \r\n"
                    } else {
                        b"+OK\r\n"
                    };
                    io.write_all(answer).await.unwrap();
                    if answer == b"+OK\r\n" {
                        return heard;
                    }
                }
            });
            let mut conn = Conn::new(client);
            let reply = auth_begin(&mut conn, "X", &initial).await.unwrap();
            assert!(matches!(reply, Ok(Reply::Ok(_))));
            let heard = heard.await.unwrap();
            assert_eq!(heard.len(), lines);
            assert!(heard.iter().all(|l| l.len() <= COMMAND_MAX));
        }
    }

    /// A token endpoint that gives `access-2` for any refresh.
    async fn token_endpoint() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let mut io = BufReader::new(tcp);
                let mut length = 0usize;
                loop {
                    let mut line = String::new();
                    if io.read_line(&mut line).await.unwrap_or(0) == 0 {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':') {
                        if k.eq_ignore_ascii_case("content-length") {
                            length = v.trim().parse().unwrap_or(0);
                        }
                    }
                    if line == "\r\n" {
                        break;
                    }
                }
                let mut body = vec![0u8; length];
                let _ = tokio::io::AsyncReadExt::read_exact(&mut io, &mut body).await;
                let json = r#"{"access_token":"access-2","expires_in":3600,"token_type":"Bearer"}"#;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{json}",
                    json.len()
                );
                let _ = io.write_all(reply.as_bytes()).await;
                let _ = io.shutdown().await;
            }
        });
        format!("http://127.0.0.1:{port}")
    }

    /// An OAuth sign-in for a provider whose mail servers are `mail_host`,
    /// holding the token `access-1`.
    async fn oauth_login(base: &str, mechanism: Mechanism, mail_host: &str) -> Login {
        let mechanism_name = match mechanism {
            Mechanism::Xoauth2 => "xoauth2",
            Mechanism::Oauthbearer => "oauthbearer",
        };
        let provider: crate::oauth::Provider = serde_json::from_value(serde_json::json!({
            "id": "test",
            "name": "Test",
            "authorize_url": format!("{base}/authorize"),
            "token_url": format!("{base}/token"),
            "tenant": null,
            "scopes": ["mail"],
            "mechanism": mechanism_name,
            "imap": { "host": mail_host, "port": 993, "security": "tls" },
            "smtp": { "host": mail_host, "port": 465, "security": "tls" },
            "android_redirect": "{app_scheme}://oauth",
        }))
        .unwrap();
        let stored = crate::oauth::Stored {
            provider: "test".into(),
            client: crate::oauth::Client {
                client_id: "test-client".into(),
                client_secret: None,
                tenant: None,
            },
            refresh_token: "refresh-0".into(),
        };
        let session = crate::oauth::Session::with_provider(provider, stored, |_| Ok(()));
        session.seed("access-1".to_owned().into(), 3600).await;
        Login::oauth(Arc::new(session)).with_pins(vec![Pin {
            host: "localhost".into(),
            sha256: crate::cert::sha256(CERT),
        }])
    }

    fn oauth_cfg(login: Login) -> Pop3Config {
        Pop3Config {
            login,
            ..cfg(Security::Tls, "localhost")
        }
    }

    /// A server that takes the token `valid` with `mechanism`, and
    /// answers any other with an error challenge.
    fn oauth_server(mechanism: &'static str, valid: &'static str) -> impl FnMut(&str) -> Then {
        move |line| {
            if line == "CAPA" {
                return say("+OK\nSASL XOAUTH2 OAUTHBEARER\nUIDL\n.\n");
            }
            if let Some(initial) = line.strip_prefix(&format!("AUTH {mechanism} ")) {
                let decoded = String::from_utf8(unb64(initial).unwrap()).unwrap();
                if decoded.contains(&format!("auth=Bearer {valid}\x01")) {
                    return say("+OK signed in\n");
                }
                return say("+ eyJzdGF0dXMiOiI0MDEifQ==\n");
            }
            // The answer to the error challenge.
            say("-ERR [AUTH] invalid token\n")
        }
    }

    #[tokio::test]
    async fn xoauth2_and_oauthbearer_send_the_token_only_once_asked() {
        for (mechanism, name, first) in [
            (
                Mechanism::Xoauth2,
                "XOAUTH2",
                "user=alice\x01auth=Bearer access-1\x01\x01",
            ),
            (
                Mechanism::Oauthbearer,
                "OAUTHBEARER",
                "n,a=alice,\x01host=localhost\x01port=995\x01auth=Bearer access-1\x01\x01",
            ),
        ] {
            let login = oauth_login("http://127.0.0.1:9", mechanism, "localhost").await;
            let (stream, heard) = fake(true, "+OK", oauth_server(name, "access-1"));
            let s = open(stream, &oauth_cfg(login)).await.unwrap();
            assert_eq!(s.method(), Method::OAuth);
            let heard = heard.lock().unwrap().clone();
            assert_eq!(
                heard[1],
                format!("AUTH {name} {}", b64(first.as_bytes()).as_str())
            );
        }
    }

    #[tokio::test]
    async fn a_refused_token_is_answered_renewed_and_tried_once_more() {
        let base = token_endpoint().await;
        for (mechanism, name, abort) in [
            (Mechanism::Xoauth2, "XOAUTH2", ""),
            (Mechanism::Oauthbearer, "OAUTHBEARER", "AQ=="),
        ] {
            let login = oauth_login(&base, mechanism, "localhost").await;
            let (stream, heard) = fake(true, "+OK", oauth_server(name, "access-2"));
            let s = open(stream, &oauth_cfg(login)).await.unwrap();
            assert_eq!(s.method(), Method::OAuth);
            let heard = heard.lock().unwrap().clone();
            // The error challenge is answered so the server ends with -ERR.
            assert_eq!(heard[2], abort, "{name}");
            assert!(heard[3].starts_with(&format!("AUTH {name} ")));
            assert_eq!(heard.len(), 5, "{heard:?}");
        }

        // A token endpoint that can't be reached: offline, not a refusal.
        let login = oauth_login("http://127.0.0.1:9", Mechanism::Xoauth2, "localhost").await;
        let (stream, _) = fake(true, "+OK", oauth_server("XOAUTH2", "access-2"));
        let e = open(stream, &oauth_cfg(login)).await.unwrap_err();
        assert!(matches!(e, Pop3Error::TokenUnavailable(_)), "{e:?}");
    }

    #[tokio::test]
    async fn a_token_goes_only_to_its_provider_and_over_tls() {
        // Another provider's servers.
        let login = oauth_login("http://127.0.0.1:9", Mechanism::Xoauth2, "mail.example.org").await;
        let (stream, heard) = fake(true, "+OK", oauth_server("XOAUTH2", "access-1"));
        let e = open(stream, &oauth_cfg(login)).await.unwrap_err();
        assert!(matches!(e, Pop3Error::Tls(_)), "{e:?}");
        assert_eq!(*heard.lock().unwrap(), ["CAPA"]);

        // Without TLS, even to the provider's own host.
        let login = oauth_login("http://127.0.0.1:9", Mechanism::Xoauth2, "127.0.0.1").await;
        let (stream, heard) = fake(false, "+OK", oauth_server("XOAUTH2", "access-1"));
        let cfg = Pop3Config {
            login,
            ..plain_cfg()
        };
        let e = open(stream, &cfg).await.unwrap_err();
        assert!(matches!(e, Pop3Error::Tls(_)), "{e:?}");
        assert_eq!(*heard.lock().unwrap(), ["CAPA"]);
    }
}
