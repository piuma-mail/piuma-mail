//! Bodies, attachments and previews.

use rusqlite::params;

use super::{imap_account, msg};
use crate::model::{Folder, MessageSummary};
use crate::store::schema::{CLEAN_PREVIEWS, MIGRATIONS};
use crate::store::{Attachment, Body, InlineImage, PrivacyCounts, Store};

#[test]
fn body_media_remain_files_after_full_body_refresh() {
    let image = "Content-Type: image/jpeg; name=IMG_0001.jpg\r\nContent-Disposition: inline; filename=IMG_0001.jpg\r\n\r\nphoto";
    let unnamed = "Content-Type: image/jpeg\r\n\r\nphoto";
    let mixed = |media: &str| {
        format!("Content-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\nBefore\r\n--x\r\n{media}\r\n--x\r\nContent-Type: text/plain\r\n\r\nAfter\r\n--x--\r\n")
    };
    for raw in [
        mixed(image),
        mixed(unnamed),
        "Content-Type: image/png\r\n\r\nphoto".into(),
    ] {
        let mut store = Store::open_in_memory().unwrap();
        let a = store
            .add_account(&imap_account("Work", "me@example.org", "#2F8F83"))
            .unwrap();
        store.upsert_messages(&[msg(a, 1, 100, true)]).unwrap();
        let body = crate::imap::parse_body(raw.as_bytes());
        assert_eq!(body.attachments.len(), 1, "{raw}");
        store.set_full_body(a, "INBOX", 1, &body).unwrap();
        let files = store.attachments(a, "INBOX", 1).unwrap();
        assert_eq!(files, body.attachments);
        assert_eq!(
            crate::imap::attachment_data(raw.as_bytes(), files[0].part).unwrap(),
            b"photo"
        );
        let legacy = crate::imap::LEGACY_PART_ID
            | if raw.starts_with("Content-Type: multipart") {
                2
            } else {
                0
            };
        assert_eq!(
            crate::imap::attachment_data(raw.as_bytes(), legacy).unwrap(),
            b"photo"
        );
    }
}

#[test]
fn historical_download_preserves_siblings_and_remembers_gone() {
    let raw = b"Content-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=one.pdf\r\n\r\none\r\n--x\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=two.pdf\r\n\r\ntwo\r\n--x--\r\n";
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "me@example.org", "#2F8F83"))
        .unwrap();
    store.upsert_messages(&[msg(a, 1, 100, true)]).unwrap();
    let mut body = crate::imap::parse_body(raw);
    for f in &mut body.attachments {
        f.part |= crate::imap::LEGACY_PART_ID;
    }
    store.set_full_body(a, "INBOX", 1, &body).unwrap();
    // A cache write would now fail. Downloading does not need one.
    store.conn.execute_batch("CREATE TRIGGER refuse_body BEFORE INSERT ON message_body BEGIN SELECT RAISE(FAIL, 'cache unavailable'); END;").unwrap();
    assert!(store.set_full_body(a, "INBOX", 1, &body).is_err());
    for (file, expected) in body.attachments.iter().zip([b"one", b"two"]) {
        let held = store.attachment(a, "INBOX", 1, file.part).unwrap().unwrap();
        assert_eq!(
            crate::remote::resolve_historical_attachment(&store, a, "INBOX", 1, &held, raw)
                .unwrap(),
            expected
        );
    }
    assert_eq!(store.attachments(a, "INBOX", 1).unwrap(), body.attachments);
    let mut wrong = body.attachments[0].clone();
    wrong.name = "different.pdf".into();
    assert!(
        crate::remote::resolve_historical_attachment(&store, a, "INBOX", 1, &wrong, raw).is_err()
    );
    assert!(store
        .attachment_unavailable(a, "INBOX", 1, wrong.part)
        .unwrap());
    let mut wrong_mime = body.attachments[1].clone();
    wrong_mime.mime = "message/rfc822".into();
    assert!(
        crate::remote::resolve_historical_attachment(&store, a, "INBOX", 1, &wrong_mime, raw)
            .is_err()
    );
    // Missing parts also leave a persistent tombstone.
    assert!(crate::remote::resolve_historical_attachment(
        &store,
        a,
        "INBOX",
        1,
        &body.attachments[1],
        b"Subject: no files\r\n\r\ntext"
    )
    .is_err());
    assert!(store
        .attachment_unavailable(a, "INBOX", 1, body.attachments[1].part)
        .unwrap());
    store
        .conn
        .execute_batch("DROP TRIGGER refuse_body")
        .unwrap();
    store
        .set_full_body(a, "INBOX", 1, &crate::imap::parse_body(raw))
        .unwrap();
    assert!(!store
        .attachment_unavailable(a, "INBOX", 1, body.attachments[1].part)
        .unwrap());
}

