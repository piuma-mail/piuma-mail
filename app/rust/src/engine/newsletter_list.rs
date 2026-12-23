//! Newsletters: their list, their covers, unsubscribing.

use piuma_core::{newsletter, reading, AccountId};

use super::connections::{bulk_reader, engine, store};
use super::mail_lists::inbox_row;
use super::preferences::{switch, BLOCK_IMAGES};
use super::sending::send_message;
use crate::api::engine::{
    EngineError, ErrorKind, InboxRow, MailFolder, NewsletterRow, OutgoingMessage, Unsubscribe,
    UnsubscribeKind,
};

pub(crate) fn newsletters_page(
    account: Option<i64>,
    offset: u32,
    limit: u32,
) -> Result<Vec<NewsletterRow>, EngineError> {
    let store = store()?;
    Ok(store
        .newsletters_page(account.map(AccountId), offset, limit)?
        .into_iter()
        .map(|(m, minutes)| NewsletterRow {
            row: InboxRow {
                folder: Some(MailFolder::Newsletters),
                ..inbox_row(&store, m)
            },
            minutes,
        })
        .collect())
}

pub(crate) async fn newsletter_cover(
    account_id: i64,
    mailbox: String,
    uid: u32,
) -> Result<Option<String>, EngineError> {
    let id = AccountId(account_id);
    let store = bulk_reader()?;
    let Some(message) = store.message(id, &mailbox, uid)? else {
        return Ok(None);
    };
    let allowed = !switch(&store, BLOCK_IMAGES)?
        || (!message.from_email.is_empty() && store.is_trusted(&message.from_email)?);
    if !allowed {
        return Ok(None);
    }
    let Some(html) = store.full_body(id, &mailbox, uid)?.and_then(|b| b.html) else {
        return Ok(None);
    };
    Ok(reading::cover(&html))
}

/// The list info of a message, with one-click left on only where a DKIM
/// signature of the From domain covers its list headers (RFC 8058 section
/// 4; a DMARC pass alone may rest on SPF or on a signature that leaves
/// them out), as `newsletter::one_click_allowed` says.
fn checked_list(
    store: &piuma_core::store::Store,
    account: AccountId,
    mailbox: &str,
    uid: u32,
) -> Result<piuma_core::model::ListInfo, EngineError> {
    let mut list = store.list_info(account, mailbox, uid)?;
    let (_, list_signed) = store.sender_proofs(account, mailbox, uid)?;
    list.one_click = newsletter::one_click_allowed(&list, list_signed);
    Ok(list)
}

pub(crate) fn unsubscribe_info(
    account_id: i64,
    mailbox: String,
    uid: u32,
) -> Result<Unsubscribe, EngineError> {
    let list = checked_list(&*store()?, AccountId(account_id), &mailbox, uid)?;
    let link = list.unsubscribe;
    let plain = |kind, address| Unsubscribe {
        kind,
        address,
        subject: String::new(),
        body: String::new(),
    };
    Ok(if list.one_click {
        plain(UnsubscribeKind::OneClick, link)
    } else if let Some(mail) = newsletter::mailto(&link) {
        Unsubscribe {
            kind: UnsubscribeKind::Mail,
            address: mail.to,
            subject: mail.subject,
            body: mail.body,
        }
    } else if link.is_empty() {
        plain(UnsubscribeKind::None, link)
    } else {
        plain(UnsubscribeKind::Page, link)
    })
}

pub(crate) async fn unsubscribe(
    account_id: i64,
    mailbox: String,
    uid: u32,
) -> Result<(), EngineError> {
    let list = checked_list(&*store()?, AccountId(account_id), &mailbox, uid)?;
    if list.one_click {
        let link = list.unsubscribe.clone();
        return engine()?
            .runtime
            .spawn(async move { newsletter::one_click(&link).await })
            .await
            .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
            .map_err(|e| EngineError::new(ErrorKind::Unreachable, e.to_string()));
    }
    let Some(mail) = newsletter::mailto(&list.unsubscribe) else {
        return Err(EngineError::new(ErrorKind::Other, "no way to unsubscribe"));
    };
    send_message(OutgoingMessage {
        account_id,
        from_email: None,
        files: vec![],
        to: vec![mail.to],
        cc: vec![],
        bcc: vec![],
        subject: mail.subject,
        body: mail.body,
        in_reply_to: None,
        references: vec![],
        signature_id: None,
        signature_picked: false,
        remind_at: None,
        marks: vec![],
        images: vec![],
        plain_text: false,
        read_receipt: false,
        high_priority: false,
        draft: None,
    })
    .await?;
    Ok(())
}
