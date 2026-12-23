//! Senders and newsletters.

use std::sync::Mutex;

use rusqlite::params;

use super::{imap_account, msg, space_rows_of};
use crate::automation::machine_address;
use crate::model::{Folder, ListInfo, MessageSummary, Section};
use crate::search::Query;
use crate::store::snoozes::forwarded;
use crate::store::{Body, SenderAddress, Store, WarningKind};

#[test]
fn sender_pictures_are_kept_per_domain() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    store.upsert_messages(&[msg(a, 1, 100, false)]).unwrap();
    assert!(!store.domain_verified("bank.example").unwrap());
    let raw = b"Authentication-Results: mx.example.org; dmarc=pass header.from=bank.example\r\n\
From: <help@bank.example>\r\nSubject: x\r\n\r\nHi\r\n";
    store
        .set_full_body(a, "INBOX", 1, &crate::imap::parse_body(raw))
        .unwrap();
    let from = store
        .conn
        .query_row("SELECT from_email FROM message WHERE uid = 1", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap();
    let domain = from.rsplit_once('@').unwrap().1.to_ascii_lowercase();
    assert!(store.domain_verified(&domain).unwrap());
    assert!(!store.domain_verified("other.example").unwrap());

    assert_eq!(store.sender_picture("bank.example").unwrap(), None);
    let logo = crate::pictures::Picture {
        kind: crate::pictures::Kind::Logo,
        png: vec![1, 2, 3],
    };
    store
        .set_sender_picture("bank.example", &logo, 500)
        .unwrap();
    store
        .set_sender_picture("shop.example", &crate::pictures::Picture::none(), 600)
        .unwrap();
    assert_eq!(
        store.sender_picture("bank.example").unwrap(),
        Some((logo, 500))
    );
    assert_eq!(
        store
            .sender_picture("shop.example")
            .unwrap()
            .unwrap()
            .0
            .kind,
        crate::pictures::Kind::None
    );
    store.clear_sender_pictures().unwrap();
    assert_eq!(store.sender_picture("bank.example").unwrap(), None);
}

#[test]
fn the_domains_known_follow_hiding_and_verification() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    let from = |uid: u32, email: &str| MessageSummary {
        from_name: "Luca".into(),
        from_email: email.into(),
        ..msg(a, uid, uid as i64 * 100, false)
    };
    store
        .upsert_messages(&[
            from(1, "anna@ferramentabianchi.it"),
            from(2, "luca@ferramentabianchi.it"),
            from(3, "luca@ferramentabianci.it"),
            from(4, "sara@ferramentabianchi.it"),
        ])
        .unwrap();
    let body = |raw: &str| crate::imap::parse_body(raw.as_bytes());
    let pass =
        "Authentication-Results: mx.example.org; dmarc=pass header.from=ferramentabianchi.it\r\n\
From: <anna@ferramentabianchi.it>\r\n\r\nHi";
    store.set_full_body(a, "INBOX", 1, &body(pass)).unwrap();
    store
        .set_full_body(a, "INBOX", 3, &body("From: <x@y.example>\r\n\r\nHi"))
        .unwrap();
    let kind = |store: &Store| store.sender_warning(a, "INBOX", 3).unwrap().map(|w| w.kind);
    let looks_like = |count| {
        Some(WarningKind::LooksLike {
            like: "ferramentabianchi.it".into(),
            count,
        })
    };
    assert_eq!(kind(&store), looks_like(3));
    // Mail hidden inside its Undo window still came from there.
    store.set_hidden(a, "INBOX", 2, true).unwrap();
    assert_eq!(kind(&store), looks_like(3));
    // The only verified body kept again without the server's word:
    // the domain is no longer one the person gets verified mail from.
    store
        .set_full_body(
            a,
            "INBOX",
            1,
            &body("From: <anna@ferramentabianchi.it>\r\n\r\nHi"),
        )
        .unwrap();
    assert_eq!(kind(&store), None);
}

