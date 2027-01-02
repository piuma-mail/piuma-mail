//! Reading messages from the server whole or by part, and finding them by
//! Message-ID.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use async_imap::imap_proto::SectionPath;
use async_imap::types::Fetch;
use futures::TryStreamExt;

use crate::model::AccountId;
use crate::store::{Body, Store};

use super::attachments::{attachment_data, decode_part};
use super::folder_names::FolderRole;
use super::message_body::parse_body;
use super::uid_commands::uid_set;
use super::{lock, Connection, ImapError, Result, Session, MESSAGE_BUDGET, RESPONSE_BUDGET};

/// A whole message asked for by an export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Whole {
    Raw(Vec<u8>),
    /// The server keeps no body for it (any more).
    Missing,
    /// Larger than [`crate::guard::MESSAGE_MAX`].
    TooLarge,
}

impl Connection {
    /// The readable text of one message, from the cache or the server.
    pub async fn body(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uid: u32,
    ) -> Result<String> {
        if let Some(text) = lock(store).body(account, mailbox, uid)? {
            return Ok(text);
        }
        Ok(self.full_body(store, account, mailbox, uid).await?.text)
    }

    /// Text and HTML of one message, from the cache or the server.
    pub async fn full_body(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uid: u32,
    ) -> Result<Body> {
        if let Some(body) = lock(store).full_body(account, mailbox, uid)? {
            return Ok(body);
        }
        let body = self
            .whole(mailbox, uid)
            .await?
            .map(|raw| parse_body(&raw))
            .unwrap_or_default();
        lock(store).set_full_body(account, mailbox, uid, &body)?;
        Ok(body)
    }

    /// The content of one attachment, fetched from the server.
    pub async fn attachment(&mut self, mailbox: &str, uid: u32, part: u32) -> Result<Vec<u8>> {
        let raw = self.raw(mailbox, uid).await?;
        attachment_data(&raw, part).ok_or(ImapError::Gone)
    }

    /// One part of a message, fetched alone by its number in the
    /// server's outline, decoded.
    pub async fn section(
        &mut self,
        mailbox: &str,
        uid: u32,
        section: &str,
        encoding: Option<&str>,
    ) -> Result<Vec<u8>> {
        let path: Vec<u32> = section
            .split('.')
            .map(str::parse)
            .collect::<std::result::Result<_, _>>()
            .map_err(|_| ImapError::Gone)?;
        // No part is bigger than its message: what the server sends past
        // that ends the command, whatever it said the size was.
        let _cap = self.limits.cap(MESSAGE_BUDGET, RESPONSE_BUDGET);
        let session = self.session()?;
        session.examine(mailbox).await?;
        let fetches: Vec<Fetch> = session
            .uid_fetch(uid.to_string(), format!("(UID BODY.PEEK[{section}])"))
            .await?
            .try_collect()
            .await?;
        let data = fetches
            .iter()
            .find_map(|f| f.section(&SectionPath::Part(path.clone(), None)))
            .ok_or(ImapError::Gone)?;
        decode_part(data, encoding).ok_or(ImapError::Gone)
    }

    /// One whole message as the server keeps it.
    pub async fn raw(&mut self, mailbox: &str, uid: u32) -> Result<Vec<u8>> {
        self.whole(mailbox, uid).await?.ok_or(ImapError::Gone)
    }

    /// One whole message, after its size says it fits [`MESSAGE_MAX`]:
    /// None when the server has no body for it.
    ///
    /// [`MESSAGE_MAX`]: crate::guard::MESSAGE_MAX
    async fn whole(&mut self, mailbox: &str, uid: u32) -> Result<Option<Vec<u8>>> {
        // RFC822.SIZE is the server's word: what it sends is counted too.
        let _cap = self.limits.cap(MESSAGE_BUDGET, RESPONSE_BUDGET);
        let session = self.session()?;
        session.examine(mailbox).await?;
        let sizes: Vec<Fetch> = session
            .uid_fetch(uid.to_string(), "(UID RFC822.SIZE)")
            .await?
            .try_collect()
            .await?;
        if sizes.iter().any(|f| {
            f.size
                .is_some_and(|n| n as usize > crate::guard::MESSAGE_MAX)
        }) {
            return Err(ImapError::TooLarge);
        }
        let fetches: Vec<Fetch> = session
            .uid_fetch(uid.to_string(), "(UID BODY.PEEK[])")
            .await?
            .try_collect()
            .await?;
        Ok(fetches.iter().find_map(|f| f.body().map(<[u8]>::to_vec)))
    }

    /// The Message-IDs of a folder's messages, without angle brackets,
    /// read by UID in pages so a large folder never comes in one answer
    /// and a message expunged meanwhile shifts nothing.
    pub async fn message_ids(&mut self, folder: &str) -> Result<HashSet<String>> {
        const PAGE: usize = 2_000;
        let session = self.session()?;
        session.examine(folder).await?;
        let mut uids: Vec<u32> = session.uid_search("ALL").await?.into_iter().collect();
        uids.sort_unstable();
        let mut ids = HashSet::new();
        for page in uids.chunks(PAGE) {
            let fetches: Vec<Fetch> = session
                .uid_fetch(uid_set(page), "(UID BODY.PEEK[HEADER.FIELDS (MESSAGE-ID)])")
                .await?
                .try_collect()
                .await?;
            for f in &fetches {
                let header = f.header().or_else(|| f.body()).unwrap_or_default();
                if let Some(id) = crate::mbox::header_value(header, "Message-ID") {
                    let id = bare_message_id(&id);
                    if !id.is_empty() {
                        ids.insert(id);
                    }
                }
            }
        }
        Ok(ids)
    }

