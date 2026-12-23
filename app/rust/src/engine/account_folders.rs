//! An account's folders, and the mail in one of them.

use piuma_core::remote::{Remote, RemoteError};
use piuma_core::{imap, AccountId};

use super::account_setup::signed_in;
use super::connections::{bulk_reader, engine, store};
use super::mail_lists::{filter, inbox_row, with_files};
use crate::api::engine::{AccountFolderInfo, EngineError, ErrorKind, InboxRow};

pub(crate) fn account_folders(account_id: i64) -> Result<Vec<AccountFolderInfo>, EngineError> {
    Ok(store()?
        .account_folders(AccountId(account_id))?
        .into_iter()
        .map(|f| AccountFolderInfo {
            mailbox: f.mailbox,
            name: f.name,
            depth: f.depth,
            selectable: f.selectable,
            unread: f.unread,
            total: f.total,
            subscribed: f.subscribed,
        })
        .collect())
}

pub(crate) async fn create_folder(account_id: i64, name: String) -> Result<String, EngineError> {
    let engine = engine()?;
    let id = AccountId(account_id);
    if name.trim().is_empty() {
        return Err(EngineError::new(ErrorKind::Other, "empty folder name"));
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
            let made = conn.create_folder(&store, id, &name).await;
            conn.close().await;
            made
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
        .map_err(EngineError::from)
}

pub(crate) async fn refresh_account_folders(account_id: i64) -> Result<(), EngineError> {
    let engine = engine()?;
    let id = AccountId(account_id);
    let account = store()?
        .account(id)?
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "unknown account"))?;
    let password = crate::login::load(id)?;
    let store = engine.store.clone();
    engine
        .runtime
        .spawn(async move {
            let mut conn = Remote::open(&account, &password).await?;
            let listed = conn.refresh_folder_list(&store, id).await;
            conn.close().await;
            listed
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
        .map_err(EngineError::from)
}

pub(crate) fn mailbox_page(
    account_id: i64,
    mailbox: String,
    offset: u32,
    limit: u32,
) -> Result<Vec<InboxRow>, EngineError> {
    let store = store()?;
    Ok(store
        .mailbox_page(
            AccountId(account_id),
            &mailbox,
            filter(&store, None, false),
            offset,
            limit,
        )?
        .into_iter()
        .map(|c| {
            with_files(
                &store,
                InboxRow {
                    thread: c.thread,
                    messages: c.messages,
                    ..inbox_row(&store, c.latest)
                },
            )
        })
        .collect())
}

pub(crate) fn mailbox_counts_between(
    account_id: i64,
    mailbox: String,
    edges: Vec<i64>,
) -> Result<Vec<u32>, EngineError> {
    let store = bulk_reader()?;
    let account = AccountId(account_id);
    edges
        .windows(2)
        .map(|w| {
            Ok(store.mailbox_count_between(
                account,
                &mailbox,
                filter(&store, None, false),
                w[1],
                w[0],
            )?)
        })
        .collect()
}

pub(crate) async fn sync_mailbox_now(account_id: i64, mailbox: String) -> Result<u32, EngineError> {
    let engine = engine()?;
    let id = AccountId(account_id);
    let (account, password) = signed_in(id)?;
    let shared = engine.store.clone();
    engine
        .runtime
        .spawn(async move {
            let mut conn = Remote::open(&account, &password).await?;
            let more = conn.sync_round(&shared, id, &mailbox, imap::ROUND).await?;
            conn.close().await;
            Ok::<_, RemoteError>(more as u32)
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
        .map_err(EngineError::from)
}