#[test]
fn senders_who_arent_who_they_say_get_a_warning() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    let from = |uid: u32, name: &str, email: &str| MessageSummary {
        from_name: name.into(),
        from_email: email.into(),
        ..msg(a, uid, uid as i64 * 100, false)
    };
    store
        .upsert_messages(&[
            from(1, "Studio", "anna@ferramentabianchi.it"),
            from(2, "Studio", "luca@ferramentabianchi.it"),
            from(3, "Studio", "luca@ferramentabianchi.it"),
            from(4, "PayPal", "service@paypa1.com"),
            from(5, "PayPal", "help@fastpay-secure.example"),
            from(6, "Luca", "luca@ferramentabianci.it"),
            from(7, "Bank", "help@bank.example"),
            from(8, "PayPal", "a.friend@gmail.com"),
            from(9, "Me", "a@example.org"),
        ])
        .unwrap();
    let body = |raw: &str| crate::imap::parse_body(raw.as_bytes());
    let pass =
        "Authentication-Results: mx.example.org; dmarc=pass header.from=ferramentabianchi.it\r\n\
From: <luca@ferramentabianchi.it>\r\n\r\nHi";
    store.set_full_body(a, "INBOX", 1, &body(pass)).unwrap();
    // Nothing to say about the real one.
    assert_eq!(store.sender_warning(a, "INBOX", 1).unwrap(), None);
    // Nor before the body is here.
    assert_eq!(store.sender_warning(a, "INBOX", 4).unwrap(), None);
    let plain = "From: <x@y.example>\r\n\r\nHi";
    for uid in [4, 5, 6, 8] {
        store.set_full_body(a, "INBOX", uid, &body(plain)).unwrap();
    }
    let kind = |uid| {
        store
            .sender_warning(a, "INBOX", uid)
            .unwrap()
            .map(|w| w.kind)
    };
    assert_eq!(
        kind(4),
        Some(WarningKind::LooksLike {
            like: "paypal.com".into(),
            count: 0
        })
    );
    assert_eq!(
        kind(5),
        Some(WarningKind::Brand {
            brand: "PayPal".into()
        })
    );
    assert_eq!(
        kind(6),
        Some(WarningKind::LooksLike {
            like: "ferramentabianchi.it".into(),
            count: 3
        })
    );
    assert_eq!(
        kind(8),
        Some(WarningKind::Brand {
            brand: "PayPal".into()
        })
    );
    // Someone written to borrows nothing, even at a shared domain; the
    // others at a shared domain still do.
    store
        .conn
        .execute(
            "UPDATE message SET folder = 'sent', recipients = 'luca@ferramentabianci.it'
                 WHERE uid = 9",
            [],
        )
        .unwrap();
    assert_eq!(kind(6), None);
    // A failed DMARC check, from the account's own server.
    let fail = "Authentication-Results: mx.example.org; dmarc=fail header.from=bank.example\r\n\
Received: from mail.elsewhere.example (mail.elsewhere.example [203.0.113.9]) by mx.example.org\r\n\
From: <help@bank.example>\r\n\r\nHi";
    store.set_full_body(a, "INBOX", 7, &body(fail)).unwrap();
    let w = store.sender_warning(a, "INBOX", 7).unwrap().unwrap();
    assert_eq!(w.kind, WarningKind::DmarcFailed);
    assert_eq!(w.domain, "bank.example");
    assert_eq!(w.sent_by.as_deref(), Some("mail.elsewhere.example"));
    assert_eq!(w.signed_by, None);
    // A message cached before sender_check existed, or with a generic
    // "Servizio Clienti" sender and an Aruba banner in the body, is
    // still checked.
    store
        .upsert_messages(&[MessageSummary {
            subject: "⚠️ Ultimo avviso! Il tuo dominio sta per essere sospeso".into(),
            from_name: "Servizio Clienti".into(),
            from_email: "info@rinnovo-domini.example".into(),
            ..msg(a, 10, 1000, false)
        }])
        .unwrap();
    let phishing = "From: Servizio Clienti <info@rinnovo-domini.example>\r\n\r\naruba.it\nIl tuo dominio è stato sospeso";
    store
        .set_full_body(a, "INBOX", 10, &body(phishing))
        .unwrap();
    store
        .conn
        .execute("DELETE FROM sender_check WHERE uid = 10", [])
        .unwrap();
    assert_eq!(
        store
            .sender_warning(a, "INBOX", 10)
            .unwrap()
            .map(|w| w.kind),
        Some(WarningKind::Brand {
            brand: "Aruba".into()
        })
    );
}

