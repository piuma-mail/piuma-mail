//! SMTP: turn a draft into a message and hand it to the account's server.
//!
//! Sending is two steps: the SMTP server accepts the message, then a copy goes
//! into the account's Sent folder over IMAP (except on servers that file it
//! themselves, like Gmail). A failure in the second step never turns a sent
//! message into an error: the report says the copy is missing instead.

use std::fmt;
use std::time::Duration;

use lettre::message::header::{
    ContentTransferEncoding, ContentType, Header, HeaderName, HeaderValue,
};
use lettre::message::{Attachment, Body, Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::{Credentials, Mechanism as LettreMechanism};
use lettre::transport::smtp::client::{AsyncSmtpConnection, AsyncTokioStream};
use lettre::transport::smtp::extension::ClientId;
use lettre::Message;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;

use crate::auth::{sasl_abort, sasl_initial_base64, sasl_name, Credential, Login};
use crate::oauth::{Mechanism, TokenError};

use crate::bidi;
use crate::compose_image::{self, InlineImage};
use crate::mdn::{DispositionNotificationTo, Importance, XPriority};
use crate::rich::{self, Mark};
use crate::signature::{self, Signature, LOGO_CID};

use crate::imap::{Connection, ImapConfig};
use crate::model::{Account, AccountKind, Security};

#[derive(Clone)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub security: Security,
    pub username: String,
    /// The password or OAuth sign-in, and the certificates trusted.
    pub login: Login,
}

impl fmt::Debug for SmtpConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmtpConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("security", &self.security)
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

impl SmtpConfig {
    /// The SMTP settings of an account, or None for non-IMAP accounts.
    pub fn for_account(account: &Account, login: &Login) -> Option<Self> {
        match &account.kind {
            AccountKind::Imap { smtp, username, .. } => Some(SmtpConfig {
                host: smtp.host.clone(),
                port: smtp.port,
                security: smtp.security,
                username: username.clone(),
                login: login.clone(),
            }),
            AccountKind::Jmap { .. } => None,
        }
    }

    /// Servers that put a copy in Sent on their own; appending would
    /// duplicate it.
    fn files_sent_itself(&self) -> bool {
        let host = self.host.to_ascii_lowercase();
        host.ends_with("gmail.com") || host.ends_with("googlemail.com")
    }
}

/// What the person wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Draft {
    pub from_name: String,
    pub from_email: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub body: String,
    /// Message-ID of the message being answered, with angle brackets.
    pub in_reply_to: Option<String>,
    /// The thread so far, oldest first, with angle brackets.
    pub references: Vec<String>,
    pub files: Vec<OutgoingFile>,
    /// Added after the person's text, above any quoted message. With one,
    /// the email also gets an HTML version.
    pub signature: Option<Signature>,
    /// When it goes, in Unix seconds, for mail sent later; now when None.
    pub date: Option<i64>,
    /// An answer to an invite: the iTIP REPLY that goes beside the text,
    /// as a `text/calendar` part the organizer's calendar reads.
    pub calendar: Option<String>,
    /// Bold, italic and links over [body]; with them, or with a list or a
    /// quote in it, the email also gets an HTML version.
    pub marks: Vec<Mark>,
    /// Pictures inside the text, one for each
    /// [`compose_image::PLACEHOLDER`] in [body], in order.
    pub images: Vec<InlineImage>,
    /// Goes as plain text only (`format=flowed`): no HTML version, the
    /// formatting left out and any picture attached as a file.
    pub plain_text: bool,
    /// Asks for a read receipt (`Disposition-Notification-To`).
    pub read_receipt: bool,
    /// Marked important (`Importance: high`, `X-Priority: 1`).
    pub high_priority: bool,
}

/// A file attached to a draft.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct OutgoingFile {
    pub name: String,
    /// Content type, like "application/pdf".
    pub mime: String,
    pub data: Vec<u8>,
}

impl fmt::Debug for OutgoingFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} ({}, {} bytes)",
            self.name,
            self.mime,
            self.data.len()
        )
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SendError {
    #[error("“{0}” is not an email address")]
    Address(String),
    #[error("add at least one recipient")]
    NoRecipients,
    #[error("could not build the message: {0}")]
    Build(String),
    #[error("could not reach {host}: {detail}")]
    Connect { host: String, detail: String },
    #[error("the server rejected the user name or password")]
    Auth,
    /// The server's certificate was refused; the person may trust it.
    /// Kept in the outbox as an insecure connection ([insecure_reason]).
    #[error("could not make a secure connection: {0}")]
    Certificate(Box<crate::tls::Refused>),
    #[error("the server refused the message: {0}")]
    Rejected(String),
    /// The server did not take the message now (a 4xx: greylisting, an
    /// overload); it may well take it later, so the outbox keeps it and
    /// tries again in a later batch.
    #[error("the server deferred the message: {0}")]
    Deferred(String),
    /// The connection broke after the message was handed over and before
    /// the server said whether it took it: it may have gone. Never sent
    /// again without asking.
    #[error("the server may have taken the message: {0}")]
    Uncertain(String),
    /// The connection could not be made secure: a certificate that
    /// doesn't check out, or a server without encryption. Waiting won't
    /// fix it, so it shows rather than waits.
    #[error("could not make a secure connection to {host}: {detail}")]
    Tls { host: String, detail: String },
    /// The server's reply broke the SMTP exchange before the message text
    /// was sent (a reply out of turn, a line without end): nothing was
    /// handed over, so the outbox shows why and waits for the person.
    /// The same after the message text is [SendError::Uncertain].
    #[error("the server's reply was not valid SMTP: {0}")]
    Protocol(String),
}

/// Whether a refusal kept in the outbox is [SendError::Tls]'s: the
/// connection could not be made secure.
pub fn insecure_reason(reason: &str) -> bool {
    reason.starts_with("could not make a secure connection")
}

impl SendError {
    /// The server could not be reached: the message can wait in the
    /// outbox and go once the connection is back.
    pub fn is_offline(&self) -> bool {
        matches!(self, SendError::Connect { .. })
    }

    /// Only the person can mend it: a refused sign-in or certificate.
    pub fn needs_person(&self) -> bool {
        matches!(self, SendError::Auth | SendError::Certificate(_))
    }
}

pub type Result<T> = std::result::Result<T, SendError>;

/// A message built and ready to go, as it will reach the server: built
/// once, so a message sent later keeps its Message-ID and date.
#[derive(Clone, PartialEq, Eq)]
pub struct Ready {
    pub message_id: String,
    pub from: String,
    /// Every address it goes to, Bcc included.
    pub recipients: Vec<String>,
    /// The RFC 5322 text, without Bcc.
    pub raw: Vec<u8>,
}

impl fmt::Debug for Ready {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ready")
            .field("message_id", &self.message_id)
            .field("recipients", &self.recipients)
            .field("bytes", &self.raw.len())
            .finish_non_exhaustive()
    }
}

/// Builds a draft into the message that will go out.
pub fn ready(draft: &Draft) -> Result<Ready> {
    Ok(ready_from(&build(draft)?, &draft.from_email))
}

/// A built message, ready to go; `from` when its envelope names nobody.
pub(crate) fn ready_from(message: &Message, from: &str) -> Ready {
    let envelope = message.envelope();
    Ready {
        message_id: message
            .headers()
            .get_raw("Message-ID")
            .unwrap_or_default()
            .to_owned(),
        from: envelope
            .from()
            .map(ToString::to_string)
            .unwrap_or_else(|| from.to_owned()),
        recipients: envelope.to().iter().map(ToString::to_string).collect(),
        raw: message.formatted(),
    }
}