#[test]
fn blank_forward_subject_keeps_outline_section() {
    let raw = b"Content-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: message/rfc822\r\n\r\nSubject:   \r\n\r\nForwarded\r\n--x--\r\n";
    let body = crate::imap::parse_body(raw);
    assert_eq!(body.attachments[0].name, "message.eml");
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "me@example.org", "#2F8F83"))
        .unwrap();
    store.upsert_messages(&[msg(a, 1, 100, true)]).unwrap();
    let mut outline = body.clone();
    outline.attachments[0].section = Some("1".into());
    store.set_full_body(a, "INBOX", 1, &outline).unwrap();
    // Seed the address normally supplied by BODYSTRUCTURE.
    store
        .conn
        .execute("UPDATE attachment SET section = '1'", [])
        .unwrap();
    store.set_full_body(a, "INBOX", 1, &body).unwrap();
    assert_eq!(
        store.attachments(a, "INBOX", 1).unwrap()[0]
            .section
            .as_deref(),
        Some("1")
    );
}

#[test]
fn a_body_keeps_whether_its_sender_is_verified() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    store
        .upsert_messages(&[msg(a, 1, 100, false), msg(a, 2, 200, false)])
        .unwrap();
    let raw = b"Authentication-Results: mx.example.org; dmarc=pass header.from=bank.example\r\n\
From: <help@bank.example>\r\nSubject: x\r\n\r\nHi\r\n";
    store
        .set_full_body(a, "INBOX", 1, &crate::imap::parse_body(raw))
        .unwrap();
    assert!(store.sender_verified(a, "INBOX", 1).unwrap());
    // Without the server's word, or for a message not here, no mark.
    store
        .set_full_body(
            a,
            "INBOX",
            2,
            &crate::imap::parse_body(b"From: <x@bank.example>\r\n\r\nHi"),
        )
        .unwrap();
    assert!(!store.sender_verified(a, "INBOX", 2).unwrap());
    assert!(!store.sender_verified(a, "INBOX", 3).unwrap());
}

#[test]
fn previews_stored_before_are_cleaned_once() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    let pad = "\u{034F} \u{200C} ".repeat(20);
    let mut padded = msg(a, 1, 100, false);
    padded.preview = format!("Guarda le scelte degli altri {pad}...");
    let mut css = msg(a, 2, 200, false);
    css.preview = "blockquote:before { content: none !important; } q:befor...".into();
    store
        .upsert_messages(&[padded, css, msg(a, 3, 300, false)])
        .unwrap();
    store
        .conn
        .pragma_update(None, "user_version", (CLEAN_PREVIEWS - 1) as i64)
        .unwrap();
    store.migrate().unwrap();
    // Cleaned in the background, not inside the migration.
    store.maintain_all().unwrap();
    let preview = |uid: u32| -> String {
        store
            .conn
            .query_row("SELECT preview FROM message WHERE uid = ?1", [uid], |r| {
                r.get(0)
            })
            .unwrap()
    };
    assert_eq!(preview(1), "Guarda le scelte degli altri");
    assert_eq!(preview(2), "");
    assert_eq!(preview(3), "Here is the updated version");
    assert_eq!(store.schema_version().unwrap(), MIGRATIONS.len());
}

