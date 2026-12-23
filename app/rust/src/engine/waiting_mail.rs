//! Mail put off until later, mail waiting for a reply, and its reminders.

use piuma_core::pending::Change;
use piuma_core::remote::{Remote, RemoteError};
use piuma_core::{AccountId, MessageSummary, Store};

use super::account_setup::signed_in;
use super::connections::{bulk_reader, engine, hold, store};
use super::drafting::{settle_waiting, waiting_id};
use super::mail_lists::{combine_rows, inbox_row};
use super::now_secs;
use crate::api::engine::{
    EngineError, ErrorKind, InboxRow, MailFolder, MessageRef, SnoozedRow, WaitingCount, WaitingRow,
};

pub(crate) fn snoozed_page(
    account: Option<i64>,
    offset: u32,
    limit: u32,
) -> Result<Vec<SnoozedRow>, EngineError> {
    let store = bulk_reader()?;
    let rows = store
        .snoozed_page(account.map(AccountId), offset, limit)?
        .into_iter()
        .map(|(m, until)| SnoozedRow {
            row: InboxRow {
                folder: Some(MailFolder::Snoozed),
                ..inbox_row(&store, m)
            },
            until,
        })
        .collect();
    if account.is_none() {
        combine_rows(&store, rows)
    } else {
        Ok(rows)
    }
}

pub(crate) fn snoozed_counts(
    account: Option<i64>,
    edges: Vec<i64>,
) -> Result<Vec<u32>, EngineError> {
    Ok(bulk_reader()?.snoozed_counts(account.map(AccountId), &edges)?)
}

fn waiting_row(store: &Store, m: MessageSummary, remind_at: Option<i64>) -> WaitingRow {
    WaitingRow {
        to: m
            .reply
            .recipients
            .split_whitespace()
            .map(String::from)
            .collect(),
        remind_at,
        row: InboxRow {
            folder: Some(MailFolder::Sent),
            ..inbox_row(store, m)
        },
    }
}

pub(crate) fn waiting_page(
    account: Option<i64>,
    offset: u32,
    limit: u32,
) -> Result<Vec<WaitingRow>, EngineError> {
    let store = bulk_reader()?;
    let account = account.map(AccountId);
    let times = store.reply_reminders(account)?;
    let rows = store
        .waiting_page(account, now_secs(), offset, limit)?
        .into_iter()
        .map(|m| {
            let at = times.get(&(m.account, m.reply.message_id.clone())).copied();
            waiting_row(&store, m, at)
        })
        .collect();
    if account.is_none() {
        combine_rows(&store, rows)
    } else {
        Ok(rows)
    }
}

pub(crate) fn waiting_count(
    account: Option<i64>,
    long_before: i64,
) -> Result<WaitingCount, EngineError> {
    let (all, long) =
        bulk_reader()?.waiting_count(account.map(AccountId), now_secs(), long_before)?;
    Ok(WaitingCount { all, long })
}

pub(crate) fn reminded(account: Option<i64>) -> Result<Vec<WaitingRow>, EngineError> {
    let store = store()?;
    let rows = store
        .reminded(account.map(AccountId), now_secs())?
        .into_iter()
        .map(|(m, at)| waiting_row(&store, m, Some(at)))
        .collect();
    if account.is_none() {
        combine_rows(&store, rows)
    } else {
        Ok(rows)
    }
}

pub(crate) fn remind_me(message: MessageRef, at: Option<i64>) -> Result<(), EngineError> {
    let store = store()?;
    let id = AccountId(message.account_id);
    if let Some(m) = store.message(id, &message.mailbox, message.uid)? {
        store.set_reply_reminder(id, &m.reply.message_id, at)?;
    }
    Ok(())
}

pub(crate) fn stop_waiting(message: MessageRef) -> Result<(), EngineError> {
    let store = store()?;
    let id = AccountId(message.account_id);
    if let Some(m) = store.message(id, &message.mailbox, message.uid)? {
        store.stop_waiting(id, &m.reply.message_id)?;
    }
    Ok(())
}

