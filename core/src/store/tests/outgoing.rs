//! The outbox, waiting drafts and read receipts.

use super::{imap_account, msg, queued};
use crate::drafts::DraftCopy;
use crate::model::AccountId;
use crate::outbox::Outgoing;
use crate::signature::Signature;
use crate::smtp::{ready, Draft};
use crate::store::schema::{COMPOSE_OPTIONS, MIGRATIONS};
use crate::store::{Body, MailboxState, Store, WaitingDraft};

/// A copy in `account`'s Drafts, whose UIDVALIDITY is noted as 5.
fn copy(store: &Store, account: AccountId, uid: u32) -> DraftCopy {
    renumber(store, account, 5);
    store.draft_copy(account, "Drafts", uid).unwrap()
}

fn renumber(store: &Store, account: AccountId, uid_validity: u32) {
    let state = MailboxState {
        uid_validity,
        highest_modseq: None,
    };
    store.set_mailbox_state(account, "Drafts", state).unwrap();
}

fn two_accounts() -> (Store, AccountId, AccountId) {
    let store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    let b = store
        .add_account(&imap_account("Home", "b@example.org", "#3451D1"))
        .unwrap();
    (store, a, b)
}

fn waiting(account: AccountId, words: &str, earlier: Option<DraftCopy>) -> WaitingDraft {
    WaitingDraft {
        id: 0,
        account,
        raw: format!("Subject: Plans\r\n\r\n{words}").into_bytes(),
        message_id: format!("<{words}@example.org>"),
        earlier,
        signature: None,
        version: 0,
    }
}

fn message(account: AccountId, saved: Option<DraftCopy>) -> Outgoing {
    let draft = Draft {
        from_email: "me@example.org".into(),
        to: vec!["luca@example.org".into()],
        subject: "Plans".into(),
        ..Draft::default()
    };
    Outgoing {
        account,
        ready: ready(&draft).unwrap(),
        draft,
        saved,
        send_at: None,
        undo: false,
        redirect: false,
    }
}

#[test]
fn a_copy_in_drafts_keeps_its_account_through_the_outbox() {
    let (store, a, b) = two_accounts();
    // Saved in Work, then sent from Home.
    let saved = copy(&store, a, 7);
    let id = store
        .queue_message(&message(b, Some(saved.clone())), None, None, 100)
        .unwrap();
    let back = store.outgoing(id).unwrap().unwrap();
    assert_eq!((back.account, back.saved.as_ref()), (b, Some(&saved)));
    assert!(store.draft_copy_holds(&saved).unwrap());
    // Renumbered, 7 may be another message; nothing known, neither.
    renumber(&store, a, 6);
    assert!(!store.draft_copy_holds(&saved).unwrap());
    let unknown = store.draft_copy(b, "Drafts", 7).unwrap();
    assert!(!store.draft_copy_holds(&unknown).unwrap());
    // Its account gone, the copy is forgotten: the next account added can
    // be given the same number.
    store.remove_account(a).unwrap();
    assert_eq!(store.outgoing(id).unwrap().unwrap().saved, None);
}

#[test]
fn mail_queued_by_an_older_version_names_no_copy() {
    let (store, a, _) = two_accounts();
    let saved = copy(&store, a, 7);
    let id = store.queue_outgoing(&message(a, Some(saved)), 100).unwrap();
    store
        .execute_for_tests("UPDATE outbox SET saved_account = NULL, saved_validity = NULL")
        .unwrap();
    assert_eq!(store.outgoing(id).unwrap().unwrap().saved, None);
}

#[test]
fn sending_a_waiting_draft_takes_its_place_with_the_reminder() {
    let (store, a, b) = two_accounts();
    let earlier = copy(&store, a, 7);
    let w = store
        .keep_waiting_draft(&waiting(a, "one", Some(earlier.clone())), None, 100)
        .unwrap();
    let out = message(b, None);
    let id = store.queue_message(&out, Some(w), Some(900), 200).unwrap();
    assert_eq!(store.outgoing(id).unwrap().unwrap().saved, Some(earlier));
    assert_eq!(store.waiting_draft(w).unwrap(), None);
    let reminders = store.reply_reminders(Some(b)).unwrap();
    assert_eq!(reminders[&(b, out.ready.message_id)], 900);
}

