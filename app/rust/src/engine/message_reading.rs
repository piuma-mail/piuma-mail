//! Reading one message: its text, the original, its files and its warnings.

use piuma_core::remote::{Remote, RemoteError};
use piuma_core::{files, invite, original, reading, AccountId, Body, PrivacyCounts};

use super::connections::{bulk_reader, engine, reader, store};
use super::invitations::invite_info;
use super::now_secs;
use super::preferences::{privacy_settings, switch, VERIFIED_SENDER};
use super::sender_pictures::{image_budget_key, IMAGE_BUDGETS};
use crate::api::engine::{
    AttachmentInfo, BlockKind, BodyBlock, BodyImage, EngineError, ErrorKind, FileRisk,
    OriginalMessage, ReadableMessage, SenderWarning, SenderWarningKind, StoppedTracker,
    SuspiciousLink, TextSpan, TrackerKind,
};

pub(crate) async fn message_body(
    account_id: i64,
    mailbox: String,
    uid: u32,
) -> Result<String, EngineError> {
    let id = AccountId(account_id);
    if let Some(text) = store()?.body(id, &mailbox, uid)? {
        return Ok(text);
    }
    Ok(full_body(id, mailbox, uid).await?.text)
}

/// Text and HTML, from the cache or the server.
pub(super) async fn full_body(
    id: AccountId,
    mailbox: String,
    uid: u32,
) -> Result<Body, EngineError> {
    let engine = engine()?;
    if let Some(body) = store()?.full_body(id, &mailbox, uid)? {
        return Ok(body);
    }
    let account = store()?
        .account(id)?
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "unknown account"))?;
    let password = crate::login::load(id)?;
    let store = engine.store.clone();
    engine
        .runtime
        .spawn(async move {
            let mut conn = Remote::open(&account, &password).await?;
            let body = conn.full_body(&store, id, &mailbox, uid).await?;
            conn.close().await;
            Ok::<_, RemoteError>(body)
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
        .map_err(EngineError::from)
}

impl From<files::FileRisk> for FileRisk {
    fn from(r: files::FileRisk) -> Self {
        match r {
            files::FileRisk::Program => FileRisk::Program,
            files::FileRisk::Disguised => FileRisk::Disguised,
            files::FileRisk::Macros => FileRisk::Macros,
            files::FileRisk::Locked => FileRisk::Locked,
            files::FileRisk::Web => FileRisk::Web,
        }
    }
}

/// Why a file deserves a word before it opens, from its name.
pub(crate) fn file_risk(name: &str) -> Option<FileRisk> {
    files::file_risk(name).map(Into::into)
}

pub(crate) async fn message_original(
    account_id: i64,
    mailbox: String,
    uid: u32,
    load_images: bool,
) -> Result<OriginalMessage, EngineError> {
    let id = AccountId(account_id);
    let body = full_body(id, mailbox.clone(), uid).await?;
    let Some(html) = body.html.filter(|h| !h.trim().is_empty()) else {
        return Err(EngineError::new(ErrorKind::Other, "no HTML to show"));
    };
    let settings = privacy_settings()?;
    let options = reading::Options {
        stop_pixels: settings.stop_pixels,
        clean_links: settings.clean_links,
        warn_links: settings.warn_links,
    };
    let mut made = original::original(&html, options, &original::Loaded::new());
    let remote = if load_images {
        std::mem::take(&mut made.remote)
    } else {
        Vec::new()
    };
    if !made.inline.is_empty() || !remote.is_empty() {
        let mut loaded = original::Loaded::new();
        // The pictures inside the message first. The store is held for one
        // read at a time, never while images are fetched or the document
        // is written.
        for cid in std::mem::take(&mut made.inline) {
            let bytes = store()?.inline_image(id, &mailbox, uid, &cid);
            if let Ok(Some(bytes)) = bytes {
                loaded.add_inline(cid, &bytes);
            }
        }
        if !remote.is_empty() && loaded.left() > 0 {
            // Together within the reading view's per-message limit too:
            // past it, the rest stay placeholders.
            let budget = IMAGE_BUDGETS.of(&image_budget_key(account_id, &mailbox, uid));
            loaded = engine()?
                .runtime
                .spawn(original::load_remote_within(remote, loaded, budget))
                .await
                .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?;
        }
        made = original::original(&html, options, &loaded);
    }
    Ok(OriginalMessage {
        html: made.html,
        suspicious: made
            .suspicious
            .into_iter()
            .map(|(link, shown)| SuspiciousLink { link, shown })
            .collect(),
    })
}

pub(crate) fn sender_verified(
    account_id: i64,
    mailbox: String,
    uid: u32,
) -> Result<bool, EngineError> {
    let store = reader()?;
    Ok(switch(&store, VERIFIED_SENDER)?
        && store.sender_verified(AccountId(account_id), &mailbox, uid)?)
}

pub(crate) fn sender_warning(
    account_id: i64,
    mailbox: String,
    uid: u32,
) -> Result<Option<SenderWarning>, EngineError> {
    use piuma_core::store::WarningKind;
    let store = bulk_reader()?;
    Ok(store
        .sender_warning(AccountId(account_id), &mailbox, uid)?
        .map(|w| {
            let (kind, like, like_count, brand) = match w.kind {
                WarningKind::LooksLike { like, count } => {
                    (SenderWarningKind::LooksLike, Some(like), count, None)
                }
                WarningKind::Brand { brand } => (SenderWarningKind::Brand, None, 0, Some(brand)),
                WarningKind::DmarcFailed => (SenderWarningKind::DmarcFailed, None, 0, None),
            };
            SenderWarning {
                kind,
                domain: w.domain,
                like,
                like_count,
                brand,
                dmarc_failed: w.dmarc_failed,
                signed_by: w.signed_by,
                sent_by: w.sent_by,
            }
        }))
}

pub(crate) async fn message_readable(
    account_id: i64,
    mailbox: String,
    uid: u32,
    utc_offset_minutes: i32,
) -> Result<ReadableMessage, EngineError> {
    let id = AccountId(account_id);
    let body = full_body(id, mailbox.clone(), uid).await?;
    let settings = privacy_settings()?;
    let mut r = reading::readable_with(
        &body.text,
        body.html.as_deref(),
        reading::Options {
            stop_pixels: settings.stop_pixels,
            clean_links: settings.clean_links,
            warn_links: settings.warn_links,
        },
    );
    let store = store()?;
    // Pictures inside the message come from its cached parts; one that
    // isn't there is left out.
    r.blocks.retain_mut(|b| {
        let Some(image) = b.image.as_mut() else {
            return true;
        };
        let Some(cid) = image.cid.take() else {
            return true;
        };
        image.data = store.inline_image(id, &mailbox, uid, &cid).ok().flatten();
        image.data.is_some()
    });
    let count = |only: Option<reading::TrackerKind>| -> u32 {
        r.trackers
            .iter()
            .filter(|t| only.is_none_or(|k| t.kind == k))
            .map(|t| t.count)
            .sum()
    };
    store.log_privacy(
        id,
        &mailbox,
        uid,
        now_secs(),
        PrivacyCounts {
            trackers: count(None),
            pixels: count(Some(reading::TrackerKind::Pixel)),
            links: r.links_cleaned,
            suspicious: r.suspicious_links,
        },
    )?;
    let message = store.message(id, &mailbox, uid)?;
    let sender = message
        .as_ref()
        .map(|m| m.from_email.clone())
        .unwrap_or_default();
    let parsed = body.calendar.as_deref().and_then(invite::parse);
    let dates = match &message {
        Some(m) => crate::api::calendars::found_dates(
            &store,
            m,
            &r.blocks,
            parsed.as_ref().filter(|i| !i.all_day).map(|i| {
                i.start
                    + if i.floating {
                        0
                    } else {
                        i64::from(utc_offset_minutes) * 60
                    }
            }),
            utc_offset_minutes,
        )?,
        None => Vec::new(),
    };
    let invite = match parsed {
        Some(i) => Some(invite_info(&store, id, i)?),
        None => None,
    };
    Ok(ReadableMessage {
        language: piuma_core::language::of_readable(&r).map(str::to_owned),
        layout: body.html.as_deref().is_some_and(original::is_layout),
        invite,
        dates,
        trusted: !sender.is_empty() && store.is_trusted(&sender)?,
        block_images: settings.block_images,
        remote_images: r.remote_images,
        links_cleaned: r.links_cleaned,
        trackers: r
            .trackers
            .into_iter()
            .map(|t| StoppedTracker {
                kind: match t.kind {
                    reading::TrackerKind::Pixel => TrackerKind::Pixel,
                    reading::TrackerKind::Font => TrackerKind::Font,
                    reading::TrackerKind::Style => TrackerKind::Style,
                },
                host: t.host,
                count: t.count,
            })
            .collect(),
        blocks: r.blocks.into_iter().map(body_block).collect(),
        attachments: body
            .attachments
            .into_iter()
            .map(|a| AttachmentInfo {
                part_id: a.part,
                risk: file_risk(&a.name),
                name: a.name,
                mime: a.mime,
                size: a.size,
            })
            .collect(),
    })
}

pub(crate) async fn save_attachment(
    account_id: i64,
    mailbox: String,
    uid: u32,
    part_id: u32,
    name: String,
    folder: String,
) -> Result<String, EngineError> {
    let engine = engine()?;
    let id = AccountId(account_id);
    let account = store()?
        .account(id)?
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "unknown account"))?;
    let password = crate::login::load(id)?;
    let store = engine.store.clone();
    let data = engine
        .runtime
        .spawn(async move {
            let mut conn = Remote::open(&account, &password).await?;
            let data = conn.attachment(&store, id, &mailbox, uid, part_id).await?;
            conn.close().await;
            Ok::<_, RemoteError>(data)
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))??;
    let path = files::save_new(std::path::Path::new(&folder), &name, &data)
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?;
    Ok(path.to_string_lossy().into_owned())
}

pub(crate) fn body_block(b: reading::Block) -> BodyBlock {
    BodyBlock {
        kind: match b.kind {
            reading::BlockKind::Paragraph => BlockKind::Paragraph,
            reading::BlockKind::Heading => BlockKind::Heading,
            reading::BlockKind::ListItem => BlockKind::ListItem,
            reading::BlockKind::Image => BlockKind::Image,
            reading::BlockKind::Rule => BlockKind::Rule,
            reading::BlockKind::Code => BlockKind::Code,
        },
        level: b.level,
        quote: b.quote,
        marker: b.marker,
        spans: b
            .spans
            .into_iter()
            .map(|s| TextSpan {
                text: s.text,
                bold: s.bold,
                italic: s.italic,
                code: s.code,
                link: s.link,
                suspicious: s.suspicious,
            })
            .collect(),
        image: b.image.map(|i| BodyImage {
            url: i.url,
            data: i.data,
            alt: i.alt,
            width: i.width,
            height: i.height,
            link: i.link,
        }),
    }
}
