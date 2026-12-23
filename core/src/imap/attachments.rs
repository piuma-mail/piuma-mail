//! The files of a message: listing, naming and decoding them.

use std::borrow::Cow;
use std::collections::HashSet;

use async_imap::imap_proto::{BodyContentCommon, BodyStructure, ContentEncoding};
use mail_parser::MessageParser;

use crate::store::Attachment;

use super::preview_line::first_html;

pub(super) fn attachments(m: &mail_parser::Message, html: Option<&str>) -> Vec<Attachment> {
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
