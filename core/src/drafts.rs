//! Drafts and their copies: where a draft is saved on a server, the drafts
//! that waited on this device going up, and the copies that go once a
//! message is sent or saved again.
//!
//! Erasing a copy is for good, without Trash, so a copy always names its
//! account ([DraftCopy]) and is erased only while it surely is the same
//! message; in doubt it stays, which costs an extra draft at most.

use std::future::Future;
use std::sync::Mutex;

use crate::model::{AccountId, Folder};
use crate::remote::{Remote, RemoteError};
use crate::store::{Store, StoreError, WaitingDraft};

type Result<T> = std::result::Result<T, RemoteError>;

/// A draft's copy on a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftCopy {
    /// The account it is in: not always the one the message goes from,
    /// whose sender may have been changed after saving.
    pub account: AccountId,
    pub mailbox: String,
    pub uid: u32,
    /// The folder's UIDVALIDITY when this was noted. Another one, or none
    /// known, means the UID may name another message by now.
    pub uid_validity: Option<u32>,
}

/// The Drafts folder of one account: [ServerDrafts] for real accounts, a
/// script in tests.
pub trait DraftsFolder {
    /// Saves a draft and returns the folder it is in.
    fn append(&mut self, raw: &[u8]) -> impl Future<Output = Result<String>> + Send;

    /// Deletes one message for good.
    fn erase(&mut self, mailbox: &str, uid: u32) -> impl Future<Output = Result<()>> + Send;

    /// Reads a folder again, so what was just saved in it is known here.
    fn look(&mut self, mailbox: &str) -> impl Future<Output = Result<()>> + Send;
}

/// An account's Drafts on its server.
pub struct ServerDrafts<'a> {
    pub conn: &'a mut Remote,
    pub store: &'a Mutex<Store>,
    pub account: AccountId,
}

impl DraftsFolder for ServerDrafts<'_> {
    async fn append(&mut self, raw: &[u8]) -> Result<String> {
        self.conn.append_draft(raw).await
    }

    async fn erase(&mut self, mailbox: &str, uid: u32) -> Result<()> {
        self.conn
            .erase(self.store, self.account, mailbox, &[uid])
            .await
    }

    async fn look(&mut self, mailbox: &str) -> Result<()> {
        self.conn
            .sync_mailbox(self.store, self.account, mailbox)
            .await?;
        Ok(())
    }
}

/// What became of the drafts that waited here ([upload_waiting]).
#[derive(Debug, Default)]
pub struct Uploaded {
    /// Where each draft that went up is now, with the signature picked by
    /// hand for it.
    pub saved: Vec<(DraftCopy, Option<String>)>,
    /// Earlier copies kept in other accounts, to erase there.
    pub elsewhere: Vec<DraftCopy>,
    /// Why it stopped before the end; the rest goes on waiting.
    pub stopped: Option<RemoteError>,
}

/// Puts an account's drafts that waited on this device in its Drafts
/// folder, each in place of its earlier copy, as the upload `me` (a name
/// no other upload has).
///
/// The person can go on writing meanwhile, or delete or send the draft:
/// one that is no longer what was uploaded keeps waiting as it is now (or
/// stays gone), and the copy just made of what it was is taken back.
pub async fn upload_waiting(
    store: &Mutex<Store>,
    account: AccountId,
    folder: &mut impl DraftsFolder,
    me: &str,
) -> Uploaded {
    let mut done = Uploaded::default();
    if let Err(e) = upload_all(store, account, folder, me, &mut done).await {
        done.stopped = Some(e);
    }
    done
}