/// The message with its Date header set to `at` (Unix seconds): mail
/// sent later is dated when it actually goes. The rest stays byte for
/// byte, Message-ID included. A redirected message (Resent-* headers on
/// top) keeps its own Date: its Resent-Date is the one set.
pub fn redate(raw: &[u8], at: i64) -> Vec<u8> {
    let resent = raw
        .get(..7)
        .is_some_and(|h| h.eq_ignore_ascii_case(b"resent-"));
    let (field, name): (&[u8], &str) = if resent {
        (b"resent-date:", "Resent-Date")
    } else {
        (b"date:", "Date")
    };
    let mut headers = lettre::message::header::Headers::new();
    headers.set(lettre::message::header::Date::new(
        std::time::UNIX_EPOCH + Duration::from_secs(at.max(0) as u64),
    ));
    let Some(date) = headers.get_raw("Date") else {
        return raw.to_vec();
    };
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map_or(raw.len(), |i| i + 2);
    let mut start = 0;
    while start < end {
        let line_end = raw[start..end]
            .windows(2)
            .position(|w| w == b"\r\n")
            .map_or(end, |i| start + i + 2);
        if raw[start..line_end]
            .get(..field.len())
            .is_some_and(|h| h.eq_ignore_ascii_case(field))
        {
            // Folded lines belong to the header.
            let mut stop = line_end;
            while stop < end && matches!(raw[stop], b' ' | b'\t') {
                stop = raw[stop..end]
                    .windows(2)
                    .position(|w| w == b"\r\n")
                    .map_or(end, |i| stop + i + 2);
            }
            let mut out = Vec::with_capacity(raw.len() + 8);
            out.extend_from_slice(&raw[..start]);
            out.extend_from_slice(format!("{name}: {date}\r\n").as_bytes());
            out.extend_from_slice(&raw[stop..]);
            return out;
        }
        start = line_end;
    }
    raw.to_vec()
}

/// What happened after a successful send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendReport {
    pub message_id: String,
    /// Whether the copy is in Sent.
    pub filed: Filing,
}

/// Builds the RFC 5322 message for a draft.
pub fn build(draft: &Draft) -> Result<Message> {
    if draft.to.is_empty() && draft.cc.is_empty() && draft.bcc.is_empty() {
        return Err(SendError::NoRecipients);
    }
    assemble(draft, false)
}

/// Builds the copy of an unfinished draft kept in the Drafts folder: it
/// may have no recipients yet, an address still being typed is left out,
/// Bcc stays in, and the signature is added only when it goes.
pub fn build_unsent(draft: &Draft) -> Result<Message> {
    assemble(
        &Draft {
            signature: None,
            ..draft.clone()
        },
        true,
    )
}

fn assemble(draft: &Draft, unsent: bool) -> Result<Message> {
    let from = mailbox(&draft.from_name, &draft.from_email)?;
    let mut b = Message::builder()
        .from(from.clone())
        .subject(draft.subject.trim().replace(['\r', '\n'], " "))
        .date(match draft.date {
            Some(at) => std::time::UNIX_EPOCH + std::time::Duration::from_secs(at.max(0) as u64),
            None => std::time::SystemTime::now(),
        })
        .message_id(None);
    let address = |a: &String| match parse(a) {
        Err(_) if unsent => Ok(None),
        other => other.map(Some),
    };
    let mut anyone = false;
    for a in &draft.to {
        if let Some(m) = address(a)? {
            b = b.to(m);
            anyone = true;
        }
    }
    for a in &draft.cc {
        if let Some(m) = address(a)? {
            b = b.cc(m);
            anyone = true;
        }
    }
    for a in &draft.bcc {
        if let Some(m) = address(a)? {
            b = b.bcc(m);
            anyone = true;
        }
    }
    if unsent {
        b = b.keep_bcc();
        if !anyone {
            // Never sent, but the builder wants someone to send it to.
            let envelope =
                lettre::address::Envelope::new(Some(from.email.clone()), vec![from.email.clone()])
                    .map_err(|e| SendError::Build(e.to_string()))?;
            b = b.envelope(envelope);
        }
    }
    if let Some(id) = &draft.in_reply_to {
        b = b.in_reply_to(id.clone());
    }
    if !draft.references.is_empty() {
        b = b.references(draft.references.join(" "));
    }
    if draft.read_receipt {
        b = b.header(DispositionNotificationTo(from.to_string()));
    }
    if draft.high_priority {
        b = b.header(Importance("high".into()));
        b = b.header(XPriority("1 (Highest)".into()));
    }
    if unsent && draft.plain_text {
        b = b.header(PiumaPlain("1".into()));
    }
    let body = lf_line_endings(&draft.body);
    let sig = draft.signature.as_ref().filter(|s| !s.lines().is_empty());
    // Each picture with its Content-ID; those with no place in the text,
    // and every one in plain text, go as files.
    let placed = body.matches(compose_image::PLACEHOLDER).count();
    let mut images: Vec<InlineImage> = Vec::new();
    let mut files = draft.files.clone();
    for (i, image) in draft.images.iter().enumerate() {
        if draft.plain_text || i >= placed {
            files.push(OutgoingFile {
                name: image.name.clone(),
                mime: image.mime.clone(),
                data: image.data.clone(),
            });
        } else {
            images.push(InlineImage {
                cid: if image.cid.is_empty() {
                    compose_image::new_cid(i)
                } else {
                    image.cid.clone()
                },
                ..image.clone()
            });
        }
    }
    let own = signature::split_quote(&body).0;
    let formatted = !draft.plain_text
        && (rich::is_formatted(own, &draft.marks)
            || (!images.is_empty() && own.contains(compose_image::PLACEHOLDER)));
    if let Some(marks) =
        rich::encode(&draft.marks).filter(|m| unsent && formatted && m.len() <= rich::HEADER_MAX)
    {
        b = b.header(PiumaFormat(marks));
    }
    let content = match (sig, &draft.calendar) {
        (_, Some(ics)) => Content::Rich(
            MultiPart::alternative()
                .singlepart(SinglePart::plain(if unsent {
                    body
                } else {
                    directed_plain(&body)
                }))
                .singlepart(
                    SinglePart::builder()
                        .header(
                            ContentType::parse("text/calendar; charset=utf-8; method=REPLY")
                                .map_err(|e| SendError::Build(e.to_string()))?,
                        )
                        // Its lines are folded already, so it goes as it
                        // is: calendars read a plain part best.
                        .body({
                            let ics = lf_line_endings(ics);
                            Body::new_with_encoding(ics, ContentTransferEncoding::EightBit)
                                .unwrap_or_else(Body::new)
                        }),
                ),
        ),
        _ if draft.plain_text => {
            let text = plain_text(&compose_image::without(&body), sig, &[], unsent);
            if unsent {
                Content::Plain(text)
            } else {
                Content::Flowed(crate::flowed::encode(&text))
            }
        }
        (None, None) if !formatted => {
            Content::Plain(if unsent { body } else { directed_plain(&body) })
        }
        (sig, None) => Content::Rich(rich_body(&body, sig, &draft.marks, &images, unsent)),
    };
    let flowed = || {
        ContentType::parse("text/plain; charset=utf-8; format=flowed")
            .map_err(|e| SendError::Build(e.to_string()))
    };
    let built = if files.is_empty() {
        match content {
            Content::Plain(text) => b.header(ContentType::TEXT_PLAIN).body(text),
            Content::Flowed(text) => b.header(flowed()?).body(text),
            Content::Rich(rich) => b.multipart(rich),
        }
    } else {
        let mixed = match content {
            Content::Plain(text) => MultiPart::mixed().singlepart(SinglePart::plain(text)),
            Content::Flowed(text) => {
                MultiPart::mixed().singlepart(SinglePart::builder().header(flowed()?).body(text))
            }
            Content::Rich(rich) => MultiPart::mixed().multipart(rich),
        };
        let mut mixed = mixed;
        for file in &files {
            let kind = ContentType::parse(&file.mime)
                .unwrap_or_else(|_| ContentType::parse("application/octet-stream").unwrap());
            let name = crate::imap::file_name(&file.name);
            mixed = mixed.singlepart(if file.mime.eq_ignore_ascii_case("message/rfc822") {
                Attachment::new(name).body(message_body(&file.data), kind)
            } else {
                Attachment::new(name).body(file.data.clone(), kind)
            });
        }
        b.multipart(mixed)
    };
    built.map_err(|e| SendError::Build(e.to_string()))
}

