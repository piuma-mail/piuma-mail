//! Drafts that waited on this device going up while the person goes on
//! writing, deletes them or sends them, against a scripted Drafts folder.

use std::sync::Mutex;

use piuma_core::drafts::{self, DraftCopy, DraftsFolder, Uploaded};
use piuma_core::imap::ImapError;
use piuma_core::model::ReplyInfo;
use piuma_core::outbox::Outgoing;
use piuma_core::remote::RemoteError;
use piuma_core::smtp::{ready, Draft};
use piuma_core::store::WaitingDraft;
use piuma_core::{
    Account, AccountId, AccountKind, Flags, ListInfo, MailboxState, MessageSummary, Security,
    Server, Store,
};

fn account(email: &str) -> Account {
    let server = |port| Server {
        host: "127.0.0.1".into(),
        port,
        security: Security::None,
    };
    Account {
        id: AccountId(0),
        name: email.into(),
        email: email.into(),
        sender_name: String::new(),
        color: "#2F8F83".into(),
        kind: AccountKind::Imap {
            imap: server(143),
            smtp: server(25),
            username: "me".into(),
        },
    }
}

fn store() -> (Mutex<Store>, AccountId, AccountId) {
    let store = Store::open_in_memory().unwrap();
    let a = store.add_account(&account("a@example.org")).unwrap();
    let b = store.add_account(&account("b@example.org")).unwrap();
    for id in [a, b] {
        let state = MailboxState {
            uid_validity: 1,
            highest_modseq: None,
        };
        store.set_mailbox_state(id, "Drafts", state).unwrap();
    }
    (Mutex::new(store), a, b)
}

fn draft(account: AccountId, words: &str, earlier: Option<DraftCopy>) -> WaitingDraft {
    WaitingDraft {
        id: 0,
        account,
        raw: words.as_bytes().to_vec(),
        message_id: format!("<{words}@example.org>"),
        earlier,
        signature: None,
        version: 0,
    }
}

/// What the person does while a draft is on its way up.
type Meanwhile<'a> = Box<dyn FnMut(&Store) + Send + 'a>;

/// A Drafts folder in memory: what is in it, by UID.
struct Scripted<'a> {
    store: &'a Mutex<Store>,
    account: AccountId,
    here: Vec<(u32, String)>,
    next: u32,
    meanwhile: Option<Meanwhile<'a>>,
    offline: bool,
}

impl<'a> Scripted<'a> {
    fn new(store: &'a Mutex<Store>, account: AccountId, here: &[(u32, &str)]) -> Self {
        Scripted {
            store,
            account,
            here: here.iter().map(|(u, w)| (*u, w.to_string())).collect(),
            next: 100,
            meanwhile: None,
            offline: false,
        }
    }

    fn during(mut self, what: impl FnMut(&Store) + Send + 'a) -> Self {
        self.meanwhile = Some(Box::new(what));
        self
    }

    fn words(&self) -> Vec<&str> {
        self.here.iter().map(|(_, w)| w.as_str()).collect()
    }
}

impl DraftsFolder for Scripted<'_> {
    async fn append(&mut self, raw: &[u8]) -> Result<String, RemoteError> {
        if self.offline {
            return Err(ImapError::TimedOut.into());
        }
        let words = String::from_utf8(raw.to_vec()).unwrap();
        self.here.push((self.next, words));
        self.next += 1;
        if let Some(what) = &mut self.meanwhile {
            what(&self.store.lock().unwrap());
        }
        Ok("Drafts".into())
    }

    async fn erase(&mut self, _mailbox: &str, uid: u32) -> Result<(), RemoteError> {
        self.here.retain(|(u, _)| *u != uid);
        Ok(())
    }

    async fn look(&mut self, mailbox: &str) -> Result<(), RemoteError> {
        let rows: Vec<MessageSummary> = self
            .here
            .iter()
            .map(|(uid, words)| MessageSummary {
                account: self.account,
                mailbox: mailbox.into(),
                uid: *uid,
                from_name: String::new(),
                from_email: "me@example.org".into(),
                to: String::new(),
                subject: words.clone(),
                preview: String::new(),
                received_at: 1,
                flags: Flags::default(),
                reply: ReplyInfo {
                    message_id: format!("<{words}@example.org>"),
                    ..ReplyInfo::default()
                },
                list: ListInfo::default(),
            })
            .collect();
        self.store.lock().unwrap().upsert_messages(&rows)?;
        Ok(())
    }
}

async fn upload(folder: &mut Scripted<'_>) -> Uploaded {
    let (store, account) = (folder.store, folder.account);
    drafts::upload_waiting(store, account, folder, "me").await
}

