//! A message being written, from the app's form to the engine's draft.

use piuma_core::smtp::Draft;
use piuma_core::{files, rich, smtp, Account};

use super::connections::store;
use crate::api::engine::{
    BodyMark, BodyMarkKind, EngineError, InlineImageData, MessageRef, OutgoingMessage,
};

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

pub(super) fn image_data(
    images: Vec<piuma_core::compose_image::InlineImage>,
) -> Vec<InlineImageData> {
    images
        .into_iter()
        .map(|i| InlineImageData {
            name: i.name,
            mime: i.mime,
            data: i.data,
        })
        .collect()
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

pub(super) fn body_marks(marks: Vec<rich::Mark>) -> Vec<BodyMark> {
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
pub(super) fn draft_signature_key(draft: &MessageRef) -> String {
    format!(
        "draft.signature.{}.{}.{}",
        draft.account_id, draft.mailbox, draft.uid
    )
}

/// The engine's draft for a message being written from `account`.
pub(super) fn core_draft(
    account: &Account,
    message: OutgoingMessage,
) -> Result<Draft, EngineError> {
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