pub(crate) async fn snooze_messages(
    messages: Vec<MessageRef>,
    until: i64,
    unless_reply: bool,
) -> Result<(), EngineError> {
    {
        let store = store()?;
        let now = now_secs();
        for m in &messages {
            let id = AccountId(m.account_id);
            store.snooze(id, &m.mailbox, &[m.uid], until)?;
            if unless_reply {
                store.snooze_unless_reply(id, &m.mailbox, &[m.uid], now)?;
            }
        }
    }
    let result = put_away(messages.clone(), Change::Snooze(until)).await;
    if result.is_err() {
        let store = store()?;
        for m in &messages {
            let id = AccountId(m.account_id);
            store.forget_snoozes(id, &m.mailbox, &[m.uid])?;
            store.set_snooze_times(id, &m.mailbox, &[(m.uid, None)])?;
            store.set_hidden(id, &m.mailbox, m.uid, false)?;
        }
    }
    result
}

pub(crate) async fn wake_messages(messages: Vec<MessageRef>) -> Result<(), EngineError> {
    let mut by_until: std::collections::BTreeMap<i64, Vec<MessageRef>> = Default::default();
    {
        let store = store()?;
        for m in messages {
            let id = AccountId(m.account_id);
            let until = store
                .snooze_until(id, &m.mailbox, m.uid)?
                .unwrap_or_default();
            store.set_hidden(id, &m.mailbox, m.uid, true)?;
            by_until.entry(until).or_default().push(m);
        }
    }
    let mut result = Ok(());
    for (until, list) in by_until {
        if let Err(e) = put_away(list, Change::Wake(until)).await {
            result = Err(e);
        }
    }
    result
}

/// Sends a snooze or a wake for messages already hidden here, one account
/// at a time; offline, it waits in the queue. On any other failure the
/// account's messages are shown again and this fails.
async fn put_away(messages: Vec<MessageRef>, change: Change) -> Result<(), EngineError> {
    let engine = engine()?;
    // A draft still waiting on this device is simply forgotten; the
    // server copy it was to replace goes in its place.
    let mut on_server = Vec::new();
    for m in messages {
        if waiting_id(&m).is_some() {
            on_server.extend(settle_waiting(Some(m))?);
        } else {
            on_server.push(m);
        }
    }
    let mut by_account: std::collections::BTreeMap<i64, Vec<(String, u32)>> = Default::default();
    for m in on_server {
        by_account
            .entry(m.account_id)
            .or_default()
            .push((m.mailbox, m.uid));
    }
    let mut result = Ok(());
    for (account_id, list) in by_account {
        let id = AccountId(account_id);
        let sent = async {
            let (account, password) = signed_in(id)?;
            let shared = engine.store.clone();
            let (list, change) = (list.clone(), change.clone());
            engine
                .runtime
                .spawn(async move {
                    let mut by_folder: std::collections::BTreeMap<String, Vec<u32>> =
                        Default::default();
                    for (mailbox, uid) in list {
                        by_folder.entry(mailbox).or_default().push(uid);
                    }
                    let sent = async {
                        let mut conn = Remote::open(&account, &password).await?;
                        for (mailbox, uids) in &by_folder {
                            match change {
                                Change::Snooze(until) => {
                                    conn.snooze(&shared, id, mailbox, uids, until).await?
                                }
                                Change::Wake(until) => {
                                    conn.wake(&shared, id, mailbox, uids, until).await?
                                }
                                _ => {}
                            }
                        }
                        conn.close().await;
                        Ok::<_, RemoteError>(())
                    }
                    .await;
                    match sent {
                        Err(e) if e.is_offline() => {
                            let store = hold(&shared)?;
                            for (mailbox, uids) in &by_folder {
                                for uid in uids {
                                    if store.message(id, mailbox, *uid)?.is_some() {
                                        store.queue_change(id, mailbox, *uid, change.clone())?;
                                    }
                                }
                            }
                            Ok(())
                        }
                        other => other,
                    }
                })
                .await
                .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?
                .map_err(EngineError::from)
        }
        .await;
        if let Err(e) = sent {
            let store = store()?;
            for (mailbox, uid) in &list {
                store.set_hidden(id, mailbox, *uid, false)?;
            }
            result = Err(e);
        }
    }
    result
}