#[test]
fn a_sender_writes_from_the_addresses_with_their_name() {
    let mut store = Store::open_in_memory().unwrap();
    let work = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    let home = store
        .add_account(&imap_account("Personal", "matteo@posta.it", "#E0782F"))
        .unwrap();
    let from = |account, uid, name: &str, email: &str| MessageSummary {
        from_name: name.into(),
        from_email: email.into(),
        ..msg(account, uid, 100 + uid as i64, true)
    };
    store
        .upsert_messages(&[
            from(work, 1, "Luca Bianchi", "luca@ferramenta.it"),
            from(work, 2, "Luca Bianchi", "Luca@Ferramenta.it"),
            from(home, 3, "Luca Bianchi", "luca@ferramenta.it"),
            from(home, 4, "luca bianchi", "luca.bianchi@posta.it"),
            // One word is too common to tell people apart.
            from(home, 5, "Luca", "luca@other.example"),
        ])
        .unwrap();
    let found = store.sender_addresses("LUCA@ferramenta.it").unwrap();
    assert_eq!(
        found,
        [
            SenderAddress {
                email: "luca@ferramenta.it".into(),
                account: work,
                emails: 3,
                verified: false,
            },
            SenderAddress {
                email: "luca.bianchi@posta.it".into(),
                account: home,
                emails: 1,
                verified: false,
            },
        ]
    );
}

#[test]
fn sender_stats_count_what_came_and_was_opened() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    let letter = |uid, at, seen| MessageSummary {
        from_email: "News@Lume.example".into(),
        list: ListInfo {
            newsletter: true,
            ..ListInfo::default()
        },
        ..msg(a, uid, at, seen)
    };
    store
        .upsert_messages(&[
            letter(1, 100, true),
            letter(2, 200, false),
            letter(3, 10, true),
        ])
        .unwrap();
    assert_eq!(
        store.sender_stats("news@lume.example", 50).unwrap(),
        (2, 1, true)
    );
    assert_eq!(store.sender_stats("x@y.z", 0).unwrap(), (0, 0, false));
}

#[test]
fn a_logo_follows_the_message_not_the_domain() {
    use crate::sender_auth::{Method, Step, Trail};
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "matteo@example.org", "#E0782F"))
        .unwrap();
    let from = |uid| MessageSummary {
        from_email: "news@bank.example".into(),
        ..msg(a, uid, 100 + uid as i64, false)
    };
    store.upsert_messages(&[from(1), from(2), from(3)]).unwrap();
    // The account's server vouched for message 1 with DMARC.
    let checked = |result: &str, name: &str| Body {
        text: "Hello".into(),
        auth: Trail {
            from_domain: "bank.example".into(),
            steps: vec![Step::Results {
                id: "mx.example.org".into(),
                methods: vec![Method {
                    name: name.into(),
                    result: result.into(),
                    props: vec![("header.from".into(), "bank.example".into())],
                }],
            }],
            signatures: vec![],
        },
        ..Body::default()
    };
    store
        .set_full_body(a, "INBOX", 1, &checked("pass", "dmarc"))
        .unwrap();
    // Message 2 claims the same From, with nothing to show for it.
    store
        .set_full_body(a, "INBOX", 2, &Body::default())
        .unwrap();
    // Message 3 is verified only by a DKIM signature: no DMARC pass.
    let mut dkim = checked("pass", "dkim");
    if let Step::Results { methods, .. } = &mut dkim.auth.steps[0] {
        methods[0].props = vec![("header.d".into(), "bank.example".into())];
    }
    store.set_full_body(a, "INBOX", 3, &dkim).unwrap();
    assert!(store.sender_verified(a, "INBOX", 1).unwrap());
    assert!(store.logo_allowed(a, "INBOX", 1, true).unwrap());
    assert!(!store.logo_allowed(a, "INBOX", 2, false).unwrap());
    assert!(store.sender_verified(a, "INBOX", 3).unwrap());
    assert!(!store.logo_allowed(a, "INBOX", 3, false).unwrap());
    // Not kept yet: nothing proven.
    assert!(!store.logo_allowed(a, "INBOX", 9, false).unwrap());
}