#[test]
fn whole_bodies_fill_and_mend_previews() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    let bare = MessageSummary {
        preview: String::new(),
        ..msg(a, 1, 100, false)
    };
    store
        .upsert_messages(&[bare, msg(a, 2, 200, false)])
        .unwrap();
    let preview = |uid: u32| -> String {
        store
            .conn
            .query_row(
                "SELECT preview FROM message WHERE uid = ?1",
                params![uid],
                |r| r.get(0),
            )
            .unwrap()
    };
    let body = Body {
        text: "Ciao  Matteo,\n> old reply\necco la fattura.".into(),
        ..Body::default()
    };
    store.set_full_body(a, "INBOX", 1, &body).unwrap();
    store.set_full_body(a, "INBOX", 2, &body).unwrap();
    assert_eq!(preview(1), "Ciao Matteo, ecco la fattura.");
    // A preview listed from a cut part gives way to the whole body's.
    assert_eq!(preview(2), "Ciao Matteo, ecco la fattura.");
    let html = Body {
        text: "Your accountIf this was you".into(),
        html: Some("<p>Your account</p><p>If this was you</p>".into()),
        ..Body::default()
    };
    store.set_full_body(a, "INBOX", 2, &html).unwrap();
    assert_eq!(preview(2), "Your account If this was you");
}

#[test]
fn old_previews_are_mended_once() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    store
        .upsert_messages(&[
            msg(a, 1, 100, false),
            msg(a, 2, 200, false),
            msg(a, 3, 300, false),
        ])
        .unwrap();
    // Mail listed from now on is right at once.
    assert!(store.previews_to_mend(a, "INBOX", 10).unwrap().is_empty());
    let html = Body {
        html: Some("<p>Your account</p><p>If this was you</p>".into()),
        ..Body::default()
    };
    store.set_full_body(a, "INBOX", 2, &html).unwrap();
    // As if listed before: blocks run together.
    store
        .conn
        .execute_batch(
            "UPDATE message SET preview = 'Your accountIf this was you';
                 INSERT INTO preview_stale SELECT account, mailbox, uid FROM message;",
        )
        .unwrap();
    let preview = |store: &Store, uid: u32| -> String {
        store
            .conn
            .query_row(
                "SELECT preview FROM message WHERE uid = ?1",
                params![uid],
                |r| r.get(0),
            )
            .unwrap()
    };
    // The body here mends its preview now; the others are fetched.
    assert_eq!(store.previews_to_mend(a, "INBOX", 10).unwrap(), [3, 1]);
    assert_eq!(preview(&store, 2), "Your account If this was you");
    store
        .mend_previews(a, "INBOX", &[(3, "Hello there".into()), (1, String::new())])
        .unwrap();
    assert_eq!(preview(&store, 3), "Hello there");
    assert_eq!(preview(&store, 1), "Your accountIf this was you");
    assert!(store.previews_to_mend(a, "INBOX", 10).unwrap().is_empty());
}

#[test]
fn files_listed_early_give_way_to_the_body() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
    let mut sent = msg(a, 2, 200, false);
    sent.mailbox = "Sent".into();
    store
        .upsert_messages(&[msg(a, 1, 100, false), sent])
        .unwrap();
    assert_eq!(store.files_unchecked(a, "INBOX", 10).unwrap(), [1]);
    assert!(store.files_unchecked(a, "Sent", 10).unwrap().is_empty());
    let photo = Attachment {
        part: 0,
        name: "lake.jpg".into(),
        mime: "image/jpeg".into(),
        size: 3_800_000,
        section: Some("2".into()),
        encoding: Some("base64".into()),
    };
    store
        .set_listed_files(a, "INBOX", &[(1, vec![photo.clone()])])
        .unwrap();
    assert!(store.files_unchecked(a, "INBOX", 10).unwrap().is_empty());
    let files = store.files(None, 10).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].2, photo);
    assert_eq!(store.attachment(a, "INBOX", 1, 0).unwrap(), Some(photo));
    store
        .set_thumb(a, "INBOX", 1, (0, "lake.jpg"), b"jpeg")
        .unwrap();
    // The body's own list replaces it, and the preview stays.
    let body = Body {
        text: "Hi".into(),
        attachments: vec![Attachment {
            part: 4,
            name: "lake.jpg".into(),
            mime: "image/jpeg".into(),
            size: 3_790_000,
            ..Default::default()
        }],
        ..Body::default()
    };
    store.set_full_body(a, "INBOX", 1, &body).unwrap();
    let files = store.files(Some(a), 10).unwrap();
    // It keeps the outline's address to fetch the file alone.
    assert_eq!(
        (files[0].2.part, files[0].2.section.as_deref()),
        (4, Some("2"))
    );
    assert_eq!(
        store
            .thumb(a, "INBOX", 1, (4, "lake.jpg"))
            .unwrap()
            .as_deref(),
        Some(&b"jpeg"[..])
    );
    // A late outline changes nothing.
    store
        .set_listed_files(a, "INBOX", &[(1, Vec::new())])
        .unwrap();
    assert_eq!(store.files(None, 10).unwrap().len(), 1);
    assert_eq!(store.file_count(a, "INBOX", 1).unwrap(), (1, 1));
    assert_eq!(store.file_count(a, "INBOX", 2).unwrap(), (0, 0));
}