#[tokio::test]
async fn a_draft_goes_up_in_place_of_its_earlier_copy() {
    let (store, a, _) = store();
    let id = {
        let s = store.lock().unwrap();
        let earlier = s.draft_copy(a, "Drafts", 7).unwrap();
        s.keep_waiting_draft(&draft(a, "new", Some(earlier)), None, 1)
            .unwrap()
    };
    let mut folder = Scripted::new(&store, a, &[(7, "old"), (8, "other")]);
    let up = upload(&mut folder).await;
    assert!(up.stopped.is_none());
    assert_eq!(folder.words(), ["other", "new"]);
    assert_eq!(up.saved[0].0.uid, 100);
    let s = store.lock().unwrap();
    assert!(s.waiting_draft_ids(a).unwrap().is_empty());
    assert_eq!(s.uploaded_draft(id).unwrap().unwrap().uid, 100);
}

#[tokio::test]
async fn words_written_during_the_upload_go_on_waiting() {
    let (store, a, _) = store();
    let id = {
        let s = store.lock().unwrap();
        let earlier = s.draft_copy(a, "Drafts", 7).unwrap();
        s.keep_waiting_draft(&draft(a, "one", Some(earlier)), None, 1)
            .unwrap()
    };
    let mut folder = Scripted::new(&store, a, &[(7, "old")]).during(|s| {
        s.keep_waiting_draft(&draft(a, "two", None), Some(id), 2)
            .unwrap();
    });
    let up = upload(&mut folder).await;
    // The copy of what it was is taken back; the one before stays until
    // the newest is up.
    assert!(up.saved.is_empty());
    assert_eq!(folder.words(), ["old"]);
    let kept = store.lock().unwrap().waiting_draft(id).unwrap().unwrap();
    assert_eq!(kept.raw, b"two");

    folder.meanwhile = None;
    let up = upload(&mut folder).await;
    assert_eq!(up.saved.len(), 1);
    assert_eq!(folder.words(), ["two"]);
}

#[tokio::test]
async fn a_draft_deleted_during_the_upload_stays_deleted() {
    let (store, a, _) = store();
    let id = store
        .lock()
        .unwrap()
        .keep_waiting_draft(&draft(a, "scrap", None), None, 1)
        .unwrap();
    let mut folder = Scripted::new(&store, a, &[(7, "other")]).during(|s| {
        s.drop_waiting_draft(id).unwrap();
    });
    let up = upload(&mut folder).await;
    assert!(up.saved.is_empty());
    assert_eq!(folder.words(), ["other"]);
}

#[tokio::test]
async fn a_draft_sent_during_the_upload_leaves_its_copy_to_the_outbox() {
    let (store, a, b) = store();
    let id = {
        let s = store.lock().unwrap();
        let earlier = s.draft_copy(a, "Drafts", 7).unwrap();
        s.keep_waiting_draft(&draft(a, "one", Some(earlier)), None, 1)
            .unwrap()
    };
    let written = Draft {
        from_email: "b@example.org".into(),
        to: vec!["luca@example.org".into()],
        ..Draft::default()
    };
    let out = Outgoing {
        account: b,
        ready: ready(&written).unwrap(),
        draft: written,
        saved: None,
        send_at: None,
        undo: false,
        redirect: false,
    };
    let mut folder = Scripted::new(&store, a, &[(7, "old")]).during(|s| {
        s.queue_message(&out, Some(id), None, 2).unwrap();
    });
    upload(&mut folder).await;
    // Undone, the message still finds its earlier copy.
    assert_eq!(folder.words(), ["old"]);
    let s = store.lock().unwrap();
    let queued = s.outbox(None).unwrap().remove(0).id;
    let saved = s.outgoing(queued).unwrap().unwrap().saved.unwrap();
    assert_eq!((saved.account, saved.uid), (a, 7));
}

#[tokio::test]
async fn a_draft_moved_to_another_account_goes_up_there_only() {
    let (store, a, b) = store();
    let id = {
        let s = store.lock().unwrap();
        let earlier = s.draft_copy(a, "Drafts", 7).unwrap();
        s.keep_waiting_draft(&draft(a, "one", Some(earlier)), None, 1)
            .unwrap()
    };
    let mut from = Scripted::new(&store, a, &[(7, "old")]).during(|s| {
        s.keep_waiting_draft(&draft(b, "two", None), Some(id), 2)
            .unwrap();
    });
    upload(&mut from).await;
    assert_eq!(from.words(), ["old"]);
    // The same number in the other account is another message.
    let mut to = Scripted::new(&store, b, &[(7, "a stranger")]);
    let up = upload(&mut to).await;
    assert_eq!(to.words(), ["a stranger", "two"]);
    let left = &up.elsewhere[0];
    assert_eq!((left.account, left.uid), (a, 7));
    drafts::erase_copies(&store, b, &up.elsewhere, &mut to).await;
    assert_eq!(to.words(), ["a stranger", "two"], "not its account");
    drafts::erase_copies(&store, a, &up.elsewhere, &mut from).await;
    assert!(from.words().is_empty());
}

