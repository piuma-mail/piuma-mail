//! A draft saved in one account and sent from another, end to end against
//! two servers whose Drafts folders use the same numbers: only the copy in
//! the first account goes, and nothing of the second is touched.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use piuma_core::store::WaitingDraft;
use piuma_core::{Account, AccountId, AccountKind, MailboxState, Security, Server};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use super::connections::{engine, store};
use super::drafting::{discard_draft, open_draft, save_draft};
use super::sending::{
    deliver_outgoing, reopen_outgoing, schedule_message, send_outbox_now, send_with_undo,
};
use super::startup::open_engine;
use super::{now_secs, watchers};
use crate::api::engine::{DeliveryKind, MessageRef, OutgoingMessage};

/// One account's servers: what they were told, and whether they answer.
#[derive(Clone)]
struct Servers {
    commands: Arc<Mutex<Vec<String>>>,
    up: Arc<AtomicBool>,
    reject_append: Arc<AtomicBool>,
}

impl Servers {
    /// The messages erased for good: what UID EXPUNGE named.
    fn erased(&self) -> Vec<String> {
        self.commands
            .lock()
            .unwrap()
            .iter()
            .filter_map(|c| c.strip_prefix("UID EXPUNGE ").map(str::to_owned))
            .collect()
    }

    fn count(&self, start: &str) -> usize {
        let commands = self.commands.lock().unwrap();
        commands.iter().filter(|c| c.starts_with(start)).count()
    }
}

fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// An account on servers of its own, with a message 7 in Drafts.
fn account(email: &str) -> (AccountId, Servers) {
    std::env::set_var("PIUMA_TEST_MEMORY_KEYCHAIN", "1");
    open_engine(":memory:".into()).unwrap();
    let servers = Servers {
        commands: Arc::default(),
        up: Arc::new(AtomicBool::new(true)),
        reject_append: Arc::new(AtomicBool::new(false)),
    };
    let listen = |smtp: bool| {
        let servers = servers.clone();
        let runtime = &engine().unwrap().runtime;
        let listener = runtime.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let port = listener.local_addr().unwrap().port();
        runtime.spawn(async move {
            while let Ok((mut tcp, _)) = listener.accept().await {
                if !servers.up.load(Ordering::SeqCst) {
                    // Hung up on, which mail to read takes for no
                    // connection. Mail to send needs to be told to wait.
                    if smtp {
                        let _ = tcp.write_all(b"421 not now\r\n").await;
                    }
                    continue;
                }
                let servers = servers.clone();
                if smtp {
                    tokio::spawn(smtp_session(tcp, servers));
                } else {
                    tokio::spawn(imap_session(tcp, servers));
                }
            }
        });
        Server {
            host: "127.0.0.1".into(),
            port,
            security: Security::None,
        }
    };
    let (imap, smtp) = (listen(false), listen(true));
    let store = store().unwrap();
    let id = store
        .add_account(&Account {
            id: AccountId(0),
            name: email.into(),
            email: email.into(),
            sender_name: String::new(),
            color: "#3451D1".into(),
            kind: AccountKind::Imap {
                imap,
                smtp,
                username: "me".into(),
            },
        })
        .unwrap();
    let state = MailboxState {
        uid_validity: 5,
        highest_modseq: None,
    };
    store.set_mailbox_state(id, "Drafts", state).unwrap();
    crate::credentials::save(id, "test").unwrap();
    (id, servers)
}

async fn imap_session(tcp: TcpStream, servers: Servers) -> std::io::Result<()> {
    let (read, mut write) = tcp.into_split();
    let mut read = BufReader::new(read);
    write.write_all(b"* OK ready\r\n").await?;
    let mut line = String::new();
    while read.read_line(&mut line).await? > 0 {
        let said = line.trim_end().to_owned();
        line.clear();
        let (tag, command) = said.split_once(' ').unwrap_or((&said, ""));
        servers.commands.lock().unwrap().push(command.to_owned());
        let verb = command.split(' ').next().unwrap_or_default();
        let data = match verb {
            "CAPABILITY" => "* CAPABILITY IMAP4rev1 UIDPLUS\r\n",
            "LIST" => {
                "* LIST (\\HasNoChildren) \"/\" INBOX\r\n\
                 * LIST (\\HasNoChildren \\Drafts) \"/\" Drafts\r\n\
                 * LIST (\\HasNoChildren \\Sent) \"/\" Sent\r\n"
            }
            "SELECT" | "EXAMINE" => {
                "* 0 EXISTS\r\n* OK [UIDVALIDITY 5] valid\r\n* OK [UIDNEXT 100] next\r\n"
            }
            "APPEND" => {
                let size = command.rsplit_once('{').map_or("0", |(_, n)| n);
                let size: usize = size.trim_end_matches(['}', '+']).parse().unwrap_or(0);
                write.write_all(b"+ go on\r\n").await?;
                let mut message = vec![0; size];
                read.read_exact(&mut message).await?;
                read.read_line(&mut line).await?;
                line.clear();
                if servers.reject_append.load(Ordering::SeqCst) {
                    write
                        .write_all(format!("{tag} NO [OVERQUOTA] mailbox full\r\n").as_bytes())
                        .await?;
                    continue;
                }
                ""
            }
            _ => "",
        };
        write
            .write_all(format!("{data}{tag} OK done\r\n").as_bytes())
            .await?;
    }
    Ok(())
}

