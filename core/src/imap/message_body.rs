//! Turning a raw message into what the reader and the composer show.

use mail_parser::MessageParser;

use crate::store::{Body, InlineImage};

use super::attachments::attachments;
use super::preview_line::first_html;
use super::summary::reply_info;

/// Text and HTML of a whole message. When the readers trip on it, what a
/// plain reading gives is kept instead, so the message counts as read and
/// is never fetched and parsed again in a loop.
pub fn parse_body(raw: &[u8]) -> Body {
    crate::guard::shielded("message body", || plain_body(raw), || parse_body_whole(raw))
}

/// The text part alone, as the parser gives it: the fallback of a body
/// the readers couldn't handle.
pub(super) fn plain_body(raw: &[u8]) -> Body {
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
pub(super) fn calendar(m: &mail_parser::Message) -> Option<String> {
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
