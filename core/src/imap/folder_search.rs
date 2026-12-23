//! Searching a folder on the server.

use std::collections::HashSet;
use std::sync::Mutex;

use crate::model::{AccountId, MessageSummary};
use crate::store::{Attachment, Store};

use super::attachments::listed_files;
use super::summary::{fetch_heads, labels_of, summary_with};
use super::uid_commands::uid_search;
use super::{lock, Connection, ImapError, Result, BATCH};

/// What [`Connection::search_folder`] found in one folder.
#[derive(Debug, Default)]
pub struct FolderFound {
    /// Newest first, all on this device now.
    pub uids: Vec<u32>,
    /// The answer may be partial: text cut to ASCII, or the folder was
    /// renumbered since the last sync.
    pub partial: bool,
    /// The server refuses UTF-8 and the text has no ASCII to ask for
    /// instead ("日本"): it wasn't asked at all.
    pub text_refused: bool,
}

impl Connection {
    /// Runs a search in one folder on the server and brings the newest
    /// `limit` messages it finds here, as headers (bodies come when one is
    /// opened, as for any message). Returns their UIDs, newest first, and
    /// whether the answer may be partial: the server refused UTF-8 and the
    /// text was cut to ASCII, or the folder was renumbered since the last
    /// sync (then nothing is kept until the sync starts it over).
    ///
    /// `ESEARCH` (RFC 4731) is not used even where offered: the parser
    /// under async-imap can't read its answer, and an unreadable answer
    /// would end the connection. A plain `UID SEARCH` gives the same UIDs.
    pub async fn search_folder(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        query: &crate::search::ServerQuery,
        limit: usize,
    ) -> Result<FolderFound> {
        let literal_plus = self.literal_plus;
        let session = self.session()?;
        let selected = session.examine(mailbox).await?;
        let uid_validity = selected.uid_validity.ok_or(ImapError::NoUidValidity)?;
        let renumbered = lock(store)
            .mailbox_state(account, mailbox)?
            .is_some_and(|p| p.uid_validity != uid_validity);
        lock(store).forget_renumbered_found(account, mailbox, uid_validity)?;
        let mut partial = renumbered;
        let mut uids = match uid_search(session, &query.imap(literal_plus)).await? {
            Ok(uids) => uids,
            Err(_refusal) if query.needs_utf8() => {
                // BADCHARSET, or a server that refuses CHARSET at all.
                partial = true;
                match query.ascii() {
                    Some(ascii) => uid_search(session, &ascii.imap(literal_plus))
                        .await?
                        .map_err(async_imap::error::Error::No)?,
                    // Nothing it could be asked would come close.
                    None => {
                        return Ok(FolderFound {
                            text_refused: true,
                            ..FolderFound::default()
                        })
                    }
                }
            }
            Err(refusal) => return Err(async_imap::error::Error::No(refusal).into()),
        };
        uids.sort_unstable_by(|a, b| b.cmp(a));
        uids.dedup();
        if renumbered {
            return Ok(FolderFound {
                partial: true,
                ..FolderFound::default()
            });
        }
        let (local, synced, newest) = {
            let s = lock(store);
            (
                s.uids(account, mailbox)?
                    .into_iter()
                    .collect::<HashSet<u32>>(),
                s.mailbox_state(account, mailbox)?.is_some(),
                s.newest_synced(account, mailbox)?.map(|(uid, _)| uid),
            )
        };
        // Mail past the newest the sync brought is for the next sync, which
        // announces it: taken here first, it would never be.
        if synced {
            let newest = newest.unwrap_or(0);
            uids.retain(|u| local.contains(u) || *u <= newest);
        }
        uids.truncate(limit);
        // Found again: its days kept start over.
        let again: Vec<u32> = uids.iter().filter(|u| local.contains(u)).copied().collect();
        lock(store).refresh_server_found(account, mailbox, &again)?;
        let missing: Vec<u32> = uids
            .iter()
            .filter(|u| !local.contains(u))
            .copied()
            .collect();
        for batch in missing.chunks(BATCH) {
            let (fetches, html) = fetch_heads(session, account, mailbox, batch).await?;
            let summaries: Vec<MessageSummary> = fetches
                .iter()
                .filter_map(|f| summary_with(f, account, mailbox, &html))
                .collect();
            let found: Vec<u32> = summaries.iter().map(|s| s.uid).collect();
            let listed: Vec<(u32, Vec<Attachment>)> = fetches
                .iter()
                .filter_map(|f| Some((f.uid?, listed_files(f.bodystructure()?))))
                .collect();
            let mut store = lock(store);
            store.upsert_messages(&summaries)?;
            store.set_server_labels(account, mailbox, &labels_of(&fetches))?;
            store.set_listed_files(account, mailbox, &listed)?;
            store.note_server_found(account, mailbox, &found, uid_validity)?;
        }
        // Within what the sync already covers, it is synced mail.
        {
            let s = lock(store);
            if let Some(lowest) = s.lowest_synced(account, mailbox)? {
                s.adopt_server_found(account, mailbox, lowest)?;
            }
        }
        // What the server listed but didn't fetch (gone meanwhile) is
        // left out.
        let here: HashSet<u32> = lock(store).uids(account, mailbox)?.into_iter().collect();
        uids.retain(|u| here.contains(u));
        Ok(FolderFound {
            uids,
            partial,
            text_refused: false,
        })
    }
}