#[test]
fn a_send_that_fails_halfway_leaves_the_draft_and_queues_nothing() {
    // Each of the writes of a send, refused in turn as by a full disk.
    for (table, when) in [
        ("outbox", "INSERT"),
        ("draft_waiting", "DELETE"),
        ("reply_reminder", "INSERT"),
    ] {
        let (store, a, _) = two_accounts();
        let earlier = copy(&store, a, 7);
        let w = store
            .keep_waiting_draft(&waiting(a, "one", Some(earlier)), None, 100)
            .unwrap();
        let before = store.waiting_draft(w).unwrap().unwrap();
        store
            .execute_for_tests(&format!(
                "CREATE TRIGGER full_disk BEFORE {when} ON {table}
                 BEGIN SELECT RAISE(ABORT, 'full'); END"
            ))
            .unwrap();
        let out = message(a, None);
        assert!(store.queue_message(&out, Some(w), Some(900), 200).is_err());
        assert!(store.outbox(None).unwrap().is_empty(), "{table}");
        assert_eq!(store.waiting_draft(w).unwrap(), Some(before), "{table}");
        assert!(store.reply_reminders(None).unwrap().is_empty(), "{table}");
        // Tried again once there is room, it goes in once.
        store.execute_for_tests("DROP TRIGGER full_disk").unwrap();
        store.queue_message(&out, Some(w), Some(900), 300).unwrap();
        assert_eq!(store.outbox(None).unwrap().len(), 1, "{table}");
        assert_eq!(store.waiting_draft(w).unwrap(), None, "{table}");
    }
}

#[test]
fn a_waiting_draft_follows_its_sender_and_counts_its_edits() {
    let (store, a, b) = two_accounts();
    let earlier = copy(&store, a, 7);
    let w = store
        .keep_waiting_draft(&waiting(a, "one", Some(earlier.clone())), None, 100)
        .unwrap();
    let first = store.waiting_draft(w).unwrap().unwrap();
    assert!(store.claim_waiting_draft(&first, "up-1", 100).unwrap());
    // Another upload can't have it, until the first has long gone quiet.
    assert!(!store.claim_waiting_draft(&first, "up-2", 200).unwrap());
    assert!(store.claim_waiting_draft(&first, "up-2", 10_000).unwrap());
    // Edited, from the other account: it waits there now, still in place
    // of the copy in the first.
    let kept = store
        .keep_waiting_draft(&waiting(b, "two", None), Some(w), 10_001)
        .unwrap();
    assert_eq!(kept, w);
    assert!(store.waiting_draft_ids(a).unwrap().is_empty());
    assert_eq!(store.waiting_draft_ids(b).unwrap(), [w]);
    let second = store.waiting_draft(w).unwrap().unwrap();
    assert_eq!(second.earlier, Some(earlier));
    assert!(second.version > first.version);
    // What was uploaded before is no longer it.
    assert!(!store
        .finish_waiting_draft(&first, "up-2", "Drafts")
        .unwrap());
    assert!(!store.claim_waiting_draft(&first, "up-3", 10_002).unwrap());
    assert!(store.claim_waiting_draft(&second, "up-3", 10_002).unwrap());
    store.release_waiting_draft(w, "up-3").unwrap();
    assert!(store.claim_waiting_draft(&second, "up-4", 10_003).unwrap());
    assert!(store
        .finish_waiting_draft(&second, "up-4", "Drafts")
        .unwrap());
    assert_eq!(store.waiting_draft(w).unwrap(), None);
}

