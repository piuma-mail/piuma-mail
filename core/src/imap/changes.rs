//! Changes to messages on the server: moves, flags, keywords, snoozes,
//! deletions and messages added with APPEND.

use std::collections::HashSet;
use std::sync::Mutex;

use async_imap::types::{Fetch, Flag};
use futures::TryStreamExt;

use crate::model::{AccountId, Flags, Folder};
use crate::store::Store;

use super::folder_names::FolderRole;
use super::sync_round::Round;
use super::uid_commands::{expunge_only, store_checked, uid_set};
use super::{lock, Connection, Result, Session};

/// Which messages [`Connection::empty`] may delete.
pub enum EmptyLimit {
    /// Those numbered below this UIDNEXT, read with the count; every one
    /// when the server gave none.
    Below(Option<u32>),
    /// Only these: the messages here, when the server couldn't be counted.
    Only(HashSet<u32>),
}

impl EmptyLimit {
    fn allows(&self, uid: u32) -> bool {
        match self {
            EmptyLimit::Below(below) => below.is_none_or(|b| uid < b),
            EmptyLimit::Only(uids) => uids.contains(&uid),
        }
    }
}

impl Connection {
    /// Moves one message to the folder for `role` and forgets it locally.
    /// Returns the folder it went to.
    pub async fn move_message(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        role: FolderRole,
    ) -> Result<String> {
        self.move_messages(store, account, mailbox, &[uid], role)
            .await
    }

    /// Moves messages of one folder to Archive, Trash or spam in one command.
    /// Returns the folder they went to.
    pub async fn move_messages(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        role: FolderRole,
    ) -> Result<String> {
        self.learn_roles(store, account)?;
        let target = self.folder(role).await?;
        // Already there: from Trash to Trash the server would copy them in
        // again under new numbers. Nothing is done; deleting for good is
        // only ever asked for by name (`erase`).
        if target == mailbox {
            return Ok(target);
        }
        self.move_to(store, account, mailbox, uids, &target).await?;
        Ok(target)
    }

    /// Copies messages of one folder to `target`, by its server name; they
    /// stay where they are. The copies show once `target` is looked at.
    pub async fn copy_to(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        target: &str,
    ) -> Result<()> {
        if uids.is_empty() || target == mailbox {
            return Ok(());
        }
        self.select_checked(store, account, mailbox).await?;
        self.session()?.uid_copy(uid_set(uids), target).await?;
        Ok(())
    }