#[test]
fn newsletters_have_their_own_list() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    let letter = |uid, at, seen| MessageSummary {
        from_email: "Issue@Forma.example".into(),
        list: ListInfo {
            newsletter: true,
            unsubscribe: "https://forma.example/u".into(),
            one_click: true,
            bulk: false,
        },
        ..msg(a, uid, at, seen)
    };
    let mut archived = letter(9, 50, true);
    archived.mailbox = "Archive".into();
    store
        .upsert_messages(&[
            msg(a, 1, 100, false),
            letter(2, 200, false),
            letter(3, 10, true),
            archived,
        ])
        .unwrap();
    assert_eq!(store.count(Folder::Inbox).unwrap(), 1);
    assert_eq!(store.count(Folder::Newsletters).unwrap(), 2);
    assert_eq!(
        store
            .unread_count(Folder::Newsletters, None, Section::All)
            .unwrap(),
        1
    );
    assert_eq!(
        store.list_info(a, "INBOX", 2).unwrap().unsubscribe,
        "https://forma.example/u"
    );
    // The reading time comes with the body.
    assert_eq!(store.newsletters_page(None, 0, 10).unwrap()[0].1, 0);
    store.set_body(a, "INBOX", 2, &"word ".repeat(500)).unwrap();
    let page = store.newsletters_page(Some(a), 0, 10).unwrap();
    assert_eq!(
        page.iter()
            .map(|(m, min)| (m.uid, *min))
            .collect::<Vec<_>>(),
        [(2, 3), (3, 0)]
    );
    assert_eq!(
        store.newsletters_without_body(a, 10).unwrap(),
        [("INBOX".into(), 3)]
    );
    // Newsletters aren't Inbox mail to fetch ahead.
    assert!(store
        .inbox_without_body(a, "INBOX", 10)
        .unwrap()
        .iter()
        .all(|u| *u != 3));

    // Read ones older than the cut leave for Archive, once.
    assert_eq!(store.queue_newsletter_archive(a, 100, true).unwrap(), 1);
    assert_eq!(store.queue_newsletter_archive(a, 100, true).unwrap(), 0);
    assert_eq!(store.count(Folder::Newsletters).unwrap(), 1);
    assert_eq!(store.pending_changes(a).unwrap()[0].uid, 3);

    // A sender moved to the inbox stays there, whatever comes next.
    store
        .set_sender_zone("issue@forma.example", Folder::Inbox)
        .unwrap();
    assert_eq!(store.count(Folder::Newsletters).unwrap(), 0);
    store.upsert_messages(&[letter(4, 300, false)]).unwrap();
    assert_eq!(store.count(Folder::Inbox).unwrap(), 3);
    // And one moved the other way follows.
    store
        .set_sender_zone("julia@example.org", Folder::Newsletters)
        .unwrap();
    assert_eq!(store.count(Folder::Newsletters).unwrap(), 1);

    // Unopened ones leave by their own cut.
    assert_eq!(store.queue_newsletter_archive(a, 50, false).unwrap(), 0);
    assert_eq!(store.queue_newsletter_archive(a, 150, false).unwrap(), 1);
    assert_eq!(store.count(Folder::Newsletters).unwrap(), 0);
}

#[test]
fn muted_senders_ignore_case() {
    let store = Store::open_in_memory().unwrap();
    assert!(!store.is_muted("luca@studio.it").unwrap());
    store.set_muted("Luca@Studio.it ", true).unwrap();
    assert!(store.is_muted("luca@studio.it").unwrap());
    store.set_muted("luca@studio.it", false).unwrap();
    assert!(!store.is_muted("LUCA@studio.it").unwrap());
    store.set_blocked("Spam@Shop.example ", true).unwrap();
    assert!(store.is_blocked("spam@shop.example").unwrap());
    assert!(!store.is_muted("spam@shop.example").unwrap());
    store.set_blocked("spam@shop.example", false).unwrap();
    assert!(!store.is_blocked("SPAM@shop.example").unwrap());
}