async fn smtp_session(tcp: TcpStream, servers: Servers) -> std::io::Result<()> {
    let (read, mut write) = tcp.into_split();
    let mut lines = BufReader::new(read).lines();
    write.write_all(b"220 ready\r\n").await?;
    let mut message = false;
    while let Some(line) = lines.next_line().await? {
        let reply = if message {
            if line != "." {
                continue;
            }
            message = false;
            servers.commands.lock().unwrap().push("SENT".into());
            "250 taken\r\n"
        } else if line.starts_with("EHLO") {
            "250-here\r\n250 AUTH PLAIN LOGIN\r\n"
        } else if line.starts_with("AUTH") {
            "235 ok\r\n"
        } else if line.starts_with("DATA") {
            message = true;
            "354 go on\r\n"
        } else {
            "250 ok\r\n"
        };
        write.write_all(reply.as_bytes()).await?;
    }
    Ok(())
}

fn message(from: AccountId, draft: Option<MessageRef>) -> OutgoingMessage {
    OutgoingMessage {
        account_id: from.0,
        from_email: None,
        to: vec!["luca@example.org".into()],
        cc: vec![],
        bcc: vec![],
        subject: "Plans".into(),
        body: "We start Monday.".into(),
        in_reply_to: None,
        references: vec![],
        signature_id: None,
        signature_picked: false,
        files: vec![],
        draft,
        remind_at: None,
        marks: vec![],
        images: vec![],
        plain_text: false,
        read_receipt: false,
        high_priority: false,
    }
}

fn seven(account: AccountId) -> Option<MessageRef> {
    Some(MessageRef {
        account_id: account.0,
        mailbox: "Drafts".into(),
        uid: 7,
    })
}

fn erased_only_in_the_first(a: &Servers, b: &Servers) {
    until("the copy erased", || !a.erased().is_empty());
    assert_eq!(a.erased(), ["7"]);
    assert_eq!(a.count("SENT"), 0);
    assert_eq!(b.count("SENT"), 1);
    assert!(b.erased().is_empty(), "{:?}", b.erased());
    assert_eq!(b.count("UID STORE"), 0);
}

#[test]
fn sent_at_once_from_another_account() {
    let (a, first) = account("now.a@example.org");
    let (b, second) = account("now.b@example.org");
    send_with_undo(message(b, seven(a)), 0).unwrap();
    erased_only_in_the_first(&first, &second);
}

#[test]
fn scheduled_from_another_account() {
    let (a, first) = account("later.a@example.org");
    let (b, second) = account("later.b@example.org");
    let id = schedule_message(message(b, seven(a)), now_secs() + 1).unwrap();
    let kept = store().unwrap().outgoing(id).unwrap().unwrap().saved;
    assert_eq!(kept.unwrap().account, a);
    erased_only_in_the_first(&first, &second);
}

#[test]
fn sent_from_another_account_once_back_online() {
    let (a, first) = account("offline.a@example.org");
    let (b, second) = account("offline.b@example.org");
    let runtime = &engine().unwrap().runtime;
    for s in [&first, &second] {
        s.up.store(false, Ordering::SeqCst);
    }
    // Saved in the first account offline, then again from the second.
    let kept = runtime.block_on(save_draft(message(a, seven(a)))).unwrap();
    assert!(kept.mailbox.is_empty());
    let kept = runtime
        .block_on(save_draft(message(b, Some(kept))))
        .unwrap();
    let row = |id: u32| store().unwrap().waiting_draft(id.into()).unwrap();
    let waiting: WaitingDraft = row(kept.uid).unwrap();
    assert_eq!(waiting.account, b);
    assert_eq!(waiting.earlier.unwrap().account, a);

    let id = send_with_undo(message(b, Some(kept.clone())), 0).unwrap();
    assert!(row(kept.uid).is_none());
    let tried = runtime.block_on(deliver_outgoing(id)).unwrap();
    assert_eq!(tried.kind, DeliveryKind::Waiting);
    assert_eq!(second.count("SENT"), 0);

    for s in [&first, &second] {
        s.up.store(true, Ordering::SeqCst);
    }
    // The try made by the send itself may still hold the account's turn.
    until("sent", || {
        send_outbox_now().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        second.count("SENT") > 0
    });
    erased_only_in_the_first(&first, &second);
}