    /// Stars messages of one folder (`\Flagged`), or takes the star off.
    pub async fn set_flagged(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        flagged: bool,
    ) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        self.select_checked(store, account, mailbox).await?;
        let op = if flagged {
            "+FLAGS.SILENT (\\Flagged)"
        } else {
            "-FLAGS.SILENT (\\Flagged)"
        };
        store_checked(self.session()?, &uid_set(uids), op).await
    }

    /// Deletes the messages of `mailbox` for good (Empty Trash, Empty
    /// spam) and forgets them here: those `limit` allows (numbered below
    /// the UIDNEXT the person was told the count with, so mail that came
    /// after it stays, or only those that are here when the server
    /// couldn't be counted); none with a change still waiting (a message
    /// put back from Trash meanwhile). Returns how many went.
    pub async fn empty(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        limit: &EmptyLimit,
    ) -> Result<usize> {
        let uidplus = self.uidplus;
        let selected = self.select_checked(store, account, mailbox).await?;
        if selected.exists == 0 {
            return Ok(0);
        }
        let waiting = lock(store).pending_uids(account, mailbox)?;
        let session = self.session()?;
        let mut uids: Vec<u32> = session
            .uid_search("ALL")
            .await?
            .into_iter()
            .filter(|u| limit.allows(*u) && !waiting.contains(u))
            .collect();
        uids.sort_unstable();
        if uids.is_empty() {
            return Ok(0);
        }
        expunge_only(session, &uids, uidplus).await?;
        lock(store).remove_messages(account, mailbox, &uids)?;
        Ok(uids.len())
    }

    /// Moves messages of one folder to `target`, by its server name, and
    /// forgets them locally.
    pub async fn move_to(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        target: &str,
    ) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        let (moves, uidplus) = (self.moves, self.uidplus);
        self.select_checked(store, account, mailbox).await?;
        let session = self.session()?;
        let set = uids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        if moves {
            session.uid_mv(&set, target).await?;
        } else {
            session.uid_copy(&set, target).await?;
            expunge_only(session, uids, uidplus).await?;
        }
        lock(store).remove_messages(account, mailbox, uids)?;
        Ok(())
    }

    /// Puts messages away in Snoozed until `until` (Unix seconds), with
    /// the time as a keyword so the account's other devices know it. Mail
    /// already there just gets the new time.
    pub async fn snooze(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        until: i64,
    ) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        let target = self.folder(FolderRole::Snoozed).await?;
        self.select_checked(store, account, mailbox).await?;
        let session = self.session()?;
        let old = snooze_keywords(session, uids).await?;
        // A server without keywords keeps the time on this device only.
        if !old.is_empty() {
            if let Ok(stream) = session
                .uid_store(uid_set(uids), format!("-FLAGS.SILENT ({})", old.join(" ")))
                .await
            {
                let _: std::result::Result<Vec<_>, _> = stream.try_collect().await;
            }
        }
        if let Ok(stream) = session
            .uid_store(
                uid_set(uids),
                format!("+FLAGS.SILENT ({})", snooze_keyword(until)),
            )
            .await
        {
            let _: std::result::Result<Vec<_>, _> = stream.try_collect().await;
        }
        if mailbox == target {
            let store = lock(store);
            for uid in uids {
                store.set_hidden(account, mailbox, *uid, false)?;
            }
            return Ok(());
        }
        self.move_to(store, account, mailbox, uids, &target).await?;
        // So the Snoozed list shows them now, not at the next folder look.
        lock(store).set_folder_role(account, Folder::Snoozed, &target)?;
        self.sync_round(store, account, &target, Round::WHOLE, |_, _| {})
            .await?;
        Ok(())
    }

    /// Brings snoozed messages back to the inbox, unread, without their
    /// time.
    pub async fn wake(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        until: i64,
    ) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        self.select_checked(store, account, mailbox).await?;
        let session = self.session()?;
        let _: Vec<_> = session
            .uid_store(uid_set(uids), "-FLAGS.SILENT (\\Seen)")
            .await?
            .try_collect()
            .await?;
        // Every time keyword goes, in case another app snoozed it again.
        let mut keywords = snooze_keywords(session, uids).await?;
        keywords.push(snooze_keyword(until));
        keywords.sort();
        keywords.dedup();
        if let Ok(stream) = session
            .uid_store(
                uid_set(uids),
                format!("-FLAGS.SILENT ({})", keywords.join(" ")),
            )
            .await
        {
            let _: std::result::Result<Vec<_>, _> = stream.try_collect().await;
        }
        lock(store).forget_snoozes(account, mailbox, uids)?;
        self.move_to(store, account, mailbox, uids, "INBOX").await
    }

    /// Marks messages of one folder read or unread on the server.
    pub async fn set_seen(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        seen: bool,
    ) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        self.select_checked(store, account, mailbox).await?;
        let session = self.session()?;
        let set: Vec<String> = uids.iter().map(u32::to_string).collect();
        let op = if seen {
            "+FLAGS.SILENT (\\Seen)"
        } else {
            "-FLAGS.SILENT (\\Seen)"
        };
        let _: Vec<_> = session
            .uid_store(set.join(","), op)
            .await?
            .try_collect()
            .await?;
        Ok(())
    }

    /// Puts a label's keyword on messages of one folder, or takes it off.
    /// A folder that takes no new keywords (no `\*` in its
    /// PERMANENTFLAGS) keeps the account's labels on this device instead.
    pub async fn set_keyword(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        keyword: &str,
        add: bool,
    ) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        let selected = self.select_checked(store, account, mailbox).await?;
        if !keeps_keywords(&selected) {
            lock(store).set_labels_local(account)?;
            return Ok(());
        }
        let session = self.session()?;
        let op = format!("{}FLAGS.SILENT ({keyword})", if add { "+" } else { "-" });
        let _: Vec<_> = session
            .uid_store(uid_set(uids), op)
            .await?
            .try_collect()
            .await?;
        Ok(())
    }

    /// Tells the server's spam filter what the person said: `$Junk` on
    /// spam, `$NotJunk` on mail that isn't, each taking the other off. A
    /// folder that takes no new keywords is left as it is.
    pub async fn mark_junk(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
        junk: bool,
    ) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        let selected = self.select_checked(store, account, mailbox).await?;
        if !keeps_keywords(&selected) {
            return Ok(());
        }
        let session = self.session()?;
        let (on, off) = if junk {
            ("$Junk", "$NotJunk")
        } else {
            ("$NotJunk", "$Junk")
        };
        for op in [
            format!("+FLAGS.SILENT ({on})"),
            format!("-FLAGS.SILENT ({off})"),
        ] {
            let _: Vec<_> = session
                .uid_store(uid_set(uids), op)
                .await?
                .try_collect()
                .await?;
        }
        Ok(())
    }

    /// Keeps a draft in the Drafts folder, made if the account has none.
    /// Returns the folder.
    pub async fn append_draft(&mut self, raw: &[u8]) -> Result<String> {
        let folder = self.folder(FolderRole::Drafts).await?;
        self.session()?
            .append(&folder, Some("(\\Seen \\Draft)"), None, raw)
            .await?;
        Ok(folder)
    }

    /// Deletes messages of one folder for good, without Trash, and forgets
    /// them locally: an earlier copy of a draft.
    pub async fn erase(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        uids: &[u32],
    ) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        let uidplus = self.uidplus;
        self.select_checked(store, account, mailbox).await?;
        // A refusal must say so: forgotten here while kept there, the
        // message would come back at the next sync.
        expunge_only(self.session()?, uids, uidplus).await?;
        lock(store).remove_messages(account, mailbox, uids)?;
        Ok(())
    }

    /// Puts a whole message in one of the account's folders, as read: an
    /// email file imported by the person.
    pub async fn append_to(&mut self, folder: &str, raw: &[u8]) -> Result<()> {
        self.session()?
            .append(folder, Some("(\\Seen)"), None, raw)
            .await?;
        Ok(())
    }

    /// The largest message the server takes in APPEND, when it says
    /// (RFC 7889 APPENDLIMIT).
    pub fn append_limit(&self) -> Option<u64> {
        self.append_limit
    }

    /// Puts a message in `folder` with its flags and, when known, the time
    /// it arrived (`at`, Unix seconds): a message imported from a file.
    pub async fn append_message(
        &mut self,
        folder: &str,
        raw: &[u8],
        flags: Flags,
        at: Option<i64>,
    ) -> Result<()> {
        let mut marks = Vec::new();
        if flags.seen {
            marks.push("\\Seen");
        }
        if flags.flagged {
            marks.push("\\Flagged");
        }
        if flags.answered {
            marks.push("\\Answered");
        }
        let marks = format!("({})", marks.join(" "));
        let date = at.map(|t| format!("\"{}\"", crate::mbox::imap_date_time(t)));
        self.session()?
            .append(folder, Some(&marks), date.as_deref(), raw)
            .await?;
        Ok(())
    }

    /// Files a sent message, already marked as read. Returns the folder.
    pub async fn append_sent(&mut self, raw: &[u8]) -> Result<String> {
        let folder = self.folder(FolderRole::Sent).await?;
        self.session()?
            .append(&folder, Some("(\\Seen)"), None, raw)
            .await?;
        Ok(folder)
    }
}

