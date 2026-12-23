//! List rows: what the headers and the start of a message say of it.

use std::collections::HashMap;

use async_imap::imap_proto::{BodyStructure, ContentEncoding, SectionPath};
use async_imap::types::{Fetch, Flag};
use futures::TryStreamExt;
use mail_parser::MessageParser;

use crate::groups;
use crate::model::{AccountId, Flags, ListInfo, MessageSummary, ReplyInfo};
use crate::newsletter;
use crate::notify;

use super::preview_line::{first_html, preview_of, reader_preview};
use super::uid_commands::uid_set;
use super::{Result, Session};

/// Bytes of the body fetched for the preview line.
pub(super) const PREVIEW_BYTES: usize = 2048;
/// Bytes fetched again when the first ones held no words, as with HTML
/// that opens with a long style sheet.
const LONG_PREVIEW_BYTES: usize = 32 * 1024;

/// When a message's keywords say it comes back, if it is snoozed.
pub(super) fn snooze_until(f: &Fetch) -> Option<i64> {
    f.flags().find_map(|flag| match flag {
        Flag::Custom(k) => k
            .strip_prefix("$SnoozeUntil-")
            .or_else(|| k.strip_prefix("$snoozeuntil-"))
            .and_then(|t| t.parse().ok()),
        _ => None,
    })
}

/// The keywords each fetched message carries, for its labels.
pub(super) fn labels_of(fetches: &[Fetch]) -> Vec<(u32, Vec<String>)> {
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

pub(super) fn flags(f: &Fetch) -> Flags {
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

/// Whether the fetched headers say a machine sent it.
pub(super) fn is_automated(f: &Fetch) -> bool {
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
pub(super) fn summary_with(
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

/// Turns a FETCH of headers and the start of the body into a list row.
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
                newsletter::list_info(m),
            )
        }
        None => Default::default(),
    }
}

/// The start of a message, cut where the preview fetch stopped, made whole
/// again: the last partial line goes and every part still open is closed,
/// so the parser decodes its text instead of showing it raw.
pub(super) fn close_parts(mut raw: Vec<u8>) -> Vec<u8> {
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
pub(super) fn contains(raw: &[u8], marker: &[u8]) -> bool {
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
pub(super) fn boundaries(raw: &[u8]) -> Vec<String> {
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
pub(super) fn reply_info(m: &mail_parser::Message, from_email: &str) -> ReplyInfo {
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

/// Text and HTML of a whole message. Messages with only HTML get their
/// text from the safe reading of it.
/// Fetches and caches the bodies of `uids` that are at most `max_bytes`;
/// returns the ones cached.
/// The headers and the start of each message, enough to list it: a
/// longer start for those whose first bytes held no words (HTML with a
/// long style sheet, a big first part).
pub(super) async fn fetch_heads(
    session: &mut Session,
    account: AccountId,
    mailbox: &str,
    uids: &[u32],
) -> Result<(Vec<Fetch>, HashMap<u32, String>)> {
    let query = |bytes: usize| {
        format!(
            "(UID FLAGS INTERNALDATE BODYSTRUCTURE BODY.PEEK[HEADER.FIELDS (FROM REPLY-TO SUBJECT DATE MESSAGE-ID REFERENCES IN-REPLY-TO MIME-VERSION CONTENT-TYPE CONTENT-TRANSFER-ENCODING {} {} {} {} {})] BODY.PEEK[TEXT]<0.{bytes}>)",
            crate::envelope::HEADER_FIELDS,
            notify::HEADER_FIELDS,
            crate::automation::HEADER_FIELDS,
            newsletter::HEADER_FIELDS,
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
pub(super) struct HtmlPart {
    pub(super) section: String,
    pub(super) charset: Option<String>,
    pub(super) encoding: Option<&'static str>,
}

impl HtmlPart {
    /// The start of the part as text. A cut one ends on a whole line, so
    /// no encoded character is split.
    pub(super) fn decode(&self, data: &[u8], cut: bool) -> String {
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