#[test]
fn a_draft_that_went_up_is_found_by_the_number_it_waited_with() {
    let (mut store, a, _) = two_accounts();
    let w = store
        .keep_waiting_draft(&waiting(a, "one", None), None, 100)
        .unwrap();
    let d = store.waiting_draft(w).unwrap().unwrap();
    assert!(store.claim_waiting_draft(&d, "up", 100).unwrap());
    assert!(!store.waiting_draft_went_up(w).unwrap());
    assert!(store.finish_waiting_draft(&d, "up", "Drafts").unwrap());
    assert!(store.waiting_draft_went_up(w).unwrap());
    assert_eq!(store.uploaded_draft(w).unwrap(), None, "not seen yet");
    let mut m = msg(a, 31, 1, true);
    m.mailbox = "Drafts".into();
    m.reply.message_id = d.message_id;
    store.upsert_messages(&[m]).unwrap();
    let up = copy(&store, a, 31);
    assert_eq!(store.uploaded_draft(w).unwrap(), Some(up.clone()));
    // Sent from a compose pane that still knows it by that number.
    let id = store
        .queue_message(&message(a, None), Some(w), None, 200)
        .unwrap();
    assert_eq!(store.outgoing(id).unwrap().unwrap().saved, Some(up));
    // The next draft never takes its number.
    let next = store
        .keep_waiting_draft(&waiting(a, "two", None), None, 300)
        .unwrap();
    assert!(next > w);
    store.drop_waiting_draft(next).unwrap();
    let after = store
        .keep_waiting_draft(&waiting(a, "three", None), None, 400)
        .unwrap();
    assert!(after > next);
}

#[test]
fn a_draft_waits_on_the_device_until_it_goes() {
    let store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    let first = WaitingDraft {
        id: 0,
        account: a,
        raw: b"Subject: Mockups\r\n\r\nWe start".to_vec(),
        message_id: "<d1@example.org>".into(),
        earlier: Some(copy(&store, a, 7)),
        signature: Some("none".into()),
        version: 0,
    };
    let id = store.keep_waiting_draft(&first, None, 100).unwrap();
    // Saved again: the same row, still replacing the server's copy.
    let again = WaitingDraft {
        raw: b"Subject: Mockups\r\n\r\nWe start Monday".to_vec(),
        message_id: "<d2@example.org>".into(),
        earlier: None,
        signature: None,
        ..first.clone()
    };
    assert_eq!(store.keep_waiting_draft(&again, Some(id), 200).unwrap(), id);
    assert_eq!(store.waiting_draft_ids(a).unwrap(), [id]);
    let kept = store.waiting_draft(id).unwrap().unwrap();
    assert_eq!(kept.id, id);
    assert_eq!(kept.raw, again.raw);
    assert_eq!(kept.message_id, "<d2@example.org>");
    assert_eq!(kept.earlier, first.earlier);
    assert_eq!(kept.signature, None);
    // A row that went meanwhile is kept anew.
    store.drop_waiting_draft(id).unwrap();
    assert_eq!(store.waiting_draft(id).unwrap(), None);
    let new = store.keep_waiting_draft(&again, Some(id), 300).unwrap();
    assert_eq!(store.waiting_draft_ids(a).unwrap(), [new]);
    store.remove_account(a).unwrap();
    assert!(store.waiting_draft_ids(a).unwrap().is_empty());
}

#[test]
fn outbox_keeps_pictures_and_options_for_edit() {
    use crate::compose_image::{InlineImage, PLACEHOLDER};
    assert!(MIGRATIONS[COMPOSE_OPTIONS - 1].contains("COMPOSE_OPTIONS"));
    let store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    let draft = Draft {
        from_name: "Matteo".into(),
        from_email: "a@example.org".into(),
        to: vec!["luca@example.org".into()],
        subject: "Terrace".into(),
        body: format!("Look:\n{PLACEHOLDER}"),
        images: vec![InlineImage {
            cid: "piuma-img-0-ab@piuma".into(),
            name: "terrace.png".into(),
            mime: "image/png".into(),
            data: vec![0x89, b'P', b'N', b'G'],
        }],
        plain_text: false,
        read_receipt: true,
        high_priority: true,
        ..Draft::default()
    };
    let out = Outgoing {
        account: a,
        ready: ready(&draft).unwrap(),
        draft,
        saved: None,
        send_at: Some(500),
        undo: false,
        redirect: false,
    };
    let id = store.queue_outgoing(&out, 100).unwrap();
    let back = store.outgoing(id).unwrap().unwrap();
    assert_eq!(back.draft.images, out.draft.images);
    assert!(back.draft.read_receipt && back.draft.high_priority);
    assert!(!back.draft.plain_text);
    let plain = Outgoing {
        draft: Draft {
            plain_text: true,
            images: vec![],
            ..out.draft.clone()
        },
        ..out.clone()
    };
    let id = store.queue_outgoing(&plain, 100).unwrap();
    assert!(store.outgoing(id).unwrap().unwrap().draft.plain_text);
}

