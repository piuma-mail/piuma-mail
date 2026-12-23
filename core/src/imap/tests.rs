use std::collections::HashSet;

use async_imap::types::NameAttribute;
use mail_parser::MessageParser;

use crate::store::{Body, InlineImage};

use super::attachments::{attachment_data, file_name, LEGACY_PART_ID};
use super::folder_names::{
    inside_inbox, is_space_folder, own_folders, pick_named, utf7_decode, utf7_encode, FolderRole,
    Listed,
};
use super::login::classify_login;
use super::message_body::{parse_body, parse_draft, plain_body};
use super::preview_line::{clean_preview, preview_of, PREVIEW_CHARS};
use super::space_notes::space_notes_within;
use super::summary::{boundaries, close_parts, contains, HtmlPart, PREVIEW_BYTES};
use super::sync_round::changed_since;
use super::uid_commands::uid_set;
use super::*;

#[test]
fn reselect_notices_any_change_since_the_last_sync() {
    let seen = async_imap::types::Mailbox {
        exists: 10,
        uid_next: Some(41),
        uid_validity: Some(7),
        highest_modseq: Some(900),
        ..Default::default()
    };
    let synced = Selected::of(&seen);
    assert!(!changed_since(Some(&synced), &seen));
    assert!(changed_since(None, &seen));
    // New mail, mail gone with the same count, a flag change, a
    // recreated mailbox: each one is synced before IDLE.
    for now in [
        async_imap::types::Mailbox {
            exists: 11,
            uid_next: Some(42),
            ..seen.clone()
        },
        async_imap::types::Mailbox {
            uid_next: Some(42),
            ..seen.clone()
        },
        async_imap::types::Mailbox {
            highest_modseq: Some(901),
            ..seen.clone()
        },
        async_imap::types::Mailbox {
            uid_validity: Some(8),
            ..seen.clone()
        },
    ] {
        assert!(changed_since(Some(&synced), &now), "{now:?}");
    }
    // RECENT and UNSEEN alone are not a change to sync for.
    let now = async_imap::types::Mailbox {
        recent: 3,
        unseen: Some(2),
        ..seen.clone()
    };
    assert!(!changed_since(Some(&synced), &now));
}

#[test]
fn folder_names_under_inbox_are_compared_by_character() {
    // The fifth byte falls inside "é".
    assert!(!inside_inbox("INBO\u{e9}xx"));
    assert!(inside_inbox("INBOX.Work"));
    assert!(inside_inbox("inbox/Work"));
    assert!(!inside_inbox("Work"));
}

#[test]
fn windows_device_names_and_trailing_dots_are_neutralised() {
    assert_eq!(file_name("NUL"), "_NUL");
    assert_eq!(file_name("con.txt"), "_con.txt");
    assert_eq!(file_name("Com1.pdf"), "_Com1.pdf");
    assert_eq!(file_name("lpt9"), "_lpt9");
    assert_eq!(file_name("aux .doc"), "_aux .doc");
    assert_eq!(file_name("invoice.exe."), "invoice.exe");
    assert_eq!(file_name("report . . "), "report");
    assert_eq!(file_name("console.txt"), "console.txt");
    assert_eq!(file_name("COM10.txt"), "COM10.txt");
    assert_eq!(file_name("..."), "attachment");
}

#[test]
fn a_body_the_readers_trip_on_is_kept_as_plain_text() {
    crate::guard::install();
    let raw = b"Subject: x\r\nContent-Type: text/plain\r\n\r\nHello there\r\n";
    let body = crate::guard::shielded(
        "test body",
        || plain_body(raw),
        || -> Body { panic!("a reader tripped") },
    );
    assert_eq!(body.text.trim(), "Hello there");
    assert!(body.html.is_none());
}

#[test]
fn inline_pictures_too_big_to_draw_are_left_out() {
    let huge = crate::images::tests::png_header(20_000, 20_000);
    let raw = format!(
        "Content-Type: multipart/related; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/html\r\n\r\n<img src=\"cid:p@x\">\r\n--b\r\nContent-Type: image/png\r\nContent-ID: <p@x>\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n--b--\r\n",
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &huge)
    );
    let body = parse_body(raw.as_bytes());
    assert!(body.html.is_some());
    assert!(body.inline.is_empty());
}