#[test]
fn automated_senders_stay_out_of_people_and_search() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "me@example.org", "#2F8F83"))
        .unwrap();
    let cases = [
        (
            "Notifications from WP <site@example.org>",
            "Site needs confirmation of the admin email",
            "",
        ),
        (
            "WordPress <site@example.net>",
            "[Site] Some plugins were updated automatically",
            "",
        ),
        (
            "Provider <service@example.org>",
            "*****SPAM***** flagged message",
            "",
        ),
        (
            "Provider <service@example.net>",
            "[SPAM] flagged message",
            "",
        ),
        (
            "Provider <service@example.com>",
            "***SPAM*** flagged message",
            "",
        ),
        ("E-invoicing <noreply@invoice.example>", "Invoice", ""),
        (
            "CMS <admin@cms.example>",
            "Site update",
            "X-Mailer: WordPress/6.8\r\n",
        ),
        (
            "CMS <admin@cms2.example>",
            "Site update",
            "X-WP-Notification: plugin-update\r\n",
        ),
        (
            "Service <hello@service.example>",
            "Notice",
            "X-Auto-Response-Suppress: All\r\n",
        ),
        (
            "Service <hello@service2.example>",
            "Notice",
            "Auto-Submitted: auto-generated\r\n",
        ),
        (
            "Service <hello@service3.example>",
            "Notice",
            "Precedence: junk\r\n",
        ),
        (
            "List <hello@list.example>",
            "Notice",
            "List-Id: <list.example>\r\n",
        ),
        (
            "Shop <hello@shop.example>",
            "Notice",
            "List-Unsubscribe: <https://shop.example/leave>\r\n",
        ),
    ];
    for (i, (sender, subject, headers)) in cases.iter().enumerate() {
        let raw = format!("From: {sender}\r\nSubject: {subject}\r\n{headers}\r\nour automatic systems flagged the attached email as SPAM");
        let parsed = mail_parser::MessageParser::default()
            .parse(raw.as_bytes())
            .unwrap();
        let from = parsed.from().unwrap().first().unwrap();
        let mut m = msg(a, i as u32 + 1, i as i64, true);
        m.from_name = from.name().unwrap_or_default().into();
        m.from_email = from.address().unwrap().into();
        m.subject = subject.to_string();
        m.list = crate::newsletter::list_info(&parsed);
        store.upsert_messages(&[m.clone()]).unwrap();
        assert!(!store.by_person(a, "INBOX", m.uid).unwrap(), "{sender}");
        let query = Query::parse(&m.from_email);
        assert!(
            store.search_people(&query, 10).unwrap().is_empty(),
            "{sender}"
        );
        assert!(crate::notify::automated(&parsed), "{sender}");
    }
    let mut person = msg(a, 100, 100, true);
    person.from_name = "Giulia Rossi".into();
    person.from_email = "giulia@example.org".into();
    person.subject = "Can you check my WordPress plugins?".into();
    store.upsert_messages(&[person]).unwrap();
    assert!(store.by_person(a, "INBOX", 100).unwrap());
    assert_eq!(
        store
            .search_people(&Query::parse("giulia"), 10)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .conversations_page(Folder::Inbox, None, Section::Notifications, 0, 50)
            .unwrap()
            .len(),
        // Unsubscribe mail retains the existing Newsletters destination.
        cases.len() - 1
    );
}

#[test]
fn attached_spam_reports_are_automatic_but_personal_forwards_are_people() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "me@example.org", "#2F8F83"))
        .unwrap();
    let mut m = msg(a, 1, 100, true);
    m.from_email = "service@provider.example".into();
    m.subject = "Spam report".into();
    store.upsert_messages(&[m.clone()]).unwrap();
    assert!(store.by_person(a, "INBOX", 1).unwrap());
    store
        .conn
        .execute(
            "INSERT INTO attachment (account, mailbox, uid, part, name, mime, size)
            VALUES (?1, 'INBOX', 1, 1, 'original.eml', 'message/rfc822', 100)",
            params![a.0],
        )
        .unwrap();
    assert!(!store.by_person(a, "INBOX", 1).unwrap());
    assert!(store
        .search_people(&Query::parse("service"), 10)
        .unwrap()
        .is_empty());
    m.subject = "Fwd: Dinner".into();
    store.upsert_messages(&[m]).unwrap();
    assert!(store.by_person(a, "INBOX", 1).unwrap());
}