/// A message attached whole (Forward as attachment). RFC 2046 wants it
/// in 7bit or 8bit so mail apps open it as an email: 7bit when it is plain
/// ASCII, as most mail is once encoded. One with 8-bit text goes as
/// base64, which every server takes (8bit needs the server's 8BITMIME,
/// and lettre refuses it without) and mail apps still open.
fn message_body(data: &[u8]) -> Body {
    let seven_bit = data.is_ascii()
        && !data.contains(&0)
        && data.split(|&b| b == b'\n').all(|l| l.len() <= 998);
    if seven_bit {
        Body::dangerous_pre_encoded(
            crate::envelope::to_crlf(data),
            ContentTransferEncoding::SevenBit,
        )
    } else {
        Body::new(data.to_vec())
    }
}

enum Content {
    Plain(String),
    /// Plain text only, already in `format=flowed` lines.
    Flowed(String),
    Rich(MultiPart),
}

/// A saved draft written as plain text only, so it opens again so.
#[derive(Clone)]
struct PiumaPlain(String);

impl Header for PiumaPlain {
    fn name() -> HeaderName {
        HeaderName::new_from_ascii_str(PLAIN_HEADER)
    }

    fn parse(s: &str) -> std::result::Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Ok(Self(s.to_owned()))
    }

    fn display(&self) -> HeaderValue {
        HeaderValue::new(Self::name(), self.0.clone())
    }
}

/// The header a saved draft written as plain text only carries.
pub const PLAIN_HEADER: &str = "X-Piuma-Plain";

/// Where a saved draft keeps its bold, italic and links.
#[derive(Clone)]
struct PiumaFormat(String);

impl Header for PiumaFormat {
    fn name() -> HeaderName {
        HeaderName::new_from_ascii_str(rich::HEADER)
    }

    fn parse(s: &str) -> std::result::Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Ok(Self(s.to_owned()))
    }

    fn display(&self) -> HeaderValue {
        HeaderValue::new(Self::name(), self.0.clone())
    }
}

/// The plain-text copy of `body`: the person's text (quote bars as "> ",
/// pictures by name), the signature, then any quote. A draft kept
/// [unsent] keeps its quote bars and pictures in place, so it opens again
/// as it was written.
fn plain_text(body: &str, sig: Option<&Signature>, images: &[InlineImage], unsent: bool) -> String {
    let (own, quote) = signature::split_quote(body);
    let own = own.trim_end();
    let gap = if quote.is_empty() { "" } else { "\n\n" };
    let own_text = if unsent {
        own.to_owned()
    } else {
        let text = compose_image::plain(&rich::plain(own), images);
        if bidi::first_strong_rtl(own) == Some(true) {
            bidi::mark_rtl_lines(&text)
        } else {
            text
        }
    };
    match sig {
        Some(sig) => format!("{own_text}\n\n{}{gap}{quote}", sig.text()),
        None => format!("{own_text}{gap}{quote}"),
    }
}

/// [body] for a plain-text part: when the person's own text reads right
/// to left, its lines are marked so (`bidi::mark_rtl_lines`); the quote
/// below it stays as it came.
fn directed_plain(body: &str) -> String {
    let (own, quote) = signature::split_quote(body);
    if bidi::first_strong_rtl(own) == Some(true) {
        format!("{}{quote}", bidi::mark_rtl_lines(own))
    } else {
        body.to_owned()
    }
}

/// The `dir` of what the person wrote: theirs by its first strong
/// letter, as the composer showed it, else `auto`.
fn html_dir(text: &str) -> &'static str {
    match bidi::first_strong_rtl(text) {
        Some(true) => "rtl",
        Some(false) => "ltr",
        None => "auto",
    }
}

/// The text with its formatting and pictures and the signature after it
/// (above any quote), in both versions: plain text, and HTML with the
/// pictures and the logo inside the message.
fn rich_body(
    body: &str,
    sig: Option<&Signature>,
    marks: &[Mark],
    images: &[InlineImage],
    unsent: bool,
) -> MultiPart {
    let (own, quote) = signature::split_quote(body);
    let own = own.trim_end();
    let text = plain_text(body, sig, images, unsent);
    let own_html = if rich::is_formatted(own, marks) {
        rich::to_html(own, marks)
    } else {
        signature::text_to_html(own)
    };
    // The person's text reads the way it was written; the signature and
    // the quote each by their own text, as a plain-text reader shows them.
    let html = format!(
        "<div dir=\"{}\" style=\"font-family:-apple-system,'Segoe UI',Helvetica,Arial,sans-serif;font-size:15px;line-height:1.55\">{}{}{}</div>",
        html_dir(own),
        compose_image::html(&own_html, images),
        sig.map(|s| format!("<div dir=\"auto\">{}</div>", s.html()))
            .unwrap_or_default(),
        if quote.is_empty() {
            String::new()
        } else {
            format!(
                "<div dir=\"auto\" style=\"margin-top:18px\">{}</div>",
                signature::text_to_html(quote.trim())
            )
        },
    );
    let html_part = SinglePart::html(html);
    let alternative = MultiPart::alternative().singlepart(SinglePart::plain(text));
    // The pictures of the text, then the signature's logo.
    let mut inside: Vec<(String, &str, &[u8])> = images
        .iter()
        .map(|i| (i.cid.clone(), i.mime.as_str(), i.data.as_slice()))
        .collect();
    if let Some((Some(logo), signature::Template::Logo)) = sig.map(|s| (&s.logo, s.template)) {
        inside.push((
            LOGO_CID.to_string(),
            logo.mime.as_str(),
            logo.data.as_slice(),
        ));
    }
    if inside.is_empty() {
        return alternative.singlepart(html_part);
    }
    let mut related = MultiPart::related().singlepart(html_part);
    for (cid, mime, data) in inside {
        let kind =
            ContentType::parse(mime).unwrap_or_else(|_| ContentType::parse("image/png").unwrap());
        related = related.singlepart(Attachment::new_inline(cid).body(data.to_vec(), kind));
    }
    alternative.multipart(related)
}

fn mailbox(name: &str, email: &str) -> Result<Mailbox> {
    let addr = email
        .trim()
        .parse()
        .map_err(|_| SendError::Address(email.trim().to_owned()))?;
    let name = clean_name(name);
    Ok(Mailbox::new((!name.is_empty()).then_some(name), addr))
}

/// Accepts "a@b.c" and "Name <a@b.c>".
///
/// The name may come from received mail (a reply, an invite's organizer),
/// so it is never read as address syntax: the address is what is between
/// the last angle brackets, and the name is only text. A quoted local part
/// stays exactly as written, so the envelope and the To line name the same
/// recipient.
fn parse(text: &str) -> Result<Mailbox> {
    let text = text.trim();
    let bad = || SendError::Address(text.to_owned());
    let split = text
        .strip_suffix('>')
        .and_then(|t| t.rsplit_once('<'))
        .map(|(name, addr)| (unquote(name.trim()), addr.trim()));
    let (name, email) = match split {
        Some((name, addr)) => match addr.parse::<lettre::Address>() {
            Ok(email) => (name, email),
            // An address with a '<' of its own, inside quotes.
            Err(_) => from_lettre(text).ok_or_else(bad)?,
        },
        None => match text.parse::<lettre::Address>() {
            Ok(email) => (String::new(), email),
            // Forms like "a@b.c (Name)".
            Err(_) => from_lettre(text).ok_or_else(bad)?,
        },
    };
    let name = clean_name(&name);
    Ok(Mailbox::new((!name.is_empty()).then_some(name), email))
}

fn from_lettre(text: &str) -> Option<(String, lettre::Address)> {
    let m: Mailbox = text.parse().ok()?;
    Some((m.name.unwrap_or_default(), m.email))
}

/// A display name without its quotes: `"Bianchi, Luca"` is `Bianchi, Luca`.
fn unquote(name: &str) -> String {
    let Some(inner) = name
        .strip_prefix('"')
        .and_then(|n| n.strip_suffix('"'))
        .filter(|_| name.len() >= 2)
    else {
        return name.to_owned();
    };
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        out.push(if c == '\\' {
            chars.next().unwrap_or(c)
        } else {
            c
        });
    }
    out
}

