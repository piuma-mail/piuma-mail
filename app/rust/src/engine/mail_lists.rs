//! The rows of the mail lists: pages and counts of a folder, one conversation,
//! copies of a message combined into one row.

use piuma_core::groups::Within;
use piuma_core::{AccountId, Folder, ListFilter, MessageSummary, Section, Store};

use super::connections::{bulk_reader, store};
use crate::api::engine::{CombinedRow, EngineError, InboxRow, InboxTab, MailFolder, MessageRef};

impl From<InboxTab> for Section {
    fn from(t: InboxTab) -> Self {
        match t {
            InboxTab::All => Section::All,
            InboxTab::People => Section::People,
            InboxTab::Notifications => Section::Notifications,
        }
    }
}

/// What a list keeps: [tab], and with [unread] only the conversations
/// with something unread; sorted, and grouped in conversations or not, as
/// the person set the lists (see [`crate::api::mailbox::list_settings`]).
pub(crate) fn filter(store: &Store, tab: Option<InboxTab>, unread: bool) -> ListFilter {
    let view = store.list_settings().unwrap_or_default();
    ListFilter {
        section: tab.map_or(Section::All, Section::from),
        unread,
        order: view.order,
        flat: !view.threads,
    }
}

impl From<MailFolder> for Folder {
    fn from(f: MailFolder) -> Self {
        match f {
            MailFolder::Inbox => Folder::Inbox,
            MailFolder::Sent => Folder::Sent,
            MailFolder::Archive => Folder::Archive,
            MailFolder::Drafts => Folder::Drafts,
            MailFolder::Newsletters => Folder::Newsletters,
            MailFolder::Snoozed => Folder::Snoozed,
        }
    }
}

impl From<Folder> for MailFolder {
    fn from(f: Folder) -> Self {
        match f {
            Folder::Inbox => MailFolder::Inbox,
            Folder::Sent => MailFolder::Sent,
            Folder::Archive => MailFolder::Archive,
            Folder::Drafts => MailFolder::Drafts,
            Folder::Newsletters => MailFolder::Newsletters,
            Folder::Snoozed => MailFolder::Snoozed,
        }
    }
}

/// Whose mail a list shows: one [address] of a [group], the group, one
/// [account], or everyone's.
fn within(account: Option<i64>, group: Option<i64>, address: Option<String>) -> Within {
    match (group, address) {
        (Some(group), Some(email)) => Within::Address { group, email },
        (Some(g), None) => Within::Group(g),
        _ => account.map(AccountId).into(),
    }
}

pub(crate) fn folder_count(
    folder: MailFolder,
    account: Option<i64>,
    group: Option<i64>,
    address: Option<String>,
    tab: Option<InboxTab>,
    unread: bool,
) -> Result<u32, EngineError> {
    let store = bulk_reader()?;
    Ok(store.conversation_count(
        folder.into(),
        within(account, group, address),
        filter(&store, tab, unread),
    )?)
}