#[test]
fn outbox_keeps_what_was_written_until_it_goes() {
    use crate::smtp::OutgoingFile;
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    let sig = store
        .save_signature(&Signature {
            account: a,
            label: "Work".into(),
            name: "Matteo".into(),
            ..Default::default()
        })
        .unwrap();
    let draft = Draft {
        from_name: "Matteo".into(),
        from_email: "a@example.org".into(),
        to: vec!["Luca <luca@example.org>".into()],
        bcc: vec!["sara@example.org".into()],
        subject: "Re: Mockup v3".into(),
        body: "Fine on the comments.".into(),
        in_reply_to: Some("<v3@studio.it>".into()),
        references: vec!["<v3@studio.it>".into()],
        files: vec![OutgoingFile {
            name: "notes.txt".into(),
            mime: "text/plain".into(),
            data: b"layout".to_vec(),
        }],
        signature: store.signature(sig).unwrap(),
        ..Draft::default()
    };
    let out = Outgoing {
        account: a,
        ready: ready(&draft).unwrap(),
        draft,
        saved: None,
        send_at: None,
        undo: false,
        redirect: false,
    };
    let first = store.queue_outgoing(&out, 100).unwrap();
    let second = store.queue_outgoing(&out, 200).unwrap();
    assert_eq!(store.outgoing(first).unwrap().as_ref(), Some(&out));
    let waiting = store.outbox(Some(a)).unwrap();
    assert_eq!(
        waiting
            .iter()
            .map(|w| (w.id, w.queued_at))
            .collect::<Vec<_>>(),
        [(first, 100), (second, 200)]
    );
    assert_eq!(waiting[0].subject, "Re: Mockup v3");

    assert!(store.claim_outgoing(first, "me", 300).unwrap());
    store
        .refused_outgoing(first, "me", "550 no such user")
        .unwrap();
    assert_eq!(
        store.outbox(None).unwrap()[0].error.as_deref(),
        Some("550 no such user")
    );
    assert_eq!(
        store.outbox(None).unwrap()[0].state,
        crate::outbox::State::Refused
    );
    assert!(store.take_outgoing(first).unwrap().is_some());
    assert_eq!(store.outgoing(first).unwrap(), None);
    assert_eq!(store.outbox(None).unwrap().len(), 1);

    // Removing the account takes its outbox with it.
    store.remove_account(a).unwrap();
    assert!(store.outbox(None).unwrap().is_empty());
}

#[test]
fn a_redirect_stays_one_in_the_outbox_and_is_retried_as_it_is() {
    let store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "me@example.org", "#2F8F83"))
        .unwrap();
    let raw = b"From: Anna <anna@x.it>\r\nTo: me@example.org\r\nSubject: Plans\r\n\r\nHi\r\n";
    let own = ["me@example.org".to_owned()];
    let (draft, ready) =
        crate::envelope::redirect(raw, "Plans", None, &own, &["bo@x.it".to_owned()], 100).unwrap();
    let out = crate::outbox::Outgoing {
        account: a,
        draft,
        ready,
        saved: None,
        send_at: Some(110),
        undo: true,
        redirect: true,
    };
    let id = store.queue_outgoing(&out, 100).unwrap();
    let plain = queued(&store, a, None);
    // What was kept comes back whole, flag and message as it came
    // (dated when it is to go, as every message sent later).
    let mut kept = out.clone();
    kept.draft.date = out.send_at;
    assert_eq!(store.outgoing(id).unwrap(), Some(kept));
    let rows = store.outbox(Some(a)).unwrap();
    assert_eq!(
        rows.iter().map(|w| (w.id, w.redirect)).collect::<Vec<_>>(),
        [(id, true), (plain, false)]
    );

    // Refused, then tried again: due now, the message unchanged.
    assert!(store.claim_outgoing(id, "me", 200).unwrap());
    assert!(!store.retry_outgoing(id).unwrap(), "a sender holds it");
    store.refused_outgoing(id, "me", "550 no").unwrap();
    assert!(store.retry_outgoing(id).unwrap());
    let again = store.outgoing(id).unwrap().unwrap();
    assert!(again.redirect);
    assert_eq!(again.ready, out.ready);
    assert_eq!((again.send_at, again.undo), (None, false));
    let row = &store.outbox(Some(a)).unwrap()[0];
    assert_eq!(
        (row.state, row.error.as_deref()),
        (crate::outbox::State::Waiting, None)
    );
    assert_eq!(store.due_outgoing(a, 0).unwrap(), [id, plain]);
}