/// A display name on one line: line breaks, tabs and other control
/// characters (typed, pasted or from received mail) become single spaces,
/// so a name can't break the header it goes in.
fn clean_name(name: &str) -> String {
    name.split(|c: char| c.is_control() || c.is_whitespace())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Text with every line ending as a bare LF, a lone CR included; the
/// message builder turns them all into CRLF.
fn lf_line_endings(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// The message with every line ending as CRLF: a bare CR or LF becomes
/// one. Done again here, right before the message goes, for messages
/// built by older versions and kept in the outbox, so no line of the
/// content can end in a way the server reads differently from us, and
/// every line that starts with a dot is one the transport dot-stuffs.
fn crlf_line_endings(raw: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    let clean = raw.iter().enumerate().all(|(i, &b)| match b {
        b'\r' => raw.get(i + 1) == Some(&b'\n'),
        b'\n' => i > 0 && raw[i - 1] == b'\r',
        _ => true,
    });
    if clean {
        return std::borrow::Cow::Borrowed(raw);
    }
    let mut out = Vec::with_capacity(raw.len() + raw.len() / 32);
    let mut i = 0;
    while i < raw.len() {
        match raw[i] {
            b'\r' if raw.get(i + 1) == Some(&b'\n') => {
                out.extend_from_slice(b"\r\n");
                i += 1;
            }
            b'\r' | b'\n' => out.extend_from_slice(b"\r\n"),
            b => out.push(b),
        }
        i += 1;
    }
    std::borrow::Cow::Owned(out)
}

/// Hands a message to the SMTP server.
///
/// The steps are taken one by one, so a failure says how far the message
/// got: anything before the message text is sent is safe to try again,
/// while a connection lost after it, before the server's answer, leaves
/// the server holding it or not ([SendError::Uncertain]).
pub async fn send(cfg: &SmtpConfig, ready: &Ready) -> Result<()> {
    send_within(cfg, ready, Limits::default()).await
}

/// How long a send may wait on the server.
#[derive(Debug, Clone, Copy)]
#[doc(hidden)]
pub struct Limits {
    /// One step: connecting and securing the connection, EHLO, AUTH,
    /// MAIL, each RCPT, DATA, and the server's answer to the message.
    pub step: Duration,
    /// The slowest upload still taken for moving: the message transfer
    /// may take `step` plus its size at this rate, so a large message on
    /// a slow uplink is not cut.
    pub bytes_per_second: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            step: SMTP_TIMEOUT,
            // About 128 kbit/s: a poor mobile uplink.
            bytes_per_second: 16 * 1024,
        }
    }
}

impl Limits {
    /// How long the message transfer and the server's answer may take.
    pub fn transfer(&self, bytes: usize) -> Duration {
        self.step + Duration::from_secs(bytes as u64 / self.bytes_per_second.max(1))
    }
}

/// [send], with its own limits (tests use short ones).
#[doc(hidden)]
pub async fn send_within(cfg: &SmtpConfig, ready: &Ready, limits: Limits) -> Result<()> {
    use lettre::transport::smtp::commands::{Data, Ehlo, Mail, Rcpt};
    use lettre::transport::smtp::extension::{Extension, MailBodyParameter, MailParameter};

    let address = |a: &str| {
        a.parse::<lettre::Address>()
            .map_err(|_| SendError::Address(a.to_owned()))
    };
    let recipients = ready
        .recipients
        .iter()
        .map(|r| address(r))
        .collect::<Result<Vec<_>>>()?;
    let from = address(&ready.from)?;
    let body = crlf_line_endings(&ready.raw);
    crate::tls::use_one_crypto_provider();
    let host = cfg.host.as_str();
    // A step the server never answers fails like a dropped connection:
    // before the message text it is safe to try again later; once the
    // text is on its way, the server may have the message.
    let stalled = |step: Step| {
        let detail = format!("no answer within {} s", limits.step.as_secs());
        if step == Step::Message {
            SendError::Uncertain(detail)
        } else {
            SendError::Connect {
                host: host.to_owned(),
                detail,
            }
        }
    };
    // Our own TLS, as for IMAP: certificates the person trusted for this
    // server count, a refused one says why, and STARTTLS is required.
    let mut conn = tokio::time::timeout(limits.step, connect(cfg))
        .await
        .map_err(|_| stalled(Step::Connect))??;
    let hello = ClientId::default();
    // What the server takes at most (RFC 1870), from its EHLO: lettre
    // keeps the extensions it uses, not this one.
    let ehlo = tokio::time::timeout(limits.step, conn.command(Ehlo::new(hello.clone())))
        .await
        .map_err(|_| stalled(Step::Connect))?
        .map_err(|e| classify(host, Step::Connect, e))?;
    let size = advertised_size(ehlo.message());
    if let Some(Some(most)) = size {
        if body.len() > most {
            abort(&mut conn, limits.step).await;
            return Err(SendError::Rejected(format!(
                "the message is {} and the server takes at most {}",
                megabytes(body.len()),
                megabytes(most)
            )));
        }
    }
    // The password, or an OAuth token renewed once if refused.
    let signed = tokio::time::timeout(limits.step, sign_in(&mut conn, cfg))
        .await
        .map_err(|_| stalled(Step::Auth))
        .and_then(|r| r);
    if let Err(e) = signed {
        abort(&mut conn, limits.step).await;
        return Err(e);
    }
    let mut options = Vec::new();
    let wide = !ready.from.is_ascii() || ready.recipients.iter().any(|r| !r.is_ascii());
    if wide && conn.server_info().supports_feature(Extension::SmtpUtfEight) {
        options.push(MailParameter::SmtpUtfEight);
    }
    if !body.is_ascii() && conn.server_info().supports_feature(Extension::EightBitMime) {
        options.push(MailParameter::Body(MailBodyParameter::EightBitMime));
    }
    if size.is_some() {
        options.push(MailParameter::Size(body.len()));
    }
    let before = async {
        tokio::time::timeout(limits.step, conn.command(Mail::new(Some(from), options)))
            .await
            .map_err(|_| stalled(Step::Envelope))?
            .map_err(|e| classify(host, Step::Envelope, e))?;
        for to in recipients {
            tokio::time::timeout(limits.step, conn.command(Rcpt::new(to, Vec::new())))
                .await
                .map_err(|_| stalled(Step::Envelope))?
                .map_err(|e| classify(host, Step::Envelope, e))?;
        }
        tokio::time::timeout(limits.step, conn.command(Data))
            .await
            .map_err(|_| stalled(Step::Envelope))?
            .map_err(|e| classify(host, Step::Envelope, e))
    }
    .await;
    match before {
        Err(e) => {
            abort(&mut conn, limits.step).await;
            return Err(e);
        }
        // Anything but "go on" (354) to DATA breaks the exchange: the text
        // would be read as commands. Nothing was handed over yet.
        Ok(answer) if !answer.has_code(354) => {
            abort(&mut conn, limits.step).await;
            return Err(SendError::Protocol(format!(
                "DATA answered with {} instead of 354",
                answer.code()
            )));
        }
        Ok(_) => {}
    }
    // From here on the server may have the message.
    let answer = tokio::time::timeout(limits.transfer(body.len()), conn.message(&body)).await;
    match answer {
        Ok(Ok(_)) => {
            tokio::time::timeout(limits.step, conn.quit()).await.ok();
            Ok(())
        }
        Ok(Err(e)) => {
            abort(&mut conn, limits.step).await;
            Err(classify(host, Step::Message, e))
        }
        Err(_) => Err(stalled(Step::Message)),
    }
}

/// A secure stream lettre can drive. The TLS is ours, as for IMAP, so a
/// certificate the person trusted for this server works here too, and a
/// refused one says why.
#[derive(Debug)]
struct Stream<S> {
    inner: S,
    /// Bytes to read before the stream's own: after STARTTLS the server
    /// sends no new greeting, but lettre reads one first.
    greeting: Vec<u8>,
}