#[test]
fn people_you_wrote_to_bulk_mail_and_moved_senders() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
    let from = |uid, email: &str| {
        let mut m = msg(a, uid, 100 + uid as i64, true);
        m.from_email = email.into();
        m
    };
    // A person writing through a group, a B&B at info@ (a role address
    // alone is a person), a bank alert sent as bulk mail, an Italian
    // notice and a plain person.
    let mut group = from(1, "anna@school.example");
    group.list.unsubscribe = "mailto:leave@school.example".into();
    let bnb = from(2, "info@bnb.example");
    let mut bank = from(3, "security@bank.example");
    bank.list.bulk = true;
    let notice = from(4, "avvisi@comune.example");
    let person = from(5, "sara@example.org");
    store
        .upsert_messages(&[group, bnb, bank, notice, person])
        .unwrap();
    let people = |store: &Store| -> Vec<u32> {
        let mut uids: Vec<u32> = store
            .conversations_page(Folder::Inbox, None, Section::People, 0, 10)
            .unwrap()
            .iter()
            .map(|c| c.latest.uid)
            .collect();
        uids.sort();
        uids
    };
    assert_eq!(people(&store), [2, 5]);
    // Written to (one address in mixed case): People from then on.
    let mut sent = from(20, "matteo@studio.it");
    sent.mailbox = "Sent".into();
    sent.reply.recipients = "anna@school.example Info@BnB.example".into();
    store.upsert_messages(&[sent]).unwrap();
    assert_eq!(people(&store), [1, 2, 5]);
    // Moved by hand, either way.
    store
        .set_sender_side("Security@bank.example", Some(true))
        .unwrap();
    store
        .set_sender_side("sara@example.org", Some(false))
        .unwrap();
    assert_eq!(people(&store), [1, 2, 3]);
    assert!(!store.by_person(a, "INBOX", 5).unwrap());
    store.set_sender_side("sara@example.org", None).unwrap();
    assert_eq!(people(&store), [1, 2, 3, 5]);
}

#[test]
fn role_addresses_need_another_signal() {
    use crate::notify::{self, Arrival, Settings};
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "me@studio.example", "#2F8F83"))
        .unwrap();
    let own = store
        .add_account(&imap_account("Studio", "info@recore.example", "#2F8F83"))
        .unwrap();
    store.add_alias(own, "billing@recore.example").unwrap();
    store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
    let now = 1_000_000;
    let arrive = |uid: u32, raw: &str| {
        let parsed = mail_parser::MessageParser::default()
            .parse(raw.as_bytes())
            .unwrap();
        let mut m = msg(a, uid, now - 60, false);
        m.from_email = parsed
            .from()
            .unwrap()
            .first()
            .unwrap()
            .address()
            .unwrap()
            .into();
        m.subject = parsed.subject().unwrap_or_default().into();
        m.list = crate::newsletter::list_info(&parsed);
        Arrival {
            summary: m,
            automated: notify::automated(&parsed),
        }
    };
    let arrivals = [
        // A small business replying in a thread from info@.
        arrive(
            1,
            "From: Small Biz <info@smallbiz.example>\r\nSubject: Re: Quote\r\nIn-Reply-To: <q@studio.example>\r\n\r\nHere it is",
        ),
        // A shop's newsletter from info@.
        arrive(
            2,
            "From: Shop <info@shop.example>\r\nSubject: Sale\r\nList-Unsubscribe: <https://shop.example/u>\r\n\r\nSale",
        ),
        // An automatic bill from billing@.
        arrive(
            3,
            "From: Vendor <billing@vendor.example>\r\nSubject: Invoice\r\nAuto-Submitted: auto-generated\r\n\r\nDue",
        ),
        arrive(
            4,
            "From: Vendor <no-reply@vendor.example>\r\nSubject: Receipt\r\n\r\nPaid",
        ),
        // The person's own other account, automatic or not.
        arrive(
            5,
            "From: Recore <info@recore.example>\r\nSubject: Contact form\r\nAuto-Submitted: auto-generated\r\n\r\nNew message",
        ),
    ];
    store
        .upsert_messages(
            &arrivals
                .iter()
                .map(|a| a.summary.clone())
                .collect::<Vec<_>>(),
        )
        .unwrap();
    let people = |store: &Store| -> Vec<u32> {
        let mut uids: Vec<u32> = store
            .conversations_page(Folder::Inbox, None, Section::People, 0, 10)
            .unwrap()
            .iter()
            .map(|c| c.latest.uid)
            .collect();
        uids.sort();
        uids
    };
    let notified = |store: &Store| -> Vec<u32> {
        let mut arrived = arrivals.to_vec();
        notify::known_people(store, &mut arrived).unwrap();
        let mut uids: Vec<u32> = notify::notices(&arrived, &Settings::default(), now)
            .iter()
            .map(|n| n.uid)
            .collect();
        uids.sort();
        uids
    };
    assert_eq!(people(&store), [1]);
    assert_eq!(
        store
            .search_people(&Query::parse("smallbiz"), 10)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(notified(&store), [1, 5]);
    // Own addresses are never machines.
    for own in [
        "info@recore.example",
        "Billing@Recore.example",
        "me@studio.example",
    ] {
        assert!(store.known_person(own).unwrap(), "{own}");
    }
    assert!(!store.known_person("billing@vendor.example").unwrap());
    // Once the person writes to billing@, it is a person.
    let mut sent = msg(a, 20, now - 120, true);
    sent.mailbox = "Sent".into();
    sent.from_email = "me@studio.example".into();
    sent.reply.recipients = "Billing@Vendor.example".into();
    store.upsert_messages(&[sent]).unwrap();
    assert_eq!(people(&store), [1, 3]);
    assert_eq!(notified(&store), [1, 3, 5]);
    // A conversation the person replied to (to the hotel's Reply-To):
    // the automatic confirmation in it is a person's, a bounce is not.
    let in_thread = |uid: u32, at: i64, from: &str, references: &str| {
        let mut m = msg(a, uid, at, false);
        m.from_email = from.into();
        m.subject = "Room for Friday".into();
        m.reply.message_id = format!("<m{uid}@hotel.example>");
        m.reply.references = references.into();
        m.list.bulk = true;
        m
    };
    let request = in_thread(30, now - 600, "booking@hotel.example", "");
    let mut reply = msg(a, 31, now - 500, true);
    reply.mailbox = "Sent".into();
    reply.from_email = "me@studio.example".into();
    reply.subject = "Re: Room for Friday".into();
    reply.reply.message_id = "<r31@studio.example>".into();
    reply.reply.references = "<m30@hotel.example>".into();
    reply.reply.recipients = "desk@hotel.example".into();
    let confirmed = in_thread(
        32,
        now - 30,
        "booking@hotel.example",
        "<r31@studio.example>",
    );
    let bounce = in_thread(
        33,
        now - 20,
        "mailer-daemon@hotel.example",
        "<r31@studio.example>",
    );
    store
        .upsert_messages(&[request, reply, confirmed.clone()])
        .unwrap();
    assert_eq!(
        store.thread_of(a, "INBOX", 32).unwrap(),
        store.thread_of(a, "INBOX", 30).unwrap()
    );
    assert_eq!(people(&store), [1, 3, 32]);
    store
        .upsert_messages(std::slice::from_ref(&bounce))
        .unwrap();
    assert_eq!(people(&store), [1, 3]);
    let mut late = vec![
        Arrival {
            summary: confirmed,
            automated: true,
        },
        Arrival {
            summary: bounce,
            automated: true,
        },
    ];
    notify::known_people(&store, &mut late).unwrap();
    assert!(!late[0].automated);
    assert!(late[1].automated);
}

