//! The notes of the sync space, kept in a hidden folder.

use async_imap::types::Fetch;
use futures::TryStreamExt;

use super::folder_names::{new_folder_name, space_folder_in};
use super::uid_commands::{expunge_only, uid_set};
use super::{Connection, Result, RESPONSE_BUDGET};

/// One note of the sync space; bigger ones are skipped.
const SPACE_NOTE_MAX: u32 = 16 * 1024 * 1024;
/// Every note of the sync space, read in one command.
const SPACE_NOTES_BUDGET: u64 = 64 * 1024 * 1024;

impl Connection {
    /// The notes in the sync space's hidden folder, oldest first, each
    /// with its uid; none while the folder isn't there.
    pub async fn space_notes(&mut self) -> Result<Vec<(u32, crate::space::Note)>> {
        let names = self.list().await?;
        let Some(folder) = space_folder_in(&names) else {
            return Ok(Vec::new());
        };
        let session = self.session()?;
        let mailbox = session.examine(&folder).await?;
        if mailbox.exists == 0 {
            return Ok(Vec::new());
        }
        // Notes are small: one that says it is big is not ours, and all of
        // them together have a budget whatever their sizes claim (the
        // newest first, as the space is the newest note).
        let sizes: Vec<Fetch> = session
            .fetch("1:*", "(UID RFC822.SIZE)")
            .await?
            .try_collect()
            .await?;
        let wanted = space_notes_within(
            sizes
                .iter()
                .filter_map(|f| Some((f.uid?, f.size?)))
                .collect(),
        );
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let _cap = self.limits.cap(SPACE_NOTES_BUDGET, RESPONSE_BUDGET);
        let session = self.session()?;
        let fetches: Vec<Fetch> = session
            .uid_fetch(uid_set(&wanted), "(UID INTERNALDATE BODY.PEEK[])")
            .await?
            .try_collect()
            .await?;
        let mut notes: Vec<(u32, crate::space::Note)> = fetches
            .iter()
            .filter_map(|f| {
                let mut note = crate::space::Note::from_message(f.body()?)?;
                if let crate::space::Note::Request(ref mut r) = note {
                    r.server_at = f.internal_date().map(|d| d.timestamp());
                }
                Some((f.uid?, note))
            })
            .collect();
        notes.sort_by_key(|(uid, _)| *uid);
        Ok(notes)
    }

    /// Pairing-only notes (requests, answers, refusals) from the sync
    /// folder: inspects only the `X-Piuma-Sync` header first so polling for
    /// pairing requests never downloads the full encrypted space.
    pub async fn space_request_notes(&mut self) -> Result<Vec<(u32, crate::space::Note)>> {
        let names = self.list().await?;
        let Some(folder) = space_folder_in(&names) else {
            return Ok(Vec::new());
        };
        let session = self.session()?;
        let mailbox = session.examine(&folder).await?;
        if mailbox.exists == 0 {
            return Ok(Vec::new());
        }
        let header_query = format!(
            "(UID RFC822.SIZE BODY.PEEK[HEADER.FIELDS ({})])",
            crate::space::HEADER
        );
        let headers: Vec<Fetch> = session
            .fetch("1:*", &header_query)
            .await?
            .try_collect()
            .await?;
        let pairing_sizes: Vec<(u32, u32)> = headers
            .iter()
            .filter_map(|f| {
                let uid = f.uid?;
                let size = f.size?;
                let raw = f.header().or_else(|| f.body())?;
                let tag = sync_header_tag(raw)?;
                matches!(tag.as_str(), "request" | "answer" | "refused").then_some((uid, size))
            })
            .collect();
        let wanted = space_notes_within(pairing_sizes);
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let _cap = self.limits.cap(SPACE_NOTES_BUDGET, RESPONSE_BUDGET);
        let session = self.session()?;
        let fetches: Vec<Fetch> = session
            .uid_fetch(uid_set(&wanted), "(UID INTERNALDATE BODY.PEEK[])")
            .await?
            .try_collect()
            .await?;
        let mut notes: Vec<(u32, crate::space::Note)> = fetches
            .iter()
            .filter_map(|f| {
                let mut note = crate::space::Note::from_message(f.body()?)?;
                if let crate::space::Note::Request(ref mut r) = note {
                    r.server_at = f.internal_date().map(|d| d.timestamp());
                }
                Some((f.uid?, note))
            })
            .collect();
        notes.sort_by_key(|(uid, _)| *uid);
        Ok(notes)
    }

    /// A lightweight fingerprint of the sync folder's current contents
    /// (`uid_validity` and `(uid, size)` pairs), without downloading any
    /// note bodies. Returns `None` if the folder is missing or empty.
    pub async fn space_fingerprint(&mut self) -> Result<Option<String>> {
        let names = self.list().await?;
        let Some(folder) = space_folder_in(&names) else {
            return Ok(None);
        };
        let session = self.session()?;
        let mailbox = session.examine(&folder).await?;
        if mailbox.exists == 0 {
            return Ok(None);
        }
        let uv = mailbox.uid_validity.unwrap_or(0);
        let fetches: Vec<Fetch> = session
            .fetch("1:*", "(UID RFC822.SIZE)")
            .await?
            .try_collect()
            .await?;
        let mut items: Vec<(u32, u32)> = fetches
            .iter()
            .filter_map(|f| Some((f.uid?, f.size?)))
            .collect();
        items.sort_unstable();
        let mut out = format!("{uv}:");
        for (uid, size) in items {
            out.push_str(&format!("{uid}/{size},"));
        }
        Ok(Some(out))
    }

    /// Adds a note to the sync space's hidden folder, made when missing.
    pub async fn space_put(&mut self, raw: &[u8]) -> Result<()> {
        let names = self.list().await?;
        let session = self.session()?;
        let folder = match space_folder_in(&names) {
            Some(f) => f,
            None => {
                let f = new_folder_name(&names, crate::space::FOLDER);
                session.create(&f).await?;
                f
            }
        };
        session.append(&folder, Some("(\\Seen)"), None, raw).await?;
        Ok(())
    }

    /// Deletes notes of the sync space's folder for good.
    pub async fn space_remove(&mut self, uids: &[u32]) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        let uidplus = self.uidplus;
        let names = self.list().await?;
        let Some(folder) = space_folder_in(&names) else {
            return Ok(());
        };
        let session = self.session()?;
        session.select(&folder).await?;
        expunge_only(session, uids, uidplus).await
    }
}

/// The notes of the sync space to read, by uid, from (uid, size): none
/// over [SPACE_NOTE_MAX], the newest first while they fit
/// [SPACE_NOTES_BUDGET].
pub(super) fn space_notes_within(mut sizes: Vec<(u32, u32)>) -> Vec<u32> {
    sizes.sort_by_key(|(uid, _)| std::cmp::Reverse(*uid));
    let mut total: u64 = 0;
    let mut wanted = Vec::new();
    for (uid, size) in sizes {
        if size > SPACE_NOTE_MAX || total + u64::from(size) > SPACE_NOTES_BUDGET {
            continue;
        }
        total += u64::from(size);
        wanted.push(uid);
    }
    wanted.sort_unstable();
    wanted
}

/// Reads the `X-Piuma-Sync` header value from a fetched header block.
fn sync_header_tag(raw: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(raw).ok()?;
    for line in text.lines() {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case(crate::space::HEADER) {
                return Some(value.trim().to_ascii_lowercase());
            }
        }
    }
    None
}