fn queued_receipt(store: &Store, account: AccountId, uid: u32) -> Option<i64> {
    let draft = Draft {
        from_email: "me@example.org".into(),
        to: vec!["julia@example.org".into()],
        subject: "Read: Plans".into(),
        ..Draft::default()
    };
    let out = Outgoing {
        account,
        ready: ready(&draft).unwrap(),
        draft,
        saved: None,
        send_at: None,
        undo: false,
        redirect: false,
    };
    store.queue_receipt(&out, 100, "INBOX", uid).unwrap()
}

#[test]
fn only_one_sender_claims_a_message() {
    let dir = std::env::temp_dir().join(format!(
        "piuma-claim-{}-{}",
        std::process::id(),
        crate::pending::now()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("piuma.db");
    // Two connections to one file, as two processes would have.
    let one = Store::open(&path).unwrap();
    let two = Store::open(&path).unwrap();
    let a = one
        .add_account(&imap_account("Work", "me@example.org", "#2F8F83"))
        .unwrap();
    let id = queued(&one, a, None);
    assert!(one.claim_outgoing(id, "one", 500).unwrap());
    assert!(!two.claim_outgoing(id, "two", 500).unwrap());
    assert!(!one.claim_outgoing(id, "one", 500).unwrap());
    assert_eq!(two.outgoing_state(id).unwrap().as_deref(), Some("sending"));
    // Being sent, it can be neither taken back nor deleted.
    assert!(two.take_outgoing(id).unwrap().is_none());
    assert_eq!(two.outgoing_state(id).unwrap().as_deref(), Some("sending"));
    // Settling needs the claim: the other sender can't.
    two.sent_outgoing(id, "two", true).unwrap();
    assert_eq!(one.outgoing_state(id).unwrap().as_deref(), Some("sending"));
    one.sent_outgoing(id, "one", true).unwrap();
    assert_eq!(two.outgoing_state(id).unwrap(), None);
    drop((one, two));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_claim_left_by_a_dead_sender_becomes_unknown_not_queued() {
    let store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "me@example.org", "#2F8F83"))
        .unwrap();
    let id = queued(&store, a, None);
    assert!(store.claim_outgoing(id, "crashed", 1_000).unwrap());
    // Still fresh: left alone, whoever asks.
    store.expire_claims(a, "me", 1_000 - 600).unwrap();
    assert_eq!(
        store.outgoing_state(id).unwrap().as_deref(),
        Some("sending")
    );
    // Our own claims never expire under us.
    store.expire_claims(a, "crashed", 5_000).unwrap();
    assert_eq!(
        store.outgoing_state(id).unwrap().as_deref(),
        Some("sending")
    );
    store.expire_claims(a, "me", 5_000).unwrap();
    assert_eq!(
        store.outgoing_state(id).unwrap().as_deref(),
        Some("unknown")
    );
    assert!(store.due_outgoing(a, 9_999).unwrap().is_empty());
    assert_eq!(
        store.outbox(None).unwrap()[0].state,
        crate::outbox::State::Unknown
    );
    // The person asks for it to go again: queued, and free to be claimed.
    assert!(store.retry_outgoing(id).unwrap());
    assert_eq!(store.outgoing_claim(id).unwrap(), None);
    assert_eq!(store.due_outgoing(a, 9_999).unwrap(), [id]);
    // The sender that only seemed dead finishes after all: it went, and
    // is not sent a second time.
    store.sent_outgoing(id, "crashed", true).unwrap();
    assert_eq!(store.outgoing_state(id).unwrap(), None);

    // The person can also take it back.
    let id = queued(&store, a, None);
    assert!(store.claim_outgoing(id, "crashed", 1_000).unwrap());
    store.expire_claims(a, "me", 5_000).unwrap();
    assert!(store.take_outgoing(id).unwrap().is_some());
}

#[test]
fn mail_sent_later_is_not_claimed_before_its_time() {
    let store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "me@example.org", "#2F8F83"))
        .unwrap();
    let id = queued(&store, a, Some(2_000));
    assert!(!store.claim_outgoing(id, "me", 1_999).unwrap());
    assert!(store.due_outgoing(a, 1_999).unwrap().is_empty());
    assert!(store.claim_outgoing(id, "me", 2_000).unwrap());
}