async fn upload_all(
    store: &Mutex<Store>,
    account: AccountId,
    folder: &mut impl DraftsFolder,
    me: &str,
    done: &mut Uploaded,
) -> Result<()> {
    let waiting = lock(store).waiting_draft_ids(account)?;
    let mut went = Vec::new();
    let mut outdated = Vec::new();
    let mut into = None;
    let mut stopped = None;
    for id in waiting {
        // One whole message at a time: with their files, all of them
        // together could take more memory than the device has.
        let d = {
            let store = lock(store);
            // Gone, or another account's, since the numbers were read.
            let Some(d) = store.waiting_draft(id)?.filter(|d| d.account == account) else {
                continue;
            };
            if !store.claim_waiting_draft(&d, me, crate::pending::now())? {
                continue;
            }
            d
        };
        let _claim = UploadClaim::new(store, d.id, me);
        let mailbox = match folder.append(&d.raw).await {
            Ok(mailbox) => mailbox,
            Err(e) => {
                // What went before it is still settled below.
                stopped = Some(e);
                break;
            }
        };
        into = Some(mailbox.clone());
        if !lock(store).finish_waiting_draft(&d, me, &mailbox)? {
            outdated.push(d.message_id);
            continue;
        }
        match &d.earlier {
            Some(c) if c.account == account => {
                erase_copies(store, account, std::slice::from_ref(c), folder).await;
            }
            Some(c) => done.elsewhere.push(c.clone()),
            None => {}
        }
        went.push((d.message_id, d.signature));
    }
    if let Some(mailbox) = into {
        lock(store).set_folder_role(account, Folder::Drafts, &mailbox)?;
        folder.look(&mailbox).await?;
        for message_id in outdated {
            if let Some(copy) = copy_with_id(store, account, &mailbox, &message_id)? {
                erase_copies(store, account, &[copy], folder).await;
            }
        }
        for (message_id, signature) in went {
            if let Some(copy) = copy_with_id(store, account, &mailbox, &message_id)? {
                done.saved.push((copy, signature));
            }
        }
    }
    match stopped {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// A draft saved on its server ([save]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub mailbox: String,
    /// None when the server doesn't show it yet.
    pub uid: Option<u32>,
    /// Whether it took the place of its earlier copy. Not when the draft
    /// it was written in was deleted or sent meanwhile: whoever took it
    /// has that copy too.
    pub replaced: bool,
}

/// Saves the draft `raw` on the server in place of `earlier`, when that is
/// in the same account (elsewhere, it is the caller's to erase). `held` is
/// the draft waiting on this device it was written in, with the upload that
/// claimed it: it stops waiting once the server has it.
pub async fn save(
    store: &Mutex<Store>,
    account: AccountId,
    folder: &mut impl DraftsFolder,
    raw: &[u8],
    message_id: &str,
    earlier: Option<&DraftCopy>,
    held: Option<(&WaitingDraft, &str)>,
) -> Result<Saved> {
    let mailbox = folder.append(raw).await?;
    let replaced = match held {
        Some((d, me)) => lock(store).finish_waiting_draft(d, me, &mailbox)?,
        None => true,
    };
    if let Some(c) = earlier.filter(|_| replaced) {
        erase_copies(store, account, std::slice::from_ref(c), folder).await;
    }
    lock(store).set_folder_role(account, Folder::Drafts, &mailbox)?;
    folder.look(&mailbox).await?;
    let uid = lock(store).uid_of(account, &mailbox, message_id)?;
    Ok(Saved {
        mailbox,
        uid,
        replaced,
    })
}

/// Erases the copies that are in `account`, whose Drafts `folder` is;
/// copies in other accounts, and those that may name another message by
/// now, are left alone. A copy that can't be erased stays: an extra draft,
/// nothing lost.
pub async fn erase_copies(
    store: &Mutex<Store>,
    account: AccountId,
    copies: &[DraftCopy],
    folder: &mut impl DraftsFolder,
) {
    for c in copies.iter().filter(|c| c.account == account) {
        if !lock(store).draft_copy_holds(c).unwrap_or(false) {
            log("a draft's copy was left: its folder was renumbered");
            continue;
        }
        if let Err(e) = folder.erase(&c.mailbox, c.uid).await {
            log(&format!("a draft's copy was left: {e}"));
        }
    }
}

/// `copies` by the account each is in, in the order the accounts come.
pub fn by_account(copies: Vec<DraftCopy>) -> Vec<(AccountId, Vec<DraftCopy>)> {
    let mut all: Vec<(AccountId, Vec<DraftCopy>)> = Vec::new();
    for c in copies {
        match all.iter_mut().find(|(a, _)| *a == c.account) {
            Some((_, of)) => of.push(c),
            None => all.push((c.account, vec![c])),
        }
    }
    all
}

/// The claim an upload holds on a waiting draft, let go of however the
/// upload ends (done, failed, cancelled), so the draft can be tried again.
pub struct UploadClaim<'a> {
    store: &'a Mutex<Store>,
    id: i64,
    me: &'a str,
}

impl<'a> UploadClaim<'a> {
    pub fn new(store: &'a Mutex<Store>, id: i64, me: &'a str) -> Self {
        UploadClaim { store, id, me }
    }
}

impl Drop for UploadClaim<'_> {
    fn drop(&mut self) {
        lock(self.store)
            .release_waiting_draft(self.id, self.me)
            .ok();
    }
}

fn copy_with_id(
    store: &Mutex<Store>,
    account: AccountId,
    mailbox: &str,
    message_id: &str,
) -> std::result::Result<Option<DraftCopy>, StoreError> {
    if message_id.is_empty() {
        return Ok(None);
    }
    let store = lock(store);
    match store.uid_of(account, mailbox, message_id)? {
        Some(uid) => Ok(Some(store.draft_copy(account, mailbox, uid)?)),
        None => Ok(None),
    }
}

fn log(what: &str) {
    crate::feedback::log(crate::feedback::Level::Warn, "drafts", what);
}

fn lock(store: &Mutex<Store>) -> std::sync::MutexGuard<'_, Store> {
    store.lock().unwrap_or_else(|e| e.into_inner())
}