impl<S: AsyncRead + Unpin> AsyncRead for Stream<S> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if !self.greeting.is_empty() {
            let n = self.greeting.len().min(buf.remaining());
            let rest = self.greeting.split_off(n);
            buf.put_slice(&self.greeting);
            self.greeting = rest;
            return std::task::Poll::Ready(Ok(()));
        }
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Stream<S> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

impl<S> AsyncTokioStream for Stream<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + Sync + fmt::Debug,
{
    fn peer_addr(&self) -> std::io::Result<std::net::SocketAddr> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

fn unreachable(host: &str, detail: impl fmt::Display) -> SendError {
    SendError::Connect {
        host: host.to_owned(),
        detail: detail.to_string(),
    }
}

/// Connects, greets and, but on local test servers, encrypts.
async fn connect(cfg: &SmtpConfig) -> Result<AsyncSmtpConnection> {
    let mut tcp = TcpStream::connect((cfg.host.as_str(), cfg.port))
        .await
        .map_err(|e| unreachable(&cfg.host, e))?;
    tcp.set_nodelay(true).ok();
    let hello = ClientId::default();
    let wrap = |e: crate::tls::Failure| match e {
        crate::tls::Failure::Certificate(r) => SendError::Certificate(r),
        crate::tls::Failure::Stalled => unreachable(&cfg.host, crate::tls::Failure::Stalled),
        // Waiting won't make the connection secure: shown, as lettre's were.
        crate::tls::Failure::Other(detail) => SendError::Tls {
            host: cfg.host.clone(),
            detail,
        },
    };
    let stream: Box<dyn AsyncTokioStream> = match cfg.security {
        Security::None => Box::new(Stream {
            inner: tcp,
            greeting: Vec::new(),
        }),
        Security::Tls => Box::new(Stream {
            inner: crate::tls::connect(&cfg.host, &cfg.login.pins, tcp)
                .await
                .map_err(wrap)?,
            greeting: Vec::new(),
        }),
        Security::StartTls => {
            // The plain part by hand, then TLS of our own (RFC 3207).
            expect(&mut tcp, &cfg.host, None, "220").await?;
            let ehlo = expect(&mut tcp, &cfg.host, Some(&format!("EHLO {hello}")), "250").await?;
            if !ehlo.lines().any(|l| {
                l.get(4..)
                    .is_some_and(|w| w.trim().eq_ignore_ascii_case("STARTTLS"))
            }) {
                // Never a password in the clear.
                return Err(SendError::Tls {
                    host: cfg.host.clone(),
                    detail: "the server does not offer STARTTLS".into(),
                });
            }
            expect(&mut tcp, &cfg.host, Some("STARTTLS"), "220").await?;
            Box::new(Stream {
                inner: crate::tls::connect(&cfg.host, &cfg.login.pins, tcp)
                    .await
                    .map_err(wrap)?,
                greeting: b"220 encrypted\r\n".to_vec(),
            })
        }
    };
    AsyncSmtpConnection::connect_with_transport(stream, &hello)
        .await
        .map_err(|e| classify(&cfg.host, Step::Connect, e))
}

/// Sends `command` (if any) and reads the whole reply, which must start
/// with `code`.
async fn expect(
    tcp: &mut TcpStream,
    host: &str,
    command: Option<&str>,
    code: &str,
) -> Result<String> {
    if let Some(command) = command {
        tcp.write_all(format!("{command}\r\n").as_bytes())
            .await
            .map_err(|e| unreachable(host, e))?;
    }
    let mut reply = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        let n = tcp.read(&mut buf).await.map_err(|e| unreachable(host, e))?;
        if n == 0 {
            return Err(unreachable(host, "the server closed the connection"));
        }
        reply.extend_from_slice(&buf[..n]);
        if reply.len() > 64 * 1024 {
            return Err(unreachable(host, "the server's reply is too long"));
        }
        let text = String::from_utf8_lossy(&reply);
        // A reply ends with a line whose code is followed by a space.
        if text.ends_with("\r\n")
            && text
                .trim_end()
                .lines()
                .last()
                .is_some_and(|l| l.as_bytes().get(3) != Some(&b'-'))
        {
            return if text.starts_with(code) {
                Ok(text.into_owned())
            } else {
                Err(unreachable(host, text.trim()))
            };
        }
    }
}

/// One SMTP command line, as lettre writes its own.
struct Line<'a>(&'a str);

impl fmt::Display for Line<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}\r\n", self.0)
    }
}

/// Signs in with the password, or with an OAuth token: a refused token
/// gets one new one and one more try, never more.
async fn sign_in(conn: &mut AsyncSmtpConnection, cfg: &SmtpConfig) -> Result<()> {
    cfg.login
        .may_send_to(&cfg.host, cfg.security != Security::None)
        .map_err(|detail| SendError::Tls {
            host: cfg.host.clone(),
            detail,
        })?;
    match cfg
        .login
        .credential()
        .await
        .map_err(|e| token_error(cfg, e))?
    {
        Credential::Password(password) => conn
            .auth(
                &[LettreMechanism::Plain, LettreMechanism::Login],
                &Credentials::new(cfg.username.clone(), password.to_string()),
            )
            .await
            .map(|_| ())
            .map_err(|e| classify(&cfg.host, Step::Auth, e)),
        Credential::Token { mechanism, token } => {
            match authenticate(conn, cfg, mechanism, &token).await {
                Err(SendError::Auth) => {}
                done => return done,
            }
            let Some(renewed) = cfg.login.renew().await else {
                return Err(SendError::Auth);
            };
            match renewed.map_err(|e| token_error(cfg, e))? {
                Credential::Token { mechanism, token } => {
                    authenticate(conn, cfg, mechanism, &token).await
                }
                Credential::Password(_) => Err(SendError::Auth),
            }
        }
    }
}

fn token_error(cfg: &SmtpConfig, e: TokenError) -> SendError {
    match e {
        TokenError::Rejected(_) => SendError::Auth,
        TokenError::Offline(why) => unreachable(&cfg.host, why),
    }
}

/// `AUTH XOAUTH2` or `AUTH OAUTHBEARER` with the initial response. A
/// refused token gets an error challenge (334), answered so the server
/// ends with its 535.
async fn authenticate(
    conn: &mut AsyncSmtpConnection,
    cfg: &SmtpConfig,
    mechanism: Mechanism,
    token: &str,
) -> Result<()> {
    use base64::Engine;
    let initial = sasl_initial_base64(mechanism, &cfg.username, token, &cfg.host, cfg.port);
    let command = zeroize::Zeroizing::new(format!(
        "AUTH {} {}",
        sasl_name(mechanism),
        initial.as_str()
    ));
    let reply = conn
        .command(Line(&command))
        .await
        .map_err(|e| classify(&cfg.host, Step::Auth, e))?;
    if reply.has_code(235) {
        return Ok(());
    }
    if reply.has_code(334) {
        let abort = base64::engine::general_purpose::STANDARD.encode(sasl_abort(mechanism));
        return match conn.command(Line(&abort)).await {
            Err(e) => Err(classify(&cfg.host, Step::Auth, e)),
            Ok(_) => Err(SendError::Auth),
        };
    }
    Err(SendError::Auth)
}

/// Ends a connection that went wrong, without waiting on a server that
/// may not answer any more.
async fn abort(conn: &mut lettre::transport::smtp::client::AsyncSmtpConnection, step: Duration) {
    tokio::time::timeout(step, conn.abort()).await.ok();
}

/// The SIZE an EHLO answer advertises: None when it doesn't, Some(None)
/// when it gives no limit (or 0, "no fixed limit"), Some(Some(bytes)).
fn advertised_size<'a>(lines: impl Iterator<Item = &'a str>) -> Option<Option<usize>> {
    lines
        .filter_map(|l| {
            let mut words = l.split_whitespace();
            words
                .next()
                .filter(|w| w.eq_ignore_ascii_case("SIZE"))
                .map(|_| words.next().and_then(|n| n.parse().ok()).filter(|&n| n > 0))
        })
        .next()
}