fn asking(receipt_to: &str, return_path: &str) -> Body {
    Body {
        text: "Hi".into(),
        asks: crate::mdn::Asks {
            receipt_to: Some(receipt_to.into()),
            return_path: Some(return_path.into()),
            high_priority: true,
            original_recipient: None,
        },
        ..Body::default()
    }
}

#[test]
fn read_receipts_are_offered_once_and_only_when_safe() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    let mut m = msg(a, 1, 100, false);
    m.reply.recipients = "a@example.org".into();
    m.reply.message_id = "<one@example.org>".into();
    store
        .upsert_messages(&[m, msg(a, 2, 101, false), msg(a, 3, 102, false)])
        .unwrap();
    store
        .set_full_body(
            a,
            "INBOX",
            1,
            &asking("julia@example.org", "julia@example.org"),
        )
        .unwrap();
    // Asked for somewhere else than where the mail came back from.
    store
        .set_full_body(
            a,
            "INBOX",
            2,
            &asking("track@other.example", "julia@example.org"),
        )
        .unwrap();
    assert_eq!(
        store.receipt_offered(a, "INBOX", 1).unwrap().as_deref(),
        Some("julia@example.org")
    );
    assert_eq!(store.receipt_offered(a, "INBOX", 2).unwrap(), None);
    assert_eq!(store.receipt_offered(a, "INBOX", 3).unwrap(), None);
    assert!(store.message_asks(a, "INBOX", 1).unwrap().0.high_priority);
    assert!(!store.message_asks(a, "INBOX", 3).unwrap().0.high_priority);
    let (original, from) = store.receipt_original(a, "INBOX", 1).unwrap().unwrap();
    assert_eq!(original.message_id, "<one@example.org>");
    assert_eq!(from.as_deref(), Some("a@example.org"));

    // Sent: not offered again, even when the body is kept again.
    store
        .answer_receipt(a, "INBOX", 1, crate::mdn::Answer::Sent, false)
        .unwrap();
    store
        .set_full_body(
            a,
            "INBOX",
            1,
            &asking("julia@example.org", "julia@example.org"),
        )
        .unwrap();
    assert_eq!(store.receipt_offered(a, "INBOX", 1).unwrap(), None);
    assert_eq!(
        store.message_asks(a, "INBOX", 1).unwrap().1,
        crate::mdn::Answer::Sent
    );

    // "Never" for a sender covers that sender's other mail.
    store
        .set_full_body(
            a,
            "INBOX",
            3,
            &asking("julia@example.org", "julia@example.org"),
        )
        .unwrap();
    assert!(store.receipt_offered(a, "INBOX", 3).unwrap().is_some());
    store
        .answer_receipt(a, "INBOX", 2, crate::mdn::Answer::Declined, true)
        .unwrap();
    assert!(store.receipt_offered(a, "INBOX", 3).unwrap().is_some());
    store
        .answer_receipt(a, "INBOX", 3, crate::mdn::Answer::Declined, true)
        .unwrap();
    let mut again = msg(a, 4, 103, false);
    again.uid = 4;
    store.upsert_messages(&[again]).unwrap();
    store
        .set_full_body(
            a,
            "INBOX",
            4,
            &asking("Julia@Example.org", "julia@example.org"),
        )
        .unwrap();
    assert_eq!(store.receipt_offered(a, "INBOX", 4).unwrap(), None);

    // Never in spam.
    let mut junk = msg(a, 5, 104, false);
    junk.mailbox = "Junk".into();
    store.upsert_messages(&[junk]).unwrap();
    store
        .set_full_body(a, "Junk", 5, &asking("x@example.org", "x@example.org"))
        .unwrap();
    assert_eq!(store.receipt_offered(a, "Junk", 5).unwrap(), None);

    // Nor in the account's spam folder under another name, nor in the
    // trash.
    let mut odd = msg(a, 6, 105, false);
    odd.mailbox = "Werbung".into();
    let mut bin = msg(a, 7, 106, false);
    bin.mailbox = "Papierkorb".into();
    store.upsert_messages(&[odd, bin]).unwrap();
    for (mailbox, uid) in [("Werbung", 6), ("Papierkorb", 7)] {
        store
            .set_full_body(a, mailbox, uid, &asking("x@example.org", "x@example.org"))
            .unwrap();
        assert!(store.receipt_offered(a, mailbox, uid).unwrap().is_some());
    }
    store.set_junk_mailbox(a, Some("Werbung")).unwrap();
    store
        .conn
        .execute(
            "UPDATE message SET folder = 'trash' WHERE mailbox = 'Papierkorb'",
            [],
        )
        .unwrap();
    assert_eq!(store.receipt_offered(a, "Werbung", 6).unwrap(), None);
    assert_eq!(store.receipt_offered(a, "Papierkorb", 7).unwrap(), None);
}