pub(crate) fn folder_unread(
    folder: MailFolder,
    account: Option<i64>,
    group: Option<i64>,
    address: Option<String>,
    tab: Option<InboxTab>,
) -> Result<u32, EngineError> {
    Ok(bulk_reader()?.unread_count(
        folder.into(),
        within(account, group, address),
        tab.map_or(Section::All, Section::from),
    )?)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn folder_page(
    folder: MailFolder,
    account: Option<i64>,
    group: Option<i64>,
    address: Option<String>,
    tab: Option<InboxTab>,
    unread: bool,
    offset: u32,
    limit: u32,
) -> Result<Vec<InboxRow>, EngineError> {
    // The reader: paging never waits on a sync's write, nor holds it up.
    let store = bulk_reader()?;
    let scope = within(account, group, address);
    let view = filter(&store, tab, unread);
    store
        .conversations_page(folder.into(), scope.clone(), view, offset, limit)?
        .into_iter()
        .map(|mut c| {
            let copies = store.combined_copies(&c.latest, folder.into(), &scope)?;
            let seen = copies.iter().all(|m| m.flags.seen);
            if !copies.is_empty() {
                c.latest = copies[store.reply_copy(&copies)?].clone();
                c.thread = store.thread_of(c.latest.account, &c.latest.mailbox, c.latest.uid)?;
                c.messages = store
                    .conversation(c.latest.account, &c.thread)?
                    .len()
                    .max(1) as u32;
            }
            let refs = copies
                .iter()
                .map(|m| MessageRef {
                    account_id: m.account.0,
                    mailbox: m.mailbox.clone(),
                    uid: m.uid,
                })
                .collect();
            let mut row = with_files(
                &store,
                InboxRow {
                    thread: c.thread,
                    messages: c.messages,
                    folder: Some(folder),
                    ..inbox_row(&store, c.latest)
                },
            );
            if !copies.is_empty() {
                row.seen = seen;
            }
            if view.flat {
                row.thread.clear();
                row.messages = 1;
            }
            row.copies = refs;
            Ok(row)
        })
        .collect::<Result<Vec<_>, EngineError>>()
}

pub(crate) fn conversation(account_id: i64, thread: String) -> Result<Vec<InboxRow>, EngineError> {
    let store = store()?;
    let messages = store.conversation(AccountId(account_id), &thread)?;
    let count = messages.len() as u32;
    Ok(messages
        .into_iter()
        .map(|(m, folder)| InboxRow {
            thread: thread.clone(),
            messages: count,
            folder: folder.map(MailFolder::from),
            ..inbox_row(&store, m)
        })
        .collect())
}

pub(crate) fn message_row(
    account_id: i64,
    mailbox: String,
    uid: u32,
) -> Result<Option<InboxRow>, EngineError> {
    let store = store()?;
    let account = AccountId(account_id);
    let Some(m) = store.message(account, &mailbox, uid)? else {
        return Ok(None);
    };
    Ok(Some(in_conversation(&store, inbox_row(&store, m))?))
}

/// [row] with the conversation and the folder it belongs to, so it opens
/// with the rest and with that folder's actions (no Reply in Sent).
pub(crate) fn in_conversation(store: &Store, row: InboxRow) -> Result<InboxRow, EngineError> {
    let account = AccountId(row.account_id);
    let folder = store
        .folder_of(account, &row.mailbox, row.uid)?
        .map(MailFolder::from)
        .or(row.folder);
    let thread = store.thread_of(account, &row.mailbox, row.uid)?;
    let messages = if thread.is_empty() {
        1
    } else {
        store.conversation(account, &thread)?.len().max(1) as u32
    };
    Ok(InboxRow {
        thread,
        messages,
        folder,
        ..row
    })
}

pub(crate) fn inbox_row(store: &Store, m: MessageSummary) -> InboxRow {
    let labels = store
        .message_labels(m.account, &m.mailbox, m.uid)
        .unwrap_or_default();
    InboxRow {
        copies: Vec::new(),
        labels,
        account_id: m.account.0,
        mailbox: m.mailbox,
        uid: m.uid,
        from_name: m.from_name,
        from_email: m.from_email,
        subject: m.subject,
        preview: m.preview,
        received_at: m.received_at,
        seen: m.flags.seen,
        flagged: m.flags.flagged,
        message_id: m.reply.message_id,
        references: m.reply.references,
        reply_to: m.reply.reply_to,
        to: m.to,
        thread: String::new(),
        messages: 1,
        folder: None,
        files: 0,
        pictures: 0,
        invite: false,
    }
}

pub(crate) fn combine_rows<T: CombinedRow>(
    store: &Store,
    rows: Vec<T>,
) -> Result<Vec<T>, EngineError> {
    let mut rows: Vec<Option<T>> = rows.into_iter().map(Some).collect();
    let mut groups: std::collections::HashMap<String, Vec<usize>> = Default::default();
    for (i, item) in rows.iter_mut().enumerate() {
        let row = item.as_mut().unwrap().row();
        if !row.message_id.is_empty() {
            groups.entry(row.message_id.clone()).or_default().push(i);
        }
    }
    for indices in groups.values() {
        let mut copies = Vec::new();
        for &i in indices {
            let row = rows[i].as_mut().unwrap().row();
            if let Some(m) = store.message(AccountId(row.account_id), &row.mailbox, row.uid)? {
                copies.push(m);
            }
        }
        if copies.len() != indices.len() || !copies.iter().any(|m| m.account != copies[0].account) {
            continue;
        }
        let chosen = indices[store.reply_copy(&copies)?];
        let mut kept = rows[chosen].take().unwrap();
        let row = kept.row();
        row.seen = copies.iter().all(|m| m.flags.seen);
        row.copies = copies
            .iter()
            .map(|m| MessageRef {
                account_id: m.account.0,
                mailbox: m.mailbox.clone(),
                uid: m.uid,
            })
            .collect();
        for &i in indices {
            rows[i] = None;
        }
        rows[indices[0]] = Some(kept);
    }
    Ok(rows.into_iter().flatten().collect())
}

/// [row] with the files attached to its message, and its invite.
pub(crate) fn with_files(store: &Store, row: InboxRow) -> InboxRow {
    let account = AccountId(row.account_id);
    let (files, pictures) = store
        .file_count(account, &row.mailbox, row.uid)
        .unwrap_or_default();
    let invite = store
        .has_invite(account, &row.mailbox, row.uid)
        .unwrap_or_default();
    InboxRow {
        files,
        pictures,
        invite,
        ..row
    }
}

pub(crate) fn folder_counts_between(
    folder: MailFolder,
    account: Option<i64>,
    group: Option<i64>,
    address: Option<String>,
    tab: Option<InboxTab>,
    unread: bool,
    edges: Vec<i64>,
) -> Result<Vec<u32>, EngineError> {
    let store = bulk_reader()?;
    let within = within(account, group, address);
    let section = filter(&store, tab, unread);
    edges
        .windows(2)
        .map(|w| {
            Ok(store.conversation_count_between(
                folder.into(),
                within.clone(),
                section,
                w[1],
                w[0],
            )?)
        })
        .collect()
}
