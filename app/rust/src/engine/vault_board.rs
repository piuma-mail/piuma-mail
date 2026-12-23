//! The Vault's cards, and the files people sent.

use piuma_core::remote::{Remote, RemoteError};
use piuma_core::{AccountId, Query};

use super::connections::{engine, store};
use super::mail_lists::{in_conversation, inbox_row};
use super::message_reading::file_risk;
use super::now_secs;
use crate::api::engine::{
    AttachedFile, EngineError, ErrorKind, InboxRow, ParcelStage, VaultCard, VaultKind,
};

pub(crate) fn vault_cards(account: Option<i64>) -> Result<Vec<VaultCard>, EngineError> {
    use piuma_core::vault::{Kind, Stage};
    let since = now_secs() - piuma_core::store::VAULT_SPAN;
    let store = store()?;
    Ok(store
        .vault_cards(account.map(AccountId), since)?
        .into_iter()
        .map(|(m, folder, c)| VaultCard {
            row: InboxRow {
                folder: folder.map(Into::into),
                ..inbox_row(&store, m)
            },
            kind: match c.kind {
                Kind::Shipment => VaultKind::Shipment,
                Kind::Bill => VaultKind::Bill,
                Kind::Flight => VaultKind::Flight,
                Kind::Booking => VaultKind::Booking,
                Kind::Sale => VaultKind::Sale,
                Kind::Deadline => VaultKind::Deadline,
                Kind::Voucher => VaultKind::Voucher,
                Kind::Document => VaultKind::Document,
            },
            key: c.key,
            title: c.title,
            merchant: c.merchant,
            vat_number: c.vat_number,
            day: c.day,
            time: c.time,
            carrier: c.carrier,
            tracking: c.tracking,
            track_url: c.track_url,
            stage: match c.stage {
                Stage::Ordered => ParcelStage::Ordered,
                Stage::Shipped => ParcelStage::Shipped,
                Stage::Transit => ParcelStage::Transit,
                Stage::Delivered => ParcelStage::Delivered,
            },
            last_scan: c.last_scan,
            amount: c.amount,
            currency: c.currency,
            paid: c.paid,
            number: c.number,
            origin: c.origin,
            origin_city: c.origin_city,
            destination: c.destination,
            destination_city: c.destination_city,
            arrives: c.arrives,
            seat: c.seat,
            coach: c.coach,
            code: c.code,
            party: c.party,
            status: c.status,
            address: c.address,
            travel: c.travel,
            until: c.until,
            period: c.period,
            return_days: c.return_days,
            first: c.first,
            file: c.file,
            file_name: c.file_name,
        })
        .collect())
}

/// Files kept on the Attachments board at most, newest first.
const BOARD_FILES: u32 = 2000;

pub(crate) fn attached_files(account: Option<i64>) -> Result<Vec<AttachedFile>, EngineError> {
    let store = store()?;
    Ok(store
        .files(account.map(AccountId), BOARD_FILES)?
        .into_iter()
        .map(|(m, folder, a)| AttachedFile {
            row: InboxRow {
                folder: folder.map(Into::into),
                ..inbox_row(&store, m)
            },
            part_id: a.part,
            risk: file_risk(&a.name),
            name: a.name,
            mime: a.mime,
            size: a.size,
        })
        .collect())
}

/// Files a sender's card lists under Attachments at most.
const SENDER_FILES: u32 = 200;

pub(crate) fn sender_files(email: String) -> Result<Vec<AttachedFile>, EngineError> {
    let query = Query::parse(&format!("from:{}", email.trim()));
    let store = store()?;
    store
        .search_files(&query, SENDER_FILES)?
        .into_iter()
        .filter(|(m, _)| m.from_email.eq_ignore_ascii_case(email.trim()))
        .map(|(m, a)| {
            Ok(AttachedFile {
                row: in_conversation(&store, inbox_row(&store, m))?,
                part_id: a.part,
                risk: file_risk(&a.name),
                name: a.name,
                mime: a.mime,
                size: a.size,
            })
        })
        .collect()
}

/// Files fetched for previews at a time, so a full board doesn't open a
/// connection per card at once.
static THUMBS_AT_ONCE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

pub(crate) async fn attachment_thumb(
    account_id: i64,
    mailbox: String,
    uid: u32,
    part_id: u32,
) -> Result<Option<Vec<u8>>, EngineError> {
    use piuma_core::files::{self, ThumbKind};
    let engine = engine()?;
    let id = AccountId(account_id);
    let Some(file) = store()?.attachment(id, &mailbox, uid, part_id)? else {
        return Ok(None);
    };
    let Some(kind) = ThumbKind::of(&file.name, &file.mime) else {
        return Ok(None);
    };
    if file.size > kind.max_bytes() {
        return Ok(None);
    }
    let kept = || -> Result<_, EngineError> {
        Ok(store()?.thumb(id, &mailbox, uid, (part_id, &file.name))?)
    };
    if let Some(kept) = kept()? {
        // Empty: the file was looked at and has no preview we can show.
        return Ok((!kept.is_empty()).then_some(kept));
    }
    let _turn = THUMBS_AT_ONCE
        .acquire()
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?;
    // Made while this one waited its turn.
    if let Some(kept) = kept()? {
        return Ok((!kept.is_empty()).then_some(kept));
    }
    let account = store()?
        .account(id)?
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "unknown account"))?;
    let password = crate::login::load(id)?;
    let store_ref = engine.store.clone();
    let mbox = mailbox.clone();
    let data = engine
        .runtime
        .spawn(async move {
            let mut conn = Remote::open(&account, &password).await?;
            let data = conn.attachment(&store_ref, id, &mbox, uid, part_id).await?;
            conn.close().await;
            Ok::<_, RemoteError>(data)
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))??;
    let thumb = engine
        .runtime
        .spawn_blocking(move || files::thumbnail(&data, kind))
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?;
    let store = store()?;
    // The message's files may have been listed again meanwhile, with other
    // numbers: the preview is kept only for the file it was made of.
    if store.attachment(id, &mailbox, uid, part_id)?.as_ref() == Some(&file) {
        store.set_thumb(
            id,
            &mailbox,
            uid,
            (part_id, &file.name),
            thumb.as_deref().unwrap_or_default(),
        )?;
    }
    Ok(thumb)
}