    /// Whole messages of one folder, for an export: each uid with its
    /// bytes, [`Whole::TooLarge`] past [`crate::guard::MESSAGE_MAX`], or
    /// [`Whole::Missing`] when the server has no body for it. Fetched a
    /// few at a time. The uids are the ones stored here: when the folder's
    /// UIDVALIDITY is no longer the stored one they name other messages,
    /// and nothing is fetched ([`ImapError::Renumbered`]).
    pub async fn raw_many(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        folder: &str,
        uids: &[u32],
    ) -> Result<Vec<(u32, Whole)>> {
        /// What one fetch may bring back.
        const BATCH_BYTES: u64 = 32 * 1024 * 1024;
        /// Most messages in one fetch.
        const BATCH_COUNT: usize = 200;
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let session = self.session()?;
        let selected = session.examine(folder).await?;
        let now = selected.uid_validity.ok_or(ImapError::NoUidValidity)?;
        let stored = lock(store).mailbox_state(account, folder)?;
        if stored.is_none_or(|s| s.uid_validity != now) {
            return Err(ImapError::Renumbered);
        }
        let sizes: Vec<Fetch> = session
            .uid_fetch(uid_set(uids), "(UID RFC822.SIZE)")
            .await?
            .try_collect()
            .await?;
        let size: HashMap<u32, u64> = sizes
            .iter()
            .filter_map(|f| Some((f.uid?, u64::from(f.size?))))
            .collect();
        let max = crate::guard::MESSAGE_MAX as u64;
        let mut out: HashMap<u32, Vec<u8>> = HashMap::new();
        let wanted: Vec<(u32, u64)> = uids
            .iter()
            .filter_map(|u| size.get(u).filter(|&&n| n <= max).map(|&n| (*u, n)))
            .collect();
        let mut batch: Vec<u32> = Vec::new();
        let mut bytes = 0u64;
        let mut i = 0;
        while i < wanted.len() || !batch.is_empty() {
            // A message joins the batch only if the batch still has room
            // for it; one alone always goes.
            if let Some(&(uid, n)) = wanted.get(i) {
                if batch.is_empty() || (bytes + n <= BATCH_BYTES && batch.len() < BATCH_COUNT) {
                    batch.push(uid);
                    bytes += n;
                    i += 1;
                    continue;
                }
            }
            let fetches: Vec<Fetch> = self
                .session()?
                .uid_fetch(uid_set(&batch), "(UID BODY.PEEK[])")
                .await?
                .try_collect()
                .await?;
            for f in &fetches {
                if let (Some(uid), Some(body)) = (f.uid, f.body()) {
                    if body.len() as u64 <= max {
                        out.insert(uid, body.to_vec());
                    }
                }
            }
            batch.clear();
            bytes = 0;
        }
        Ok(uids
            .iter()
            .map(|u| {
                let whole = match out.remove(u) {
                    Some(raw) => Whole::Raw(raw),
                    None if size.get(u).is_some_and(|&n| n > max) => Whole::TooLarge,
                    None => Whole::Missing,
                };
                (*u, whole)
            })
            .collect())
    }

    /// The Sent folder when it holds a message with this id (angle
    /// brackets or not) in `header` ([crate::envelope::id_header]), else
    /// None.
    pub async fn sent_has(&mut self, header: &str, message_id: &str) -> Result<Option<String>> {
        let id: String = message_id
            .trim()
            .trim_start_matches('<')
            .trim_end_matches('>')
            .chars()
            .filter(|c| !matches!(c, '"' | '\\' | '\r' | '\n'))
            .collect();
        if id.is_empty() {
            return Ok(None);
        }
        let folder = self.folder(FolderRole::Sent).await?;
        let session = self.session()?;
        session.examine(&folder).await?;
        let found = session
            .uid_search(format!("HEADER {header} \"{id}\""))
            .await?;
        Ok((!found.is_empty()).then_some(folder))
    }
}

/// A Message-ID as it is compared: no angle brackets, no spaces around.
pub fn bare_message_id(id: &str) -> String {
    id.trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim()
        .to_owned()
}

pub(super) async fn fetch_bodies(
    session: &mut Session,
    store: &Mutex<Store>,
    account: AccountId,
    mailbox: &str,
    uids: &[u32],
    max_bytes: usize,
) -> Result<Vec<u32>> {
    if uids.is_empty() {
        return Ok(Vec::new());
    }
    let sizes: Vec<Fetch> = session
        .uid_fetch(uid_set(uids), "(UID RFC822.SIZE)")
        .await?
        .try_collect()
        .await?;
    let small: Vec<u32> = sizes
        .iter()
        .filter(|f| f.size.is_some_and(|n| n as usize <= max_bytes))
        .filter_map(|f| f.uid)
        .collect();
    if small.is_empty() {
        return Ok(Vec::new());
    }
    let fetches: Vec<Fetch> = session
        .uid_fetch(uid_set(&small), "(UID BODY.PEEK[])")
        .await?
        .try_collect()
        .await?;
    let mut cached = Vec::new();
    for f in &fetches {
        if let (Some(uid), Some(raw)) = (f.uid, f.body()) {
            lock(store).set_full_body(account, mailbox, uid, &parse_body(raw))?;
            cached.push(uid);
        }
    }
    Ok(cached)
}