/// The keyword that carries a snoozed message's time to every device:
/// `$SnoozeUntil-1792310400`.
pub fn snooze_keyword(until: i64) -> String {
    format!("$SnoozeUntil-{until}")
}

/// The snooze time keywords messages of the selected folder carry.
async fn snooze_keywords(session: &mut Session, uids: &[u32]) -> Result<Vec<String>> {
    let fetched: Vec<Fetch> = session
        .uid_fetch(uid_set(uids), "FLAGS")
        .await?
        .try_collect()
        .await?;
    let mut keywords: Vec<String> = fetched
        .iter()
        .flat_map(|f| f.flags())
        .filter_map(|flag| match flag {
            Flag::Custom(k) if k.to_ascii_lowercase().starts_with("$snoozeuntil-") => {
                Some(k.into_owned())
            }
            _ => None,
        })
        .collect();
    keywords.sort();
    keywords.dedup();
    Ok(keywords)
}

/// Whether a folder takes keywords it hasn't seen yet: `\*` in its
/// PERMANENTFLAGS. A server that says nothing is taken at its word.
pub(super) fn keeps_keywords(selected: &async_imap::types::Mailbox) -> bool {
    selected.permanent_flags.is_empty()
        || selected
            .permanent_flags
            .iter()
            .any(|f| matches!(f, Flag::MayCreate))
}