#[test]
fn calendar_decodes_its_declared_charset() {
    let body = parse_body(b"Content-Type: text/calendar; charset=windows-1252\r\n\r\nBEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nSUMMARY:citt\xe0\r\nEND:VEVENT\r\nEND:VCALENDAR");
    assert!(body.calendar.unwrap().contains("SUMMARY:città"));
}

#[test]
fn forward_before_pdf_uses_global_ids_for_new_sync() {
    let raw = include_bytes!("../../tests/fixtures/forward-before-pdf.eml");
    let body = parse_body(raw);
    let pdf = body
        .attachments
        .iter()
        .find(|a| a.name == "report.pdf")
        .unwrap();
    assert!(pdf.part > 3, "nested parts must shift the global ID");
    assert_eq!(attachment_data(raw, pdf.part).unwrap(), b"%PDF-OUTER");
    assert_eq!(
        attachment_data(raw, LEGACY_PART_ID | 3).unwrap(),
        b"%PDF-OUTER"
    );
    let forward = body
        .attachments
        .iter()
        .find(|a| a.name == "forward.eml")
        .unwrap();
    let data = attachment_data(raw, forward.part).unwrap();
    assert!(String::from_utf8_lossy(&data).contains("Subject: Forwarded"));
    assert_eq!(attachment_data(raw, LEGACY_PART_ID | 2).unwrap(), data);
    assert!(attachment_data(raw, LEGACY_PART_ID | 100).is_none());
}

#[test]
fn rfc8621_related_image_is_inline_in_both_body_lists() {
    let raw = b"Subject: inline\r\nContent-Type: multipart/related; boundary=x\r\n\r\n--x\r\nContent-Type: text/html\r\n\r\n<p>Hello<img src=\"cid:pic\"></p>\r\n--x\r\nContent-Type: image/png\r\nContent-ID: <pic>\r\nContent-Transfer-Encoding: base64\r\n\r\naW1hZ2U=\r\n--x--\r\n";
    let m = MessageParser::default().parse(raw).unwrap();
    assert!(m
        .root()
        .parts()
        .any(|p| matches!(p.kind(), mail_parser::PartKind::InlineBinary)));
    // Related media stays in the parser's attachment list; Piuma
    // embeds referenced CIDs and leaves them out of the Files list.
    // In multipart/mixed, inline media shown in both body lists must
    // instead be absent from the parser's attachment list (RFC 8621).
    let mixed = String::from_utf8_lossy(raw)
        .replace("multipart/related", "multipart/mixed")
        .replace("Content-ID:", "Content-Disposition: inline\r\nContent-ID:");
    let mixed_message = MessageParser::default().parse(mixed.as_bytes()).unwrap();
    assert!(mixed_message
        .text_body()
        .any(|p| matches!(p.kind(), mail_parser::PartKind::InlineBinary)));
    assert!(mixed_message
        .html_body()
        .any(|p| matches!(p.kind(), mail_parser::PartKind::InlineBinary)));
    assert_eq!(mixed_message.attachments().len(), 0);
    let body = parse_body(raw);
    assert!(body.attachments.is_empty());
    assert_eq!(body.inline.len(), 1);
    assert_eq!(body.inline[0].data, b"image");
}

#[test]
fn named_html_alternative_is_an_attachment() {
    let raw = b"Subject: alternative\r\nContent-Type: multipart/alternative; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\nPlain body\r\n--x\r\nContent-Type: text/html; name=version.html\r\n\r\n<p>Named HTML</p>\r\n--x--\r\n";
    let body = parse_body(raw);
    assert_eq!(body.text.trim(), "Plain body");
    assert!(body.html.is_none());
    assert_eq!(body.attachments.len(), 1);
    assert_eq!(body.attachments[0].name, "version.html");
    assert!(
        String::from_utf8_lossy(&attachment_data(raw, body.attachments[0].part).unwrap())
            .contains("Named HTML")
    );
}

#[test]
fn parser_header_changes_are_explicit() {
    let raw = b"Subject:\r\nX-Name: =?utf-8?Q?Hello?=  =?utf-8?Q?world?=\r\nFr om: wrong@example.org\r\n\r\nBody";
    let m = MessageParser::default().parse(raw).unwrap();
    assert_eq!(m.subject(), Some(""));
    assert_eq!(parse_draft(raw).subject, "");
    assert!(m.from().is_none());
    let encoded = MessageParser::default()
        .parse(b"Subject: =?utf-8?Q?Hello?=  =?utf-8?Q?world?=\r\n\r\nBody")
        .unwrap();
    assert_eq!(encoded.subject(), Some("Helloworld"));
}

