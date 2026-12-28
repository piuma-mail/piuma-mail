//! Pictures fetched for the app: a remote image, a sender's picture.

use std::sync::Mutex;

use piuma_core::{images, AccountId};

use super::connections::{engine, reader, store};
use super::now_secs;
use super::preferences::{switch, SENDER_PICTURES, WEBSITE_ICONS};
use crate::api::engine::{EngineError, ErrorKind};

/// What the remote images of each message may still download, the
/// reading view's ([`fetch_image`]) and the original's together.
pub(super) static IMAGE_BUDGETS: images::Budgets = images::Budgets::new();

/// The [`IMAGE_BUDGETS`] entry of images [`fetch_image`] is given no
/// message for: no message key ([`image_budget_key`], "file:…") looks like it.
const UNNAMED_IMAGES: &str = "(no message)";

/// The message a [`IMAGE_BUDGETS`] entry is for, as the app names it in
/// [`fetch_image`] too: "account/mailbox/uid".
pub(super) fn image_budget_key(account_id: i64, mailbox: &str, uid: u32) -> String {
    format!("{account_id}/{mailbox}/{uid}")
}

pub(crate) async fn fetch_image(
    url: String,
    message: Option<String>,
) -> Result<Vec<u8>, EngineError> {
    let budget = IMAGE_BUDGETS.of(message.as_deref().unwrap_or(UNNAMED_IMAGES));
    engine()?
        .runtime
        .spawn(async move { images::fetch_within(&url, &budget).await })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
        .map_err(|e| EngineError::new(ErrorKind::Unreachable, e.to_string()))
}

/// Domains being looked up now, so a list of rows asks once.
static PICTURES_LOOKING: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// A few lookups at a time, so a full inbox doesn't flood the network.
static PICTURES_AT_ONCE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);

pub(crate) async fn sender_picture(
    email: String,
    account_id: Option<i64>,
    mailbox: Option<String>,
    uid: Option<u32>,
    opened: bool,
) -> Result<Option<Vec<u8>>, EngineError> {
    use piuma_core::pictures::{self, Kind};
    // A photo in one of the person's address books comes first.
    {
        let store = reader()?;
        if !switch(&store, SENDER_PICTURES)? {
            return Ok(None);
        }
        if let Some(photo) = store.contact_photo(&email)? {
            return Ok(Some(photo));
        }
    }
    let Some(domain) = pictures::domain_for(&email) else {
        return Ok(None);
    };
    let fresh = |kept: &Option<(pictures::Picture, i64)>| {
        let now = now_secs();
        kept.as_ref().is_some_and(|(p, at)| {
            let keep = if p.kind == Kind::None {
                pictures::RETRY_SECS
            } else {
                pictures::KEEP_SECS
            };
            now - at < keep
        })
    };
    let logo_key = pictures::logo_key(&domain);
    let (icons, look_for_logo) = {
        let store = store()?;
        if !switch(&store, SENDER_PICTURES)? {
            return Ok(None);
        }
        let icons = switch(&store, WEBSITE_ICONS)?;
        let proven = match (account_id, mailbox.as_deref(), uid) {
            (Some(a), Some(m), Some(u)) => store.logo_allowed(AccountId(a), m, u, opened)?,
            _ => false,
        };
        let mut look_for_logo = false;
        if proven {
            let kept = store.sender_picture(&logo_key)?;
            if fresh(&kept) {
                if let Some((p, _)) = &kept {
                    if p.kind == Kind::Logo {
                        return Ok(Some(p.png.clone()));
                    }
                }
            } else if opened {
                look_for_logo = true;
            }
        }
        if !look_for_logo {
            let kept = store.sender_picture(&domain)?;
            // Only icons are kept under the domain itself.
            let shown =
                |p: &pictures::Picture| (p.kind == Kind::Icon && icons).then(|| p.png.clone());
            if fresh(&kept) || !icons {
                return Ok(kept.as_ref().and_then(|(p, _)| shown(p)));
            }
        }
        (icons, look_for_logo)
    };
    let key = if look_for_logo {
        logo_key
    } else {
        domain.clone()
    };
    {
        let mut looking = PICTURES_LOOKING.lock().unwrap_or_else(|e| e.into_inner());
        if looking.contains(&key) {
            return Ok(None);
        }
        looking.push(key.clone());
    }
    let looked = {
        let domain = domain.clone();
        engine()?
            .runtime
            .spawn(async move {
                let _turn = PICTURES_AT_ONCE.acquire().await;
                if look_for_logo {
                    pictures::look_up_logo(&domain).await
                } else {
                    pictures::look_up_icon(&domain, icons).await
                }
            })
            .await
    };
    PICTURES_LOOKING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|d| d != &key);
    let picture = looked.map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?;
    store()?.set_sender_picture(&key, &picture, now_secs())?;
    Ok(match picture.kind {
        Kind::None => None,
        _ => Some(picture.png),
    })
}