#[tokio::test]
async fn an_upload_that_fails_or_is_cancelled_can_be_tried_again() {
    let (store, a, _) = store();
    store
        .lock()
        .unwrap()
        .keep_waiting_draft(&draft(a, "one", None), None, 1)
        .unwrap();
    let mut folder = Scripted::new(&store, a, &[]);
    folder.offline = true;
    assert!(upload(&mut folder).await.stopped.unwrap().is_offline());

    /// Never answers.
    struct Stuck;
    impl DraftsFolder for Stuck {
        async fn append(&mut self, _raw: &[u8]) -> Result<String, RemoteError> {
            std::future::pending().await
        }
        async fn erase(&mut self, _mailbox: &str, _uid: u32) -> Result<(), RemoteError> {
            Ok(())
        }
        async fn look(&mut self, _mailbox: &str) -> Result<(), RemoteError> {
            Ok(())
        }
    }
    let mut stuck = Stuck;
    let cut = tokio::time::timeout(
        std::time::Duration::from_millis(20),
        drafts::upload_waiting(&store, a, &mut stuck, "stuck"),
    );
    assert!(cut.await.is_err());

    folder.offline = false;
    assert_eq!(upload(&mut folder).await.saved.len(), 1);
    assert_eq!(folder.words(), ["one"]);
}

#[tokio::test]
async fn a_copy_in_a_renumbered_folder_is_left_alone() {
    let (store, a, _) = store();
    let noted = store.lock().unwrap().draft_copy(a, "Drafts", 7).unwrap();
    let mut folder = Scripted::new(&store, a, &[(7, "another by now")]);
    let state = MailboxState {
        uid_validity: 2,
        highest_modseq: None,
    };
    store
        .lock()
        .unwrap()
        .set_mailbox_state(a, "Drafts", state)
        .unwrap();
    drafts::erase_copies(&store, a, &[noted], &mut folder).await;
    assert_eq!(folder.words(), ["another by now"]);
}

#[tokio::test]
async fn a_save_from_compose_replaces_what_waited() {
    let (store, a, _) = store();
    let (id, held) = {
        let s = store.lock().unwrap();
        let earlier = s.draft_copy(a, "Drafts", 7).unwrap();
        let id = s
            .keep_waiting_draft(&draft(a, "one", Some(earlier)), None, 1)
            .unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let held = s
            .take_waiting_draft(id, &draft(a, "two", None), "save", now)
            .unwrap()
            .unwrap();
        (id, held)
    };
    let mut folder = Scripted::new(&store, a, &[(7, "old")]);
    // An upload of what waited can't take it in between.
    assert!(upload(&mut folder).await.saved.is_empty());
    let saved = drafts::save(
        &store,
        a,
        &mut folder,
        &held.raw,
        &held.message_id,
        held.earlier.as_ref(),
        Some((&held, "save")),
    )
    .await
    .unwrap();
    assert!(saved.replaced);
    assert_eq!(saved.uid, Some(100));
    assert_eq!(folder.words(), ["two"]);
    assert_eq!(store.lock().unwrap().waiting_draft(id).unwrap(), None);
}

/// Each draft is read when its turn comes, not all of them ahead: what is
/// written in one while another goes up is what goes up.
#[tokio::test]
async fn drafts_are_read_one_at_a_time() {
    let (store, a, b) = store();
    let ids: Vec<i64> = {
        let s = store.lock().unwrap();
        ["one", "two", "three", "four"]
            .iter()
            .map(|words| {
                s.keep_waiting_draft(&draft(a, words, None), None, 1)
                    .unwrap()
            })
            .collect()
    };
    let mut folder = Scripted::new(&store, a, &[]).during({
        let mut first = true;
        let ids = ids.clone();
        move |s| {
            if std::mem::take(&mut first) {
                // The second is edited, the third deleted, the fourth
                // moved to another account.
                s.keep_waiting_draft(&draft(a, "newer", None), Some(ids[1]), 2)
                    .unwrap();
                s.drop_waiting_draft(ids[2]).unwrap();
                s.keep_waiting_draft(&draft(b, "elsewhere", None), Some(ids[3]), 2)
                    .unwrap();
            }
        }
    });
    let up = upload(&mut folder).await;
    assert!(up.stopped.is_none());
    assert_eq!(folder.words(), ["one", "newer"]);
    assert_eq!(up.saved.len(), 2);
    let s = store.lock().unwrap();
    assert!(s.waiting_draft_ids(a).unwrap().is_empty());
    assert_eq!(s.waiting_draft_ids(b).unwrap(), [ids[3]]);
}