#[test]
fn folder_names_in_modified_utf7() {
    assert_eq!(utf7_encode("Città"), "Citt&AOA-");
    assert_eq!(utf7_encode("Tom & Jerry"), "Tom &- Jerry");
    assert_eq!(utf7_encode("日本語"), "&ZeVnLIqe-");
    for name in [
        "Città",
        "Tom & Jerry",
        "日本語",
        "Quotes 2026",
        "Caffè & tè",
    ] {
        assert_eq!(utf7_decode(&utf7_encode(name)), name);
    }
    assert_eq!(utf7_decode("Broken &AOA"), "Broken &AOA");
}

#[test]
fn finds_the_spam_folder_by_its_marker_or_name() {
    let none: &[NameAttribute<'_>] = &[];
    let junk: &[NameAttribute<'_>] = &[NameAttribute::Junk];
    // The marker wins over a usual name.
    let marked = [("Spam", none), ("[Gmail]/Spam", junk), ("INBOX", none)];
    assert_eq!(
        pick_named(&marked, FolderRole::Junk).as_deref(),
        Some("[Gmail]/Spam")
    );
    for name in ["Junk", "spam", "INBOX.Spam", "Posta indesiderata"] {
        let named = [("INBOX", none), (name, none)];
        assert_eq!(pick_named(&named, FolderRole::Junk).as_deref(), Some(name));
    }
    let plain = [("INBOX", none), ("Clients", none), ("Trash", none)];
    assert_eq!(pick_named(&plain, FolderRole::Junk), None);
}

#[test]
fn the_sync_folder_can_live_under_inbox() {
    assert!(is_space_folder("Piuma Sync"));
    assert!(is_space_folder("INBOX.Piuma Sync"));
    assert!(is_space_folder("INBOX/Piuma Sync"));
    assert!(!is_space_folder("INBOX.Clients.Piuma Sync"));
    assert!(!is_space_folder("Piuma Syncs"));
}

#[test]
fn own_folders_keep_the_tree_and_leave_out_the_rest() {
    let l = |name: &str, d: &str, selectable: bool| Listed {
        name: name.into(),
        delimiter: Some(d.into()),
        selectable,
        subscribed: true,
    };
    let skip: HashSet<String> = ["INBOX.Sent".to_owned()].into();
    let listed = [
        l("INBOX", ".", true),
        l("INBOX.Sent", ".", true),
        l("INBOX.Spam", ".", true),
        l("INBOX.projects", ".", true),
        l("INBOX.Clients.Acme", ".", true),
        l("INBOX.Clients", ".", true),
        l("Old/2019/Q1", "/", true),
    ];
    let got: Vec<_> = own_folders(&listed, &skip)
        .into_iter()
        .map(|f| (f.mailbox, f.name, f.depth, f.selectable))
        .collect();
    let row = |m: &str, n: &str, d: u32, s: bool| (m.to_owned(), n.to_owned(), d, s);
    assert_eq!(
        got,
        [
            row("INBOX.Clients", "Clients", 0, true),
            row("INBOX.Clients.Acme", "Acme", 1, true),
            row("Old", "Old", 0, false),
            row("Old/2019", "2019", 1, false),
            row("Old/2019/Q1", "Q1", 2, true),
            row("INBOX.projects", "projects", 0, true),
        ]
    );
}

fn readable_plain(parameters: &str, text: &str) -> crate::reading::Readable {
    let raw = format!("Content-Type: text/plain{parameters}\r\n\r\n{text}");
    let body = parse_body(raw.as_bytes());
    assert!(body.html.is_none());
    crate::reading::readable(&body.text, body.html.as_deref())
}

#[test]
fn plain_text_lists_are_separate_from_the_intro_and_each_other() {
    use crate::reading::BlockKind;
    let r = readable_plain("", concat!(
        "The following plugins were updated automatically to the latest version:\r\n",
        "- CookieYes | GDPR Cookie Consent (from version 3.5.7 to 3.5.8) : https://wordpress.org/plugins/cookie-law-info/\r\n",
        "* Another plugin\r\n• A third plugin\r\n1. Check the site\r\n",
        "\r\nEverything is up to date.\r\n\r\nThanks,\r\nWordPress"
    ));
    assert_eq!(r.blocks.len(), 7);
    assert_eq!(r.blocks[0].kind, BlockKind::Paragraph);
    assert!(r.blocks[0].text().ends_with("version:"));
    for (block, marker) in r.blocks[1..5].iter().zip(["-", "*", "•", "1."]) {
        assert_eq!(block.kind, BlockKind::ListItem);
        assert_eq!(block.marker, marker);
    }
    assert!(r.blocks[1].text().starts_with("CookieYes | GDPR"));
    assert_eq!(
        r.blocks[1].spans.last().unwrap().link.as_deref(),
        Some("https://wordpress.org/plugins/cookie-law-info/")
    );
    assert_eq!(r.blocks[5].text(), "Everything is up to date.");
    assert_eq!(r.blocks[6].text(), "Thanks,\nWordPress");
}

#[test]
fn plain_text_reflows_long_prose_but_preserves_short_and_blank_lines() {
    let first = "This is ordinary hard-wrapped prose which reaches the usual mail width";
    let r = readable_plain(
        "",
        &format!("{first}\r\nand continues here.\r\n\r\nShort line\r\nNext line"),
    );
    assert_eq!(r.blocks.len(), 2);
    assert_eq!(r.blocks[0].text(), format!("{first} and continues here."));
    assert_eq!(r.blocks[1].text(), "Short line\nNext line");
}

#[test]
fn flowed_text_joins_only_soft_breaks_and_keeps_fixed_lists() {
    let r = readable_plain(
        "; format=FLOWED",
        "Intro \r\ncontinued:\r\n- One\r\n- Two\r\n\r\nNew paragraph\r\nFixed break",
    );
    assert_eq!(r.blocks.len(), 4);
    assert_eq!(r.blocks[0].text(), "Intro continued:");
    assert_eq!(r.blocks[1].text(), "One");
    assert_eq!(r.blocks[2].text(), "Two");
    assert_eq!(r.blocks[3].text(), "New paragraph\nFixed break");
}

#[test]
fn flowed_text_handles_delsp_stuffing_quotes_and_signature() {
    let r = readable_plain(
        "; format=flowed; delsp=yes",
        concat!(
            "A long wo \r\nrd\r\n From here\r\n",
            "> quoted \r\n> words\r\n>> deeper \r\n> changed depth\r\n",
            "-- \r\nSignature"
        ),
    );
    assert_eq!(r.blocks[0].text(), "A long word\nFrom here");
    assert_eq!(r.blocks[1].text(), "quotedwords");
    assert_eq!(r.blocks[1].quote, 1);
    assert_eq!(r.blocks[2].text(), "deeper");
    assert_eq!(r.blocks[2].quote, 2);
    assert_eq!(r.blocks[3].text(), "changed depth");
    assert_eq!(r.blocks[4].text(), "--\nSignature");
    let r = readable_plain("; format=flowed", "Before \r\n-- \r\nName");
    assert_eq!(r.blocks[0].text(), "Before\n--\nName");
}

#[test]
fn flowed_stuffed_quote_markers_remain_literal_text() {
    let r = readable_plain("; format=flowed", " >literal\r\n>  >quoted literal");
    assert_eq!(r.blocks.len(), 2);
    assert_eq!(r.blocks[0].quote, 0);
    assert_eq!(r.blocks[0].text(), ">literal");
    assert_eq!(r.blocks[1].quote, 1);
    assert_eq!(r.blocks[1].text(), ">quoted literal");
}

#[test]
fn flowed_parameters_belong_to_the_selected_mime_part() {
    let raw = concat!(
        "Content-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\n",
        "Content-Type: text/plain; format=flowed; delsp=yes\r\n",
        "Content-Transfer-Encoding: quoted-printable\r\n\r\n",
        "A wo=20\r\nrd\r\n\r\nParagraph\r\n--x--\r\n"
    );
    let body = parse_body(raw.as_bytes());
    let r = crate::reading::readable(&body.text, body.html.as_deref());
    assert_eq!(r.blocks[0].text(), "A word");
    assert_eq!(r.blocks[1].text(), "Paragraph");
}

#[test]
fn bodies_keep_html_and_text() {
    let both = b"From: a@b.c\r\nContent-Type: multipart/alternative; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\nHello plain\r\n--x\r\nContent-Type: text/html\r\n\r\n<p>Hello <b>html</b></p>\r\n--x--\r\n";
    let b = parse_body(both);
    assert_eq!(b.text, "Hello plain");
    assert!(b.html.unwrap().contains("<b>html</b>"));

    let html_only =
        b"From: a@b.c\r\nContent-Type: text/html\r\n\r\n<style>p{}</style><p>One</p><p>Two</p>";
    let b = parse_body(html_only);
    assert_eq!(b.text, "One\n\nTwo");
    assert!(b.html.is_some());

    let text_only = b"From: a@b.c\r\nContent-Type: text/plain\r\n\r\nJust text";
    assert_eq!(
        Body {
            auth: Default::default(),
            ..parse_body(text_only)
        },
        Body {
            text: "Just text".into(),
            ..Body::default()
        }
    );
}

#[test]
fn pictures_inside_the_html_are_kept() {
    let raw = concat!(
        "From: a@b.c\r\n",
        "Content-Type: multipart/related; boundary=\"r\"\r\n\r\n",
        "--r\r\n",
        "Content-Type: text/html\r\n\r\n",
        "<p>Hi <img src=\"cid:logo@studio\"></p>\r\n",
        "--r\r\n",
        "Content-Type: image/png\r\n",
        "Content-ID: <logo@studio>\r\n",
        "Content-Transfer-Encoding: base64\r\n\r\n",
        "cG5n\r\n",
        "--r\r\n",
        "Content-Type: image/png\r\n",
        "Content-ID: <unused@studio>\r\n",
        "Content-Transfer-Encoding: base64\r\n\r\n",
        "cG5n\r\n",
        "--r--\r\n",
    );
    let b = parse_body(raw.as_bytes());
    assert_eq!(
        b.inline,
        [InlineImage {
            cid: "logo@studio".into(),
            mime: "image/png".into(),
            data: b"png".to_vec(),
        }]
    );
    // The one the HTML doesn't show stays an attachment.
    assert_eq!(b.attachments.len(), 1);
}

#[test]
fn an_invite_keeps_its_calendar_part() {
    let raw = concat!(
        "From: g@studio.it\r\nSubject: Invite\r\n",
        "Content-Type: multipart/mixed; boundary=m\r\n\r\n",
        "--m\r\nContent-Type: multipart/alternative; boundary=a\r\n\r\n",
        "--a\r\nContent-Type: text/plain\r\n\r\nSee you Thursday\r\n",
        "--a\r\nContent-Type: text/calendar; charset=UTF-8; method=REQUEST\r\n\r\n",
        "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:x\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        "--a--\r\n",
        "--m\r\nContent-Type: application/ics; name=\"invite.ics\"\r\n",
        "Content-Disposition: attachment; filename=\"invite.ics\"\r\n\r\n",
        "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:x\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        "--m--\r\n",
    )
    .as_bytes();
    let b = parse_body(raw);
    assert_eq!(b.text, "See you Thursday");
    assert!(b.calendar.unwrap().contains("UID:x"));
    assert!(b.attachments.iter().any(|a| a.name == "invite.ics"));
    assert_eq!(parse_body(b"Subject: x\r\n\r\nHi").calendar, None);
}

#[test]
fn attachments_are_listed_and_fetched() {
    let raw = concat!(
        "From: a@b.c\r\nSubject: Quote\r\n",
        "Content-Type: multipart/mixed; boundary=m\r\n\r\n",
        "--m\r\nContent-Type: multipart/related; boundary=r\r\n\r\n",
        "--r\r\nContent-Type: text/html\r\n\r\n<p>Hi <img src=\"cid:logo@x\"></p>\r\n",
        "--r\r\nContent-Type: image/png\r\nContent-ID: <logo@x>\r\n",
        "Content-Transfer-Encoding: base64\r\n\r\niVBORw==\r\n",
        "--r--\r\n",
        "--m\r\nContent-Type: application/pdf; name=\"q.pdf\"\r\n",
        "Content-Disposition: attachment; filename=\"../../Quote: final.pdf\"\r\n",
        "Content-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQ=\r\n",
        "--m\r\nContent-Type: message/rfc822\r\n\r\n",
        "From: x@y.z\r\nSubject: Earlier/notes\r\n\r\nOld text\r\n",
        "--m--\r\n",
    )
    .as_bytes();
    let b = parse_body(raw);
    let names: Vec<_> = b.attachments.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["Quote_ final.pdf", "notes.eml"]);
    let pdf = &b.attachments[0];
    assert_eq!(pdf.mime, "application/pdf");
    assert_eq!(pdf.size, 8);
    assert_eq!(
        attachment_data(raw, pdf.part).as_deref(),
        Some(&b"%PDF-1.4"[..])
    );
    assert_eq!(b.attachments[1].mime, "message/rfc822");
    // Only attachment parts can be read this way.
    assert_eq!(attachment_data(raw, 0), None);
}

#[test]
fn file_names_stay_in_their_folder() {
    assert_eq!(file_name("..\\..\\boot.ini"), "boot.ini");
    assert_eq!(file_name("/etc/passwd"), "passwd");
    assert_eq!(file_name("..."), "attachment");
    assert_eq!(file_name(".hidden"), "hidden");
    assert_eq!(file_name("a\u{0}b?.txt"), "a_b_.txt");
}

#[test]
fn space_notes_have_a_size_cap_and_a_budget() {
    let mb = 1024 * 1024;
    // None over 16 MiB, then the newest that fit 64 MiB together.
    let wanted = space_notes_within(vec![
        (1, 10 * mb),
        (2, 14 * mb),
        (3, 17 * mb),
        (4, 15 * mb),
        (5, 15 * mb),
        (6, 15 * mb),
        (7, 12 * mb),
    ]);
    assert_eq!(wanted, [4, 5, 6, 7]);
    assert!(space_notes_within(vec![(9, 16 * mb + 1)]).is_empty());
}

#[test]
fn uid_sets_compress_runs() {
    assert_eq!(uid_set(&[10, 9, 7, 3, 2, 1]), "1:3,7,9:10");
    assert_eq!(uid_set(&[5]), "5");
}

#[test]
fn previews_of_cut_parts_are_decoded() {
    let preview = |head: &str, text: &str| {
        let mut raw = head.as_bytes().to_vec();
        raw.extend_from_slice(&text.as_bytes()[..text.len().min(PREVIEW_BYTES)]);
        let raw = close_parts(raw);
        MessageParser::default()
            .parse(&raw)
            .and_then(|m| m.body_preview(PREVIEW_CHARS * 2).map(|v| v.into_owned()))
            .map(|p| clean_preview(&p))
            .unwrap_or_default()
    };
    let head =
        "Subject: a\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"YY\"\r\n\r\n";
    let b64 = "Q2lhbyBNYXR0ZW8sIGVjY28gbGEgZmF0dHVyYS4=\r\n".repeat(80);
    let text = format!(
        "--YY\r\nContent-Type: multipart/alternative; boundary=XX\r\n\r\n--XX\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{b64}--XX--\r\n--YY--\r\n"
    );
    assert!(preview(head, &text).starts_with("Ciao Matteo, ecco la fattura."));
    let qp = "Ciao Matteo, =C3=A8 tutto ok.\r\n".repeat(100);
    let text = format!(
        "--YY\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n{qp}--YY--\r\n"
    );
    assert!(preview(head, &text).starts_with("Ciao Matteo, è tutto ok."));
    // Whole messages are left as they are.
    let whole = b"Subject: a\r\n\r\nHello".to_vec();
    assert_eq!(close_parts(whole.clone()), whole);
}

#[test]
fn previews_come_from_the_html_as_the_reader_shows_it() {
    let raw = concat!(
        "From: Shop <shop@example.com>\r\n",
        "Subject: Hi\r\n",
        "Content-Type: multipart/alternative; boundary=\"b\"\r\n\r\n",
        "--b\r\nContent-Type: text/plain\r\n\r\n",
        "<!--[if !mso]><!--> [View in Your browser](https://x.example.com/v)\r\n",
        "--b\r\nContent-Type: text/html\r\n\r\n",
        "<html><body><!--[if !mso]><!--><p>Your account</p><p>If this was you, relax.</p>",
        "</body></html>\r\n--b--\r\n",
    );
    let m = MessageParser::default().parse(raw.as_bytes()).unwrap();
    assert_eq!(preview_of(&m), "Your account If this was you, relax.");
}

#[test]
fn cut_html_parts_are_decoded_whole_lines_only() {
    let part = HtmlPart {
        section: "1.2".into(),
        charset: Some("iso-8859-1".into()),
        encoding: Some("quoted-printable"),
    };
    let data = b"<p>Caff=E8 pronto.</p>\r\n<p>Altro=E";
    assert_eq!(part.decode(data, true).trim(), "<p>Caff\u{e8} pronto.</p>");
    assert!(part.decode(b"<p>Fine</p>", false).contains("Fine"));
}

#[test]
fn previews_drop_lines_drawn_with_one_sign() {
    assert_eq!(
        clean_preview("==========\nAmazon Music\n----------\nNew this week ***"),
        "Amazon Music New this week"
    );
    assert_eq!(clean_preview("Wait... 3-2-1 -> go"), "Wait... 3-2-1 -> go");
    assert_eq!(
        clean_preview(
            "Watch it here: https://shotdeck.example/v?id=12&utm=x <www.shotdeck.example> now"
        ),
        "Watch it here: now"
    );
}

#[test]
fn previews_drop_quotes_and_extra_space() {
    let text = "Hi Julia,\n\n  the new   version is attached.\n> old reply\nThanks";
    assert_eq!(
        clean_preview(text),
        "Hi Julia, the new version is attached. Thanks"
    );
    let long = "word ".repeat(100);
    assert!(clean_preview(&long).chars().count() <= PREVIEW_CHARS);
}

#[test]
fn previews_skip_style_sheets() {
    let text = "blockquote:before { content: none !important; }\n\
                blockquote:after { content: none !important; } q:before, q:after { quotes: none; }\n\
                @media only screen and (max-width: 600px) { .wrap { width: 100% !important; } }\n\
                /* footer */ Wordfence activity for your site.";
    assert_eq!(clean_preview(text), "Wordfence activity for your site.");
    // Cut inside a rule: nothing to show yet.
    assert_eq!(clean_preview("p { margin: 0; } td { padding"), "");
    // Braces in words stay.
    assert_eq!(
        clean_preview("Hi {name}, your code is {1234}"),
        "Hi {name}, your code is {1234}"
    );
    assert_eq!(
        clean_preview("Note: the total {see below: 12 EUR}"),
        "Note: the total {see below: 12 EUR}"
    );
}

#[test]
fn previews_drop_invisible_padding() {
    let pad = "\u{034F}\u{200C}\u{00A0}".repeat(150);
    let text = format!("Guarda le scelte degli altri {pad}");
    assert_eq!(clean_preview(&text), "Guarda le scelte degli altri");
    // A long part is not cut with dots that would read as a word.
    let raw = format!(
        "Subject: a\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n7% di sconto {pad} {}",
        "parola ".repeat(80)
    );
    let m = MessageParser::default().parse(raw.as_bytes()).unwrap();
    let preview = clean_preview(&m.body_preview(usize::MAX).unwrap());
    assert!(preview.starts_with("7% di sconto parola"), "{preview}");
    assert!(!preview.contains("..."), "{preview}");
}

#[test]
fn a_throttled_login_is_offline_not_a_rejection() {
    assert!(ImapError::Throttled("busy".into()).is_offline());
    assert!(!ImapError::Auth.is_offline());
    assert_eq!(
        ImapError::Throttled("try again later".into()).to_string(),
        "the server is busy and will not accept the login just now: try again later"
    );
}

#[test]
fn the_login_reply_says_denied_or_busy() {
    let no = |t: &str| async_imap::error::Error::No(t.to_owned());
    // Only wrong credentials end the account for good.
    for t in [
        "AUTHENTICATIONFAILED",
        "Invalid username or password",
        "No such user",
        "wrong password",
        "Authentication failed (temporary error)",
        "Unknown user",
    ] {
        assert!(matches!(classify_login(no(t)), ImapError::Auth), "{t}");
    }
    // A server that will take the login again later.
    for t in [
        "Too many login attempts. Please try again in a few minutes.",
        "Rate limit exceeded, try later",
        "Server is down for maintenance",
        "Service temporarily unavailable",
        "Internal error: overload",
        "System busy",
    ] {
        assert!(
            matches!(classify_login(no(t)), ImapError::Throttled(_)),
            "{t}"
        );
    }
    // Anything else stays a protocol problem, as does any non-NO error.
    assert!(matches!(
        classify_login(no("Bogus reason")),
        ImapError::Protocol(_)
    ));
    assert!(matches!(
        classify_login(async_imap::error::Error::ConnectionLost),
        ImapError::Protocol(_)
    ));
}

/// The quadratic pass, as it used to be, to prove the linear one does
/// the same byte for byte.
fn close_parts_slow(mut raw: Vec<u8>) -> Vec<u8> {
    let boundaries = boundaries(&raw);
    if boundaries.is_empty() {
        return raw;
    }
    if let Some(end) = raw.iter().rposition(|&b| b == b'\n') {
        raw.truncate(end + 1);
    }
    for b in boundaries.iter().rev() {
        let closer = format!("\r\n--{b}--\r\n");
        let open = format!("--{b}--");
        if !raw.windows(open.len()).any(|w| w == open.as_bytes()) {
            raw.extend_from_slice(closer.as_bytes());
        }
    }
    raw
}

#[test]
fn the_marker_scan_is_byte_identical_to_the_old_window() {
    let raw = b"no dashes here at all";
    assert!(!contains(raw, b"--aa--"));
    assert!(contains(b"x--aa--y", b"--aa--"));
    // Near misses do not count, and the marker must fit whole.
    assert!(!contains(b"x--aa-x", b"--aa--"));
    assert!(!contains(b"--aa-", b"--aa--"));
    assert!(contains(b"--aa--", b"--aa--"));
    assert!(contains(b"anything", b""));
}

#[test]
fn the_boundary_scan_keeps_the_old_output() {
    // Nested parts, cut in the middle of a line: both boundaries are
    // still open.
    let nested = format!(
        concat!(
            "From: Shop <shop@example.com>\r\n",
            "Subject: Hi\r\n",
            "Content-Type: multipart/mixed; boundary=\"aa\"\r\n\r\n",
            "--aa\r\n",
            "Content-Type: multipart/alternative; boundary=bb\r\n\r\n",
            "--bb\r\nContent-Type: text/plain\r\n\r\nPlain text part\r\n",
            "--bb\r\nContent-Type: text/html\r\n\r\n",
            "<html><body><p>first line</p>\r\n",
            "<p>second line with a long run {}",
        ),
        "word ".repeat(2000)
    );
    // One boundary already closed, the other not: only the open one
    // gets a closer, and the one appended earlier is seen by the
    // later check.
    let half_closed = format!(
        concat!(
            "Subject: a\r\n",
            "Content-Type: multipart/mixed; boundary=aa\r\n\r\n",
            "--aa\r\n",
            "Content-Type: multipart/alternative; boundary=bb\r\n\r\n",
            "--bb\r\nContent-Type: text/plain\r\n\r\nHi\r\n--bb--\r\n",
            "--aa\r\nContent-Type: text/html\r\n\r\n",
            "<html><body><p>line</p>\r\n",
            "<p>cut mid {}",
        ),
        "dash ".repeat(2000)
    );
    // Dashes that only look like a boundary: the closer is still due.
    let lookalike = format!(
        concat!(
            "Subject: a\r\n",
            "Content-Type: multipart/mixed; boundary=aa\r\n\r\n",
            "--aa\r\n",
            "Content-Type: multipart/alternative; boundary=bb\r\n\r\n",
            "--bb\r\nContent-Type: text/plain\r\n\r\n",
            "dashes --bb- and --bb-x here {}\r\n",
            "--aa\r\nsecond part, cut",
        ),
        "filler ".repeat(2000)
    );
    for body in [nested, half_closed, lookalike] {
        let raw = body.into_bytes();
        assert_eq!(close_parts_slow(raw.clone()), close_parts(raw));
    }
    // And the nested one does get both closers, inner first.
    let whole = format!(
        concat!(
            "Subject: a\r\nContent-Type: multipart/mixed; boundary=aa\r\n\r\n",
            "--aa\r\nContent-Type: multipart/alternative; boundary=bb\r\n\r\n",
            "--bb\r\nContent-Type: text/plain\r\n\r\nHi\r\n--bb--\r\n",
            "--aa\r\nContent-Type: text/html\r\n\r\n<html><body><p>line</p>\r\n",
            "<p>open {}",
        ),
        "filler ".repeat(2000)
    );
    assert!(close_parts(whole.into_bytes()).ends_with(b"\r\n--aa--\r\n"));
}