#[test]
fn mailing_domains_and_forwarded_vault_mail() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
    let from = |uid, email: &str, subject: &str| {
        let mut m = msg(a, uid, 100 + uid as i64, true);
        m.from_email = email.into();
        m.subject = subject.into();
        m
    };
    // Automated mail with no list headers, then people.
    let messages = [
        from(
            1,
            "Windowsinsiderprogram@e-mails.microsoft.com",
            "Build 26100",
        ),
        from(2, "ae-daily-picks09@deals.aliexpress.com", "Picks for you"),
        from(3, "cathay-noreply@e.cathaypacific.com", "Account summary"),
        from(4, "wordpress@matteo.example", "New comment"),
        from(5, "marcello@example.org", "Fwd: Il tuo ordine SLG Store"),
        from(6, "shop@store.example", "Your order"),
        from(7, "luca@mail.example", "Dinner"),
        from(8, "orders@store.example", "Receipt"),
    ];
    store.upsert_messages(&messages).unwrap();
    // Vault cards: the forwarded order, an order from a shop he wrote
    // to and a receipt from one he didn't.
    for uid in [5, 6, 8] {
        store
            .conn
            .execute(
                "INSERT INTO vault_card (account, mailbox, uid, key, data)
                     VALUES (?1, 'INBOX', ?2, ?3, '{}')",
                params![a.0, uid, format!("k{uid}")],
            )
            .unwrap();
    }
    let mut sent = from(20, "matteo@studio.it", "Question");
    sent.mailbox = "Sent".into();
    sent.reply.recipients = "shop@store.example".into();
    store.upsert_messages(&[sent]).unwrap();
    let mut people: Vec<u32> = store
        .conversations_page(Folder::Inbox, None, Section::People, 0, 10)
        .unwrap()
        .iter()
        .map(|c| c.latest.uid)
        .collect();
    people.sort();
    assert_eq!(people, [5, 6, 7]);
    // The reader connection knows the same functions.
    assert!(machine_address("news@e.brand.example"));
    assert!(machine_address("sender@email2.brand.example"));
    assert!(machine_address("transaction@notice.aliexpress.com"));
    assert!(!machine_address("anna@mail.ru"));
    assert!(!machine_address("anna.rossi@mail.polimi.it"));
    assert!(forwarded("  Fwd: x") && !forwarded("Forward planning"));
}