#[test]
fn a_read_receipt_in_the_outbox_is_taken_back_with_its_answer() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    store
        .upsert_messages(&[msg(a, 1, 100, false), msg(a, 2, 101, false)])
        .unwrap();
    for uid in [1, 2] {
        store
            .set_full_body(
                a,
                "INBOX",
                uid,
                &asking("julia@example.org", "julia@example.org"),
            )
            .unwrap();
    }
    // Put in the outbox, its first try failed: answered, so the band
    // doesn't ask again (a second receipt would go too).
    let first = queued_receipt(&store, a, 1).unwrap();
    assert_eq!(store.receipt_offered(a, "INBOX", 1).unwrap(), None);
    // A second answer (another tap, another window) queues nothing.
    assert_eq!(queued_receipt(&store, a, 1), None);
    assert_eq!(store.outbox(Some(a)).unwrap().len(), 1);
    // "Don't send" now takes it back out of the outbox.
    store
        .answer_receipt(a, "INBOX", 1, crate::mdn::Answer::Declined, false)
        .unwrap();
    assert_eq!(store.outgoing(first).unwrap(), None);
    assert_eq!(
        store.message_asks(a, "INBOX", 1).unwrap().1,
        crate::mdn::Answer::Declined
    );

    // Deleted from the Outbox: declined, and not offered again.
    let second = queued_receipt(&store, a, 2).unwrap();
    assert!(store.take_outgoing(second).unwrap().is_some());
    assert_eq!(
        store.message_asks(a, "INBOX", 2).unwrap().1,
        crate::mdn::Answer::Declined
    );
    assert_eq!(store.receipt_offered(a, "INBOX", 2).unwrap(), None);

    // One being sent right now can't be taken back.
    // (Answered as declined above: put back unanswered to try.)
    store
        .conn
        .execute("UPDATE message_asks SET receipt = 0 WHERE uid = 2", [])
        .unwrap();
    let third = queued_receipt(&store, a, 2).unwrap();
    assert!(store.claim_outgoing(third, "me", 200).unwrap());
    store
        .answer_receipt(a, "INBOX", 2, crate::mdn::Answer::Declined, false)
        .unwrap();
    assert!(store.outgoing(third).unwrap().is_some());
    // Another message of the outbox leaves no answer behind.
    store.release_outgoing(third, "me").unwrap();
    assert!(store.take_outgoing(third).unwrap().is_some());
    let other = queued(&store, a, None);
    assert!(store.take_outgoing(other).unwrap().is_some());
    assert_eq!(
        store.message_asks(a, "INBOX", 1).unwrap().1,
        crate::mdn::Answer::Declined
    );
}

#[test]
fn a_message_never_takes_the_number_of_one_before_it() {
    let (store, account, _) = two_accounts();
    let first = store
        .queue_message(&message(account, None), None, None, 100)
        .unwrap();
    store.take_outgoing(first).unwrap().unwrap();
    let second = store
        .queue_message(&message(account, None), None, None, 101)
        .unwrap();
    assert!(second > first);
    // One that isn't queued after all takes nothing away.
    store
        .execute_for_tests(
            "CREATE TRIGGER broken BEFORE INSERT ON outbox
             BEGIN SELECT RAISE(ABORT, 'disk full'); END",
        )
        .unwrap();
    assert!(store
        .queue_message(&message(account, None), None, None, 102)
        .is_err());
    assert_eq!(store.outbox(None).unwrap().len(), 1);
}