#[test]
fn a_message_taken_back_still_knows_where_its_copy_is() {
    let (a, first) = account("undo.a@example.org");
    let (b, _) = account("undo.b@example.org");
    let id = send_with_undo(message(b, seven(a)), 600).unwrap();
    let back = reopen_outgoing(id).unwrap();
    assert_eq!(back.account_id, b.0);
    let copy = back.draft.unwrap();
    assert_eq!((copy.account_id, copy.uid), (a.0, 7));
    let runtime = &engine().unwrap().runtime;
    runtime.block_on(discard_draft(copy)).unwrap();
    assert_eq!(first.erased(), ["7"]);
}

#[test]
fn a_send_that_can_not_be_queued_keeps_the_waiting_draft() {
    let (a, servers) = account("broken.a@example.org");
    servers.up.store(false, Ordering::SeqCst);
    let runtime = &engine().unwrap().runtime;
    let kept = runtime.block_on(save_draft(message(a, None))).unwrap();
    // No one to send to: refused before anything is written.
    let nobody = OutgoingMessage {
        to: vec![],
        ..message(a, Some(kept.clone()))
    };
    assert!(send_with_undo(nobody, 0).is_err());
    let store = store().unwrap();
    assert!(store.waiting_draft(kept.uid.into()).unwrap().is_some());
    assert!(store.outbox(Some(a)).unwrap().is_empty());
    drop(store);
    watchers::stop_watching(a);
}

#[test]
fn a_waiting_draft_opens_in_the_account_it_moved_to() {
    let (a, first) = account("moved.a@example.org");
    let (b, second) = account("moved.b@example.org");
    for s in [&first, &second] {
        s.up.store(false, Ordering::SeqCst);
    }
    let runtime = &engine().unwrap().runtime;
    let listed = runtime.block_on(save_draft(message(a, None))).unwrap();
    let moved = runtime
        .block_on(save_draft(message(b, Some(listed.clone()))))
        .unwrap();
    assert_eq!(moved.uid, listed.uid);
    // The row in the list still names the first account, which may not
    // even open any more.
    crate::credentials::forget(a);
    let open = runtime.block_on(open_draft(listed)).unwrap();
    assert_eq!(open.account_id, b.0);
    assert_eq!(open.draft.unwrap().account_id, b.0);
    assert_eq!(open.body, "We start Monday.");
}

#[test]
fn a_draft_rejected_by_the_server_is_kept_on_this_device() {
    let (a, servers) = account("quota.a@example.org");
    servers.reject_append.store(true, Ordering::SeqCst);
    let runtime = &engine().unwrap().runtime;
    let kept = runtime.block_on(save_draft(message(a, None))).unwrap();
    assert!(kept.mailbox.is_empty());
    let waiting = store()
        .unwrap()
        .waiting_draft(kept.uid.into())
        .unwrap()
        .expect("draft kept locally after server refusal");
    assert_eq!(waiting.account, a);
    let open = runtime.block_on(open_draft(kept.clone())).unwrap();
    assert_eq!(open.body, "We start Monday.");

    // Once the server accepts drafts again, the waiting draft uploads.
    servers.reject_append.store(false, Ordering::SeqCst);
    until("draft uploaded", || {
        send_outbox_now().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        store()
            .unwrap()
            .waiting_draft(kept.uid.into())
            .unwrap()
            .is_none()
    });
    assert!(servers.count("APPEND") >= 2);
}

#[test]
fn a_draft_without_credentials_is_kept_on_this_device_and_unclaimed() {
    let (a, _servers) = account("locked.a@example.org");
    crate::credentials::forget(a);
    let runtime = &engine().unwrap().runtime;
    let first = runtime.block_on(save_draft(message(a, None))).unwrap();
    assert!(first.mailbox.is_empty());
    // Saving again while still signed out updates the waiting draft and
    // leaves no stale upload claim behind.
    let mut edited = message(a, Some(first.clone()));
    edited.body = "We start Tuesday.".into();
    let second = runtime.block_on(save_draft(edited)).unwrap();
    assert_eq!(second.uid, first.uid);
    let waiting = store()
        .unwrap()
        .waiting_draft(second.uid.into())
        .unwrap()
        .expect("waiting draft still kept");
    assert!(
        store()
            .unwrap()
            .claim_waiting_draft(&waiting, "next-upload", now_secs())
            .unwrap(),
        "waiting draft must not stay claimed after missing credentials"
    );
    let open = runtime.block_on(open_draft(second)).unwrap();
    assert_eq!(open.body, "We start Tuesday.");
}