#[test]
fn the_inbox_splits_into_people_and_notifications() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "w@example.org", "#2F8F83"))
        .unwrap();
    let mut shop = msg(a, 2, 200, false);
    shop.from_email = "no-reply@shop.example".into();
    let mut alert = msg(a, 3, 300, true);
    alert.from_email = "alerts@bank.example".into();
    store
        .upsert_messages(&[msg(a, 1, 100, false), shop, alert])
        .unwrap();
    let uids = |section| -> Vec<u32> {
        store
            .conversations_page(Folder::Inbox, None, section, 0, 10)
            .unwrap()
            .iter()
            .map(|c| c.latest.uid)
            .collect()
    };
    assert_eq!(uids(Section::People), [1]);
    assert_eq!(uids(Section::Notifications), [3, 2]);
    assert!(store.by_person(a, "INBOX", 1).unwrap());
    assert!(!store.by_person(a, "INBOX", 2).unwrap());
    assert_eq!(uids(Section::All), [3, 2, 1]);
    let unread = |section| store.unread_count(Folder::Inbox, Some(a), section).unwrap();
    assert_eq!(
        (unread(Section::People), unread(Section::Notifications)),
        (1, 1)
    );
    assert_eq!(
        store
            .conversation_count_between(Folder::Inbox, None, Section::Notifications, 0, 250)
            .unwrap(),
        1
    );
}

#[test]
fn unopened_newsletters_leave_nightly_when_turned_on() {
    use crate::pending::{
        archive_unopened_newsletters, ARCHIVE_UNOPENED_NEWSLETTERS, NEWSLETTERS_UNOPENED,
        UNOPENED_ARCHIVED,
    };
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    let letter = |uid, at, seen| MessageSummary {
        from_email: "issue@forma.example".into(),
        list: ListInfo {
            newsletter: true,
            unsubscribe: "https://forma.example/u".into(),
            one_click: true,
            bulk: false,
        },
        ..msg(a, uid, at, seen)
    };
    let day = 24 * 60 * 60;
    let now = 100 * day;
    store
        .upsert_messages(&[
            letter(1, now - NEWSLETTERS_UNOPENED - day, false),
            letter(2, now - NEWSLETTERS_UNOPENED - day, true),
            letter(3, now - day, false),
        ])
        .unwrap();
    let store = Mutex::new(store);
    // Off unless turned on.
    assert_eq!(archive_unopened_newsletters(&store, a, now).unwrap(), 0);
    store
        .lock()
        .unwrap()
        .set_setting(ARCHIVE_UNOPENED_NEWSLETTERS, "on")
        .unwrap();
    assert_eq!(archive_unopened_newsletters(&store, a, now).unwrap(), 1);
    let mut s = store.lock().unwrap();
    assert_eq!(s.pending_changes(a).unwrap()[0].uid, 1);
    assert_eq!(s.setting(UNOPENED_ARCHIVED).unwrap().as_deref(), Some("1"));
    s.upsert_messages(&[letter(4, now - NEWSLETTERS_UNOPENED - day, false)])
        .unwrap();
    drop(s);
    // Once a day.
    assert_eq!(
        archive_unopened_newsletters(&store, a, now + 3600).unwrap(),
        0
    );
    assert_eq!(
        archive_unopened_newsletters(&store, a, now + day).unwrap(),
        1
    );
    let s = store.lock().unwrap();
    assert_eq!(s.setting(UNOPENED_ARCHIVED).unwrap().as_deref(), Some("2"));
    // Kept on this device: the sync space leaves it out.
    let tables = space_rows_of(&s);
    let keys: Vec<&str> = tables["setting"]
        .values()
        .filter_map(|r| r.v["key"].as_str())
        .collect();
    assert!(keys.contains(&ARCHIVE_UNOPENED_NEWSLETTERS));
    assert!(!keys.iter().any(|k| k.starts_with("nightly.")));
}