#[test]
fn bodies_trust_settings_and_privacy_totals() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    store.upsert_messages(&[msg(a, 1, 100, false)]).unwrap();
    // Cached before HTML was kept: fetched again.
    store
        .conn
        .execute(
            "INSERT INTO message_body (account, mailbox, uid, text) VALUES (?1, 'INBOX', 1, 'old')",
            params![a.0],
        )
        .unwrap();
    assert_eq!(store.body(a, "INBOX", 1).unwrap().as_deref(), Some("old"));
    assert_eq!(store.full_body(a, "INBOX", 1).unwrap(), None);
    let pdf = Attachment {
        part: 3,
        name: "quote.pdf".into(),
        mime: "application/pdf".into(),
        size: 2_400_000,
        ..Default::default()
    };
    let mut body = Body {
        text: "Hi".into(),
        html: Some("<p>Hi</p>".into()),
        attachments: vec![pdf.clone()],
        calendar: Some("BEGIN:VCALENDAR".into()),
        inline: Vec::new(),
        auth: Default::default(),
        asks: Default::default(),
    };
    store.set_full_body(a, "INBOX", 1, &body).unwrap();
    assert_eq!(store.full_body(a, "INBOX", 1).unwrap(), Some(body.clone()));
    assert!(store.has_invite(a, "INBOX", 1).unwrap());
    assert!(!store.has_invite(a, "INBOX", 2).unwrap());
    // Pictures inside it are kept apart, by Content-ID.
    let logo = InlineImage {
        cid: "logo@studio".into(),
        mime: "image/png".into(),
        data: b"png".to_vec(),
    };
    let with_logo = Body {
        inline: vec![logo],
        ..body.clone()
    };
    store.set_full_body(a, "INBOX", 1, &with_logo).unwrap();
    assert_eq!(
        store
            .inline_image(a, "INBOX", 1, "logo@studio")
            .unwrap()
            .as_deref(),
        Some(&b"png"[..])
    );
    assert_eq!(store.inline_image(a, "INBOX", 1, "other").unwrap(), None);
    // Caching again replaces the list.
    body.attachments.clear();
    store.set_full_body(a, "INBOX", 1, &body).unwrap();
    assert!(store.attachments(a, "INBOX", 1).unwrap().is_empty());
    body.attachments.push(pdf);
    store.set_full_body(a, "INBOX", 1, &body).unwrap();
    // They go with the message.
    store
        .conn
        .execute("DELETE FROM message WHERE uid = 1", [])
        .unwrap();
    assert!(store.attachments(a, "INBOX", 1).unwrap().is_empty());
    store.upsert_messages(&[msg(a, 1, 100, false)]).unwrap();

    assert!(!store.is_trusted("ciao@lume.example").unwrap());
    store.set_trusted("Ciao@Lume.example", true, 10).unwrap();
    store.set_trusted("sara@studio.example", true, 20).unwrap();
    assert!(store.is_trusted("ciao@lume.example").unwrap());
    let emails = |store: &Store| -> Vec<String> {
        store
            .trusted_senders()
            .unwrap()
            .into_iter()
            .map(|t| t.email)
            .collect()
    };
    assert_eq!(emails(&store), ["sara@studio.example", "Ciao@Lume.example"]);
    store.set_trusted("ciao@lume.example", false, 30).unwrap();
    assert_eq!(emails(&store), ["sara@studio.example"]);
    store.set_trusted("Julia@example.org", true, 40).unwrap();
    let first = &store.trusted_senders().unwrap()[0];
    assert_eq!((first.name.as_str(), first.since), ("Julia Reed", 40));

    assert_eq!(store.setting("privacy.images").unwrap(), None);
    store.set_setting("privacy.images", "allow").unwrap();
    assert_eq!(
        store.setting("privacy.images").unwrap().as_deref(),
        Some("allow")
    );

    let counts = |trackers, links, pixels, suspicious| PrivacyCounts {
        trackers,
        links,
        pixels,
        suspicious,
    };
    store
        .log_privacy(a, "INBOX", 1, 100, counts(3, 12, 2, 1))
        .unwrap();
    store
        .log_privacy(a, "INBOX", 1, 200, counts(3, 12, 2, 1))
        .unwrap();
    store
        .log_privacy(a, "INBOX", 2, 50, counts(1, 1, 1, 0))
        .unwrap();
    assert_eq!(store.privacy_totals(60).unwrap(), counts(3, 12, 2, 1));
    assert_eq!(store.privacy_totals(0).unwrap(), counts(4, 13, 3, 1));
}