fn megabytes(bytes: usize) -> String {
    format!("{:.1} MB", bytes as f64 / 1_000_000.0)
}

/// How long one step of a conversation with the SMTP server may take.
const SMTP_TIMEOUT: Duration = Duration::from_secs(60);

/// How far a send got when it failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Reaching the server and securing the connection.
    Connect,
    Auth,
    /// MAIL, RCPT and DATA: the server has nothing to deliver yet.
    Envelope,
    /// The message itself and the server's answer to it.
    Message,
}

fn classify(host: &str, step: Step, e: lettre::transport::smtp::Error) -> SendError {
    let detail = e.to_string();
    match e.status().map(|c| c.to_string()) {
        Some(code) if code == "535" || code == "534" || code == "530" => SendError::Auth,
        // A 4xx refusal is temporary, from greylisting to a busy server.
        Some(code) if code.starts_with('4') => SendError::Deferred(detail),
        Some(_) => SendError::Rejected(detail),
        // No answer to the message, or one that breaks the exchange: the
        // server may have taken it.
        None if step == Step::Message && e.is_response() => {
            SendError::Uncertain(format!("the server's reply was not valid SMTP: {detail}"))
        }
        None if step == Step::Message => SendError::Uncertain(detail),
        None if step == Step::Connect && (e.is_tls() || tls_failure(&e) || e.is_client()) => {
            SendError::Tls {
                host: host.to_owned(),
                detail,
            }
        }
        // A reply that breaks the exchange before the message went: not a
        // network failure to wait out, and nothing was handed over.
        None if e.is_response() => SendError::Protocol(detail),
        // The server answered, but nothing it offers fits: no way to
        // sign in that waiting would fix.
        None if step == Step::Auth && e.is_client() => SendError::Rejected(detail),
        None => SendError::Connect {
            host: host.to_owned(),
            detail,
        },
    }
}

/// Whether an error comes from TLS itself (a certificate that doesn't
/// check out, a handshake that fails) rather than from the network.
pub(crate) fn tls_failure(e: &(dyn std::error::Error + 'static)) -> bool {
    let mut next = Some(e);
    while let Some(e) = next {
        if e.downcast_ref::<tokio_rustls::rustls::Error>().is_some() {
            return true;
        }
        if let Some(io) = e.downcast_ref::<std::io::Error>() {
            if let Some(inner) = io.get_ref() {
                if tls_failure(inner) {
                    return true;
                }
            }
            // rustls reports a broken handshake as invalid data.
            if io.kind() == std::io::ErrorKind::InvalidData {
                return true;
            }
        }
        next = e.source();
    }
    false
}

/// Sends a message and files a copy in Sent.
pub async fn send_and_file(
    smtp: &SmtpConfig,
    imap: &ImapConfig,
    ready: &Ready,
) -> Result<SendReport> {
    send(smtp, ready).await?;
    Ok(SendReport {
        message_id: ready.message_id.clone(),
        filed: file_sent(smtp, imap, ready, false).await,
    })
}

/// Files the copy of a message the server took in Sent, unless the server
/// does it itself. A [retry] looks first, so a copy that went in before a
/// lost answer is not filed twice.
pub async fn file_sent(smtp: &SmtpConfig, imap: &ImapConfig, ready: &Ready, retry: bool) -> Filing {
    if smtp.files_sent_itself() {
        return Filing::Server;
    }
    let filed = async {
        let mut conn = Connection::open(imap).await?;
        let there = if retry {
            conn.sent_has(&ready.message_id).await?
        } else {
            None
        };
        let folder = match there {
            Some(folder) => folder,
            None => conn.append_sent(&ready.raw).await?,
        };
        conn.logout().await.ok();
        Ok::<_, crate::imap::ImapError>(folder)
    }
    .await;
    match filed {
        Ok(folder) => Filing::Ours(folder),
        Err(e) => Filing::Missing(e.to_string()),
    }
}

/// Whether the copy of a sent message is in Sent (see [file_sent]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Filing {
    /// Filed here, in this folder.
    Ours(String),
    /// The server files sent mail itself (Gmail, JMAP).
    Server,
    /// Not filed yet; why. The outbox keeps the message and tries again.
    Missing(String),
}

impl Filing {
    /// Whether nothing is left to do for the Sent copy.
    pub fn done(&self) -> bool {
        !matches!(self, Filing::Missing(_))
    }
}