/// Two different files called `document.pdf` in one message.
fn twins(parts: [u32; 2], outlined: bool) -> Vec<Attachment> {
    parts
        .iter()
        .zip([1_000, 2_000])
        .zip(["2", "3"])
        .map(|((part, size), section)| Attachment {
            part: *part,
            name: "document.pdf".into(),
            mime: "application/pdf".into(),
            size,
            section: outlined.then(|| section.into()),
            encoding: outlined.then(|| "base64".into()),
        })
        .collect()
}

#[test]
fn files_with_the_same_name_keep_a_preview_each() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    store.upsert_messages(&[msg(a, 1, 100, false)]).unwrap();
    store
        .set_listed_files(a, "INBOX", &[(1, twins([1, 2], true))])
        .unwrap();
    let name = "document.pdf";
    store.set_thumb(a, "INBOX", 1, (1, name), b"first").unwrap();
    assert_eq!(store.thumb(a, "INBOX", 1, (2, name)).unwrap(), None);
    store
        .set_thumb(a, "INBOX", 1, (2, name), b"second")
        .unwrap();
    let thumb = |store: &Store, part| store.thumb(a, "INBOX", 1, (part, name)).unwrap();
    assert_eq!(thumb(&store, 1).as_deref(), Some(&b"first"[..]));
    assert_eq!(thumb(&store, 2).as_deref(), Some(&b"second"[..]));

    // The body numbers them again, the second number now the first file's:
    // each keeps its own preview, and its own address on the server.
    let body = |attachments| Body {
        text: "Hi".into(),
        attachments,
        ..Body::default()
    };
    store
        .set_full_body(a, "INBOX", 1, &body(twins([2, 5], false)))
        .unwrap();
    assert_eq!(thumb(&store, 1), None);
    assert_eq!(thumb(&store, 2).as_deref(), Some(&b"first"[..]));
    assert_eq!(thumb(&store, 5).as_deref(), Some(&b"second"[..]));
    let sections: Vec<_> = store
        .attachments(a, "INBOX", 1)
        .unwrap()
        .into_iter()
        .map(|f| (f.part, f.section.unwrap()))
        .collect();
    assert_eq!(sections, [(2, "2".to_owned()), (5, "3".to_owned())]);

    // One of them no longer listed: which one is left can't be told, so
    // its preview is made again.
    store
        .set_full_body(a, "INBOX", 1, &body(twins([2, 5], false).split_off(1)))
        .unwrap();
    assert_eq!(thumb(&store, 5), None);
    assert_eq!(store.attachments(a, "INBOX", 1).unwrap()[0].section, None);
}

#[test]
fn bodies_are_read_together_in_the_order_asked_for() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    let mail = [
        msg(a, 1, 100, false),
        msg(a, 2, 200, false),
        msg(a, 3, 300, false),
    ];
    store.upsert_messages(&mail).unwrap();
    store.set_body(a, "INBOX", 1, "One").unwrap();
    store.set_body(a, "INBOX", 3, "Three").unwrap();
    let [one, two, three] = mail;
    assert_eq!(
        store.body_texts(&[three, two, one]).unwrap(),
        [
            Some(("Three".into(), None)),
            None,
            Some(("One".into(), None))
        ]
    );
}