/// Whether the server files sent mail itself, so a message it took is in
/// Sent: its Message-ID there settles a send whose answer was lost.
pub fn files_sent_itself(smtp: &SmtpConfig) -> bool {
    smtp.files_sent_itself()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft() -> Draft {
        Draft {
            from_name: "Matteo".into(),
            from_email: "matteo@example.org".into(),
            to: vec!["Luca Bianchi <luca@example.org>".into()],
            subject: "Mockups approved".into(),
            body: "Hi Luca,\r\nwe start Monday.".into(),
            ..Draft::default()
        }
    }

    #[test]
    fn an_invite_answer_carries_its_calendar_part() {
        let ics =
            "BEGIN:VCALENDAR\r\nMETHOD:REPLY\r\nBEGIN:VEVENT\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
                .to_string();
        let raw = String::from_utf8(
            build(&Draft {
                calendar: Some(ics),
                ..draft()
            })
            .unwrap()
            .formatted(),
        )
        .unwrap();
        assert!(raw.contains("multipart/alternative"));
        assert!(raw.contains("text/calendar; charset=utf-8; method=REPLY"));
        assert!(raw.contains("\r\nMETHOD:REPLY\r\n"));
        let body = crate::imap::parse_body(raw.as_bytes());
        assert!(body.text.contains("we start Monday."));
        assert!(body.calendar.unwrap().contains("METHOD:REPLY"));
    }

    #[test]
    fn builds_a_plain_text_message() {
        let raw = String::from_utf8(build(&draft()).unwrap().formatted()).unwrap();
        assert!(raw.contains("From: Matteo <matteo@example.org>"));
        assert!(raw.contains("To: \"Luca Bianchi\" <luca@example.org>"));
        assert!(raw.contains("Subject: Mockups approved"));
        assert!(raw.contains("Message-ID: <"));
        assert!(raw.contains("text/plain; charset=utf-8"));
        assert!(raw.contains("we start Monday."));
    }

    #[test]
    fn replies_carry_the_thread() {
        let mut d = draft();
        d.in_reply_to = Some("<b@x>".into());
        d.references = vec!["<a@x>".into(), "<b@x>".into()];
        let raw = String::from_utf8(build(&d).unwrap().formatted()).unwrap();
        assert!(raw.contains("In-Reply-To: <b@x>"));
        assert!(raw.contains("References: <a@x> <b@x>"));
    }

    #[test]
    fn bcc_stays_out_of_the_headers() {
        let mut d = draft();
        d.bcc = vec!["hidden@example.org".into()];
        let m = build(&d).unwrap();
        let raw = String::from_utf8(m.formatted()).unwrap();
        assert!(!raw.contains("hidden@example.org"));
        assert!(m
            .envelope()
            .to()
            .iter()
            .any(|a| a.to_string() == "hidden@example.org"));
    }

    #[test]
    fn carries_attached_files() {
        let mut d = draft();
        d.files = vec![OutgoingFile {
            name: "mockup-v3.pdf".into(),
            mime: "application/pdf".into(),
            data: b"%PDF-1.4".to_vec(),
        }];
        let raw = build(&d).unwrap().formatted();
        let body = crate::imap::parse_body(&raw);
        assert!(body.text.contains("Hi"), "{}", body.text);
        assert_eq!(body.attachments.len(), 1);
        assert_eq!(body.attachments[0].name, "mockup-v3.pdf");
        assert_eq!(body.attachments[0].mime, "application/pdf");
        assert_eq!(
            crate::imap::attachment_data(&raw, body.attachments[0].part).unwrap(),
            b"%PDF-1.4"
        );
    }

    #[test]
    fn a_message_attached_whole_goes_as_7bit_when_it_can() {
        let original = "From: Anna <anna@x.it>\r\nTo: me@x.it\r\nSubject: Plan\r\n\
                        Content-Type: text/plain; charset=utf-8\r\n\
                        Content-Transfer-Encoding: quoted-printable\r\n\r\nCaff=C3=A8 after.\r\n";
        let mut d = draft();
        d.files = vec![OutgoingFile {
            name: "Plan.eml".into(),
            mime: "message/rfc822".into(),
            data: original.as_bytes().to_vec(),
        }];
        let raw = build(&d).unwrap().formatted();
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("Content-Type: message/rfc822"), "{text}");
        assert!(text.contains("Content-Transfer-Encoding: 7bit"), "{text}");
        assert!(text.contains("Caff=C3=A8 after."), "{text}");
        let m = mail_parser::MessageParser::default().parse(&raw).unwrap();
        let inner = m.attachments().next().unwrap().nested().unwrap();
        assert_eq!(inner.subject(), Some("Plan"));
        assert_eq!(inner.body_text(0).unwrap().trim_end(), "Caffè after.");

        // 8-bit text inside: base64, which needs nothing of the server.
        d.files[0].data = "Subject: Caffè\r\n\r\nè pronto\r\n".as_bytes().to_vec();
        let raw = build(&d).unwrap().formatted();
        assert!(raw.is_ascii());
        let m = mail_parser::MessageParser::default().parse(&raw).unwrap();
        let inner = m.attachments().next().unwrap().nested().unwrap();
        assert_eq!(inner.subject(), Some("Caffè"));
    }

    #[test]
    fn a_signature_adds_an_html_version() {
        let mut d = draft();
        d.body = "Thanks!\n\nOn Oct 12, Luca wrote:\n> Here they are\n>\n> Luca".into();
        d.signature = Some(Signature {
            name: "Matteo Neri".into(),
            company: "Studio Lumen".into(),
            website: "studiolumen.it".into(),
            ..Default::default()
        });
        let raw = build(&d).unwrap().formatted();
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("multipart/alternative"));
        let parsed = mail_parser::MessageParser::default().parse(&raw).unwrap();
        let plain = parsed.body_text(0).unwrap().replace("\r\n", "\n");
        assert!(
            plain.contains("Thanks!\n\n-- \nMatteo Neri\nStudio Lumen\nstudiolumen.it\n\nOn Oct 12, Luca wrote:\n> Here they are"),
            "{plain}"
        );
        let html = parsed.body_html(0).unwrap();
        let sig_at = html.find("piuma-signature").unwrap();
        assert!(html.find("Thanks!").unwrap() < sig_at);
        assert!(html.find("Here they are").unwrap() > sig_at);
        assert!(!html.contains("cid:"));
    }

    #[test]
    fn formatting_adds_an_html_version() {
        let mut d = draft();
        d.body =
            "Friday works:\n• the terrace\n│ as you said\n\nOn Oct 12, Giulia wrote:\n> Dinner?"
                .into();
        d.marks = vec![Mark {
            kind: rich::MarkKind::Bold,
            start: 0,
            end: 6,
        }];
        let raw = build(&d).unwrap().formatted();
        let parsed = mail_parser::MessageParser::default().parse(&raw).unwrap();
        let plain = parsed.body_text(0).unwrap().replace("\r\n", "\n");
        assert_eq!(
            plain,
            "Friday works:\n• the terrace\n> as you said\n\nOn Oct 12, Giulia wrote:\n> Dinner?"
        );
        let html = parsed.body_html(0).unwrap();
        assert!(html.contains("<b>Friday</b> works:"), "{html}");
        assert!(html.contains("<li>the terrace</li>"), "{html}");
        assert!(html.contains("as you said</blockquote>"), "{html}");
        assert!(html.contains("Dinner?"), "{html}");
        // Sent mail doesn't carry the draft's marks.
        assert!(!String::from_utf8_lossy(&raw).contains(rich::HEADER));
    }

    #[test]
    fn a_draft_keeps_its_formatting() {
        let mut d = draft();
        d.body = "Friday works\n│ as you said".into();
        d.marks = vec![Mark {
            kind: rich::MarkKind::Link("https://trattoria.it/menu".into()),
            start: 0,
            end: 6,
        }];
        let raw = build_unsent(&d).unwrap().formatted();
        let back = crate::imap::parse_draft(&raw);
        assert_eq!(
            back.body.replace("\r\n", "\n"),
            "Friday works\n│ as you said"
        );
        assert_eq!(back.marks, d.marks);
    }

    fn sent_text(d: &Draft) -> (String, Option<String>) {
        let raw = build(d).unwrap().formatted();
        let parsed = mail_parser::MessageParser::default().parse(&raw).unwrap();
        let plain = parsed.body_text(0).unwrap().replace("\r\n", "\n");
        let html = String::from_utf8_lossy(&raw)
            .contains("text/html")
            .then(|| parsed.body_html(0).unwrap().into_owned());
        (plain, html)
    }

    #[test]
    fn right_to_left_plain_text_keeps_every_line_so() {
        let mut d = draft();
        d.body = "שלום לוקה,\n10:00 מתאים?\n10:30\nZoom מחר\n\nמתי כתב:\n> Monday works".into();
        let (plain, html) = sent_text(&d);
        assert_eq!(html, None);
        assert_eq!(
            plain,
            "שלום לוקה,\n10:00 מתאים?\n\u{200F}10:30\n\u{200F}Zoom מחר\n\nמתי כתב:\n> Monday works"
        );
    }

    #[test]
    fn left_to_right_mail_goes_as_written() {
        let mut d = draft();
        d.body = "Hi Luca,\nשלום at 10:00\n\n42".into();
        let (plain, _) = sent_text(&d);
        assert_eq!(plain, "Hi Luca,\nשלום at 10:00\n\n42");
        d.marks = vec![Mark {
            kind: rich::MarkKind::Bold,
            start: 0,
            end: 2,
        }];
        let (_, html) = sent_text(&d);
        assert!(html.unwrap().starts_with("<div dir=\"ltr\""));
    }

    #[test]
    fn right_to_left_html_says_so() {
        let mut d = draft();
        d.body = "مرحبا Luca,\n3 ملفات\nPDF ملف\n\nOn Oct 12, Luca wrote:\n> Here they are".into();
        d.marks = vec![Mark {
            kind: rich::MarkKind::Bold,
            start: 0,
            end: 5,
        }];
        d.signature = Some(Signature {
            name: "Matteo Neri".into(),
            ..Default::default()
        });
        let (plain, html) = sent_text(&d);
        let html = html.unwrap();
        assert!(html.starts_with("<div dir=\"rtl\""), "{html}");
        assert!(html.contains("<b>مرحبا</b>"), "{html}");
        // The signature and the quote read by their own text.
        let sig = html
            .find("<div dir=\"auto\"><div class=\"piuma-signature\"")
            .unwrap();
        let quote = html
            .find("<div dir=\"auto\" style=\"margin-top:18px\">")
            .unwrap();
        assert!(sig < quote && html[quote..].contains("Here they are"));
        assert!(
            plain.starts_with(
                "مرحبا Luca,\n3 ملفات\n\u{200F}PDF ملف\n\n-- \nMatteo Neri\n\nOn Oct 12"
            ),
            "{plain:?}"
        );
        assert!(plain.ends_with("\n> Here they are"), "{plain:?}");
    }

    #[test]
    fn no_letter_lets_the_reader_decide() {
        let mut d = draft();
        d.body = "👍 12:30".into();
        d.signature = Some(Signature {
            name: "Matteo".into(),
            ..Default::default()
        });
        let (plain, html) = sent_text(&d);
        assert!(html.unwrap().starts_with("<div dir=\"auto\""));
        assert!(!plain.contains('\u{200F}'));
    }

    #[test]
    fn right_to_left_flowed_text_is_marked_too() {
        let mut d = draft();
        d.plain_text = true;
        d.body = "שלום\n2\nPDF קובץ".into();
        let raw = String::from_utf8(build(&d).unwrap().formatted()).unwrap();
        assert!(raw.contains("format=flowed"));
        let (plain, _) = sent_text(&d);
        assert_eq!(plain, "שלום\n\u{200F}2\n\u{200F}PDF קובץ");
    }

    #[test]
    fn a_typed_signature_separator_survives_flowed_text() {
        let mut d = draft();
        d.plain_text = true;
        d.body = "שלום\n\n-- \nMatteo".into();
        let raw = String::from_utf8(build(&d).unwrap().formatted()).unwrap();
        assert!(raw.contains("format=flowed"));
        let (plain, _) = sent_text(&d);
        assert_eq!(plain, "שלום\n\n-- \nMatteo");
    }

    #[test]
    fn a_kept_draft_gains_no_marks() {
        let mut d = draft();
        d.body = "שלום\nPDF קובץ".into();
        let raw = build_unsent(&d).unwrap().formatted();
        let back = crate::imap::parse_draft(&raw);
        assert_eq!(back.body.replace("\r\n", "\n"), "שלום\nPDF קובץ");
        d.plain_text = true;
        let raw = build_unsent(&d).unwrap().formatted();
        let back = crate::imap::parse_draft(&raw);
        assert_eq!(back.body.replace("\r\n", "\n"), "שלום\nPDF קובץ");
    }

    #[test]
    fn plain_mail_stays_plain() {
        let mut d = draft();
        d.body = "1. eight\n2. half past".into();
        let raw = String::from_utf8(build(&d).unwrap().formatted()).unwrap();
        assert!(!raw.contains("text/html"));
    }

    #[test]
    fn a_logo_travels_inside_the_message() {
        let mut d = draft();
        d.files = vec![OutgoingFile {
            name: "notes.txt".into(),
            mime: "text/plain".into(),
            data: b"notes".to_vec(),
        }];
        d.signature = Some(Signature {
            name: "Matteo Neri".into(),
            template: signature::Template::Logo,
            logo: Some(signature::Logo {
                mime: "image/png".into(),
                data: vec![0x89, b'P', b'N', b'G'],
            }),
            ..Default::default()
        });
        let raw = build(&d).unwrap().formatted();
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("multipart/related"));
        assert!(text.contains(&format!("Content-ID: <{LOGO_CID}>")));
        let parsed = mail_parser::MessageParser::default().parse(&raw).unwrap();
        assert!(parsed
            .body_html(0)
            .unwrap()
            .contains(&format!("cid:{LOGO_CID}")));
        // The logo is not listed as an attachment; the file still is.
        let body = crate::imap::parse_body(&raw);
        assert_eq!(body.attachments.len(), 1, "{:?}", body.attachments);
        assert_eq!(body.attachments[0].name, "notes.txt");
    }

    #[test]
    fn a_late_message_is_dated_when_it_goes() {
        let mut d = draft();
        d.date = Some(1_700_000_000);
        let built = ready(&d).unwrap();
        let later = redate(&built.raw, 1_800_000_000);
        // A redirected message keeps its Date; its Resent-Date moves.
        let resent =
            crate::envelope::resend(&built.raw, "me@x.it", &["b@x.it".into()], 0, "<r@x.it>");
        let moved = String::from_utf8(redate(&resent, 1_800_000_000)).unwrap();
        assert!(!moved.contains("Resent-Date: Thu, 1 Jan 1970"), "{moved}");
        assert!(moved.contains("Resent-Date: "), "{moved}");
        let date = |t: &str| {
            t.lines()
                .find(|l| l.starts_with("Date: "))
                .map(str::to_owned)
        };
        assert_eq!(date(&moved), date(&String::from_utf8_lossy(&built.raw)));
        let parsed = mail_parser::MessageParser::default().parse(&later).unwrap();
        assert_eq!(parsed.date().unwrap().to_timestamp(), 1_800_000_000);
        let text = String::from_utf8(later.clone()).unwrap();
        assert_eq!(text.matches("Date:").count(), 1, "{text}");
        assert!(text.contains(&built.message_id));
    }

    #[test]
    fn the_advertised_size_is_read_from_ehlo() {
        let read = |lines: &[&str]| advertised_size(lines.iter().copied());
        assert_eq!(
            read(&["8BITMIME", "SIZE 35882577", "AUTH PLAIN"]),
            Some(Some(35_882_577))
        );
        assert_eq!(read(&["size 0"]), Some(None));
        assert_eq!(read(&["SIZE"]), Some(None));
        assert_eq!(read(&["8BITMIME", "AUTH PLAIN"]), None);
    }

    #[test]
    fn a_large_message_gets_time_to_upload() {
        let limits = Limits::default();
        assert_eq!(limits.transfer(0), Duration::from_secs(60));
        // 25 MB at the slowest rate still taken for moving.
        assert!(limits.transfer(25_000_000) > Duration::from_secs(25 * 60));
    }

    #[test]
    fn a_kept_tls_refusal_is_told_apart() {
        let tls = SendError::Tls {
            host: "smtp.example.org".into(),
            detail: "invalid peer certificate".into(),
        };
        assert!(insecure_reason(&tls.to_string()));
        assert!(!insecure_reason(
            &SendError::Rejected("550 no".into()).to_string()
        ));
    }

    #[test]
    fn a_name_is_never_read_as_an_address() {
        // A display name from received mail that looks like an address,
        // with a line break: it stays a name, on one line, and the mail
        // goes only to the address in the last angle brackets.
        let mut d = draft();
        d.from_name = "Matteo\r\nBcc: x@example.net".into();
        d.to = vec!["Luca <evil@example.net>\r\n <luca@example.org>".into()];
        let m = build(&d).unwrap();
        let recipients: Vec<_> = m.envelope().to().iter().map(ToString::to_string).collect();
        assert_eq!(recipients, ["luca@example.org"]);
        let raw = String::from_utf8(m.formatted()).unwrap();
        let head = raw.split("\r\n\r\n").next().unwrap();
        assert!(!head.lines().any(|l| l.starts_with("Bcc:")), "{head}");
        let parsed = mail_parser::MessageParser::default()
            .parse(raw.as_bytes())
            .unwrap();
        let from = parsed.from().unwrap().first().unwrap();
        assert_eq!(from.name(), Some("Matteo Bcc: x@example.net"));
        let to = parsed.to().unwrap().first().unwrap();
        assert_eq!(to.address(), Some("luca@example.org"));
        assert_eq!(to.name(), Some("Luca <evil@example.net>"));
    }

    #[test]
    fn quoted_names_and_local_parts_stay_as_written() {
        let m = parse("\"Bianchi, Luca\" <luca@example.org>").unwrap();
        assert_eq!(m.name.as_deref(), Some("Bianchi, Luca"));
        assert_eq!(m.email.to_string(), "luca@example.org");
        for text in ["\"d \"@example.org", "D <\"d \"@example.org>"] {
            assert_eq!(parse(text).unwrap().email.to_string(), "\"d \"@example.org");
        }
        assert_eq!(
            parse("luca@example.org").unwrap().email.to_string(),
            "luca@example.org"
        );
        assert!(parse("Luca <not an address>").is_err());
    }

    #[test]
    fn line_endings_become_crlf() {
        assert_eq!(
            &*crlf_line_endings(b"a\nb\rc\r\nd\n\r\n.\n"),
            b"a\r\nb\r\nc\r\nd\r\n\r\n.\r\n"
        );
        assert!(matches!(
            crlf_line_endings(b"a\r\nb\r\n"),
            std::borrow::Cow::Borrowed(_)
        ));
        assert_eq!(lf_line_endings("a\r\nb\rc\nd"), "a\nb\nc\nd");
    }

    #[test]
    fn rejects_bad_drafts() {
        let mut d = draft();
        d.to = vec!["not an address".into()];
        assert!(matches!(build(&d), Err(SendError::Address(a)) if a == "not an address"));
        d.to.clear();
        assert!(matches!(build(&d), Err(SendError::NoRecipients)));
    }
}
