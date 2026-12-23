//! Accounts, aliases, groups, signatures and settings.

use rusqlite::params;

use super::{imap_account, msg};
use crate::groups::{AddressGroup, GroupAddress, Within};
use crate::model::{
    Account, AccountId, AccountKind, Folder, MessageSummary, Section, Security, Server,
};
use crate::search::Query;
use crate::signature::{Accent, Logo, Signature, Template};
use crate::store::{MessageTemplate, Result, Store, StoreError};

#[test]
fn aliases_and_what_sent_mail_suggests() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    store.set_folder_role(a, Folder::Sent, "Sent").unwrap();
    let sent = |uid, from: &str| MessageSummary {
        mailbox: "Sent".into(),
        from_email: from.into(),
        ..msg(a, uid, 100, true)
    };
    store
        .upsert_messages(&[
            sent(1, "Matteo@studio.it"),
            sent(2, "info@studio.it"),
            sent(3, "fatture@studio.it"),
            sent(4, "Fatture@studio.it"),
        ])
        .unwrap();
    assert_eq!(
        store.alias_suggestions(a).unwrap(),
        ["fatture@studio.it", "info@studio.it"]
    );
    store.add_alias(a, " Fatture@studio.it").unwrap();
    store.add_alias(a, "matteo@studio.it").unwrap();
    assert_eq!(store.aliases(a).unwrap(), ["fatture@studio.it"]);
    assert_eq!(store.alias_suggestions(a).unwrap(), ["info@studio.it"]);
    assert_eq!(
        store.own_addresses(a).unwrap(),
        ["matteo@studio.it", "fatture@studio.it"]
    );

    let g = store
        .save_address_group(&AddressGroup {
            name: "Work".into(),
            color: "#2F8F83".into(),
            separate_inbox: true,
            notify: true,
            addresses: vec![
                GroupAddress {
                    account: a,
                    email: "matteo@studio.it".into(),
                },
                GroupAddress {
                    account: a,
                    email: "fatture@studio.it".into(),
                },
            ],
            ..Default::default()
        })
        .unwrap();
    store.remove_alias(a, "fatture@studio.it").unwrap();
    assert!(store.aliases(a).unwrap().is_empty());
    assert_eq!(store.address_groups().unwrap()[0].addresses.len(), 1);
    assert_eq!(store.group_of("MATTEO@studio.it").unwrap(), Some(g));
}

#[test]
fn an_address_is_in_one_group_at_most() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    let b = store
        .add_account(&imap_account("Lumen", "matteo@lumen.design", "#C2417A"))
        .unwrap();
    let addr = |account, e: &str| GroupAddress {
        account,
        email: e.into(),
    };
    let work = AddressGroup {
        name: "Work".into(),
        color: "#2F8F83".into(),
        send_from: "matteo@lumen.design".into(),
        addresses: vec![addr(a, "matteo@studio.it"), addr(b, "matteo@lumen.design")],
        ..Default::default()
    };
    let w = store.save_address_group(&work).unwrap();
    let p = store
        .save_address_group(&AddressGroup {
            name: "Projects".into(),
            color: "#C2417A".into(),
            addresses: vec![addr(b, "matteo@lumen.design")],
            ..Default::default()
        })
        .unwrap();
    let groups = store.address_groups().unwrap();
    assert_eq!(groups.iter().map(|g| g.id).collect::<Vec<_>>(), [w, p]);
    assert_eq!(groups[0].addresses, [addr(a, "matteo@studio.it")]);
    assert_eq!(groups[0].send_from, "matteo@lumen.design");
    assert_eq!(groups[0].sender().unwrap().email, "matteo@studio.it");
    store
        .save_address_group(&AddressGroup {
            id: w,
            name: "Studio".into(),
            ..work.clone()
        })
        .unwrap();
    let groups = store.address_groups().unwrap();
    assert_eq!(groups[0].name, "Studio");
    assert!(groups[1].addresses.is_empty());
    store.delete_address_group(w).unwrap();
    assert_eq!(store.address_groups().unwrap().len(), 1);
    assert_eq!(store.group_of("matteo@studio.it").unwrap(), None);
}

#[test]
fn a_group_lists_the_mail_written_to_its_addresses() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "matteo@studio.it", "#2F8F83"))
        .unwrap();
    let b = store
        .add_account(&imap_account("Home", "teo@posta.it", "#E0782F"))
        .unwrap();
    store.add_alias(a, "fatture@studio.it").unwrap();
    store.add_alias(a, "info@studio.it").unwrap();
    let to = |account, uid, recipients: &str| {
        let mut m = msg(account, uid, 100 + uid as i64, false);
        m.reply.recipients = recipients.into();
        m
    };
    store
        .upsert_messages(&[
            to(a, 1, "matteo@studio.it"),
            to(a, 2, "fatture@studio.it luca@studio.it"),
            to(a, 3, "info@studio.it"),
            to(a, 4, ""),
            to(b, 5, "teo@posta.it"),
        ])
        .unwrap();
    let addr = |account, e: &str| GroupAddress {
        account,
        email: e.into(),
    };
    let g = store
        .save_address_group(&AddressGroup {
            name: "Work".into(),
            color: "#2F8F83".into(),
            addresses: vec![addr(a, "Matteo@studio.it"), addr(a, "fatture@studio.it")],
            notify: true,
            ..Default::default()
        })
        .unwrap();
    let uids = |within: Within| {
        let mut v: Vec<u32> = store
            .conversations_page(Folder::Inbox, within, Section::All, 0, 10)
            .unwrap()
            .into_iter()
            .map(|c| c.latest.uid)
            .collect();
        v.sort();
        v
    };
    // The account's own address has what went to none of its aliases.
    assert_eq!(uids(Within::Group(g)), [1, 2, 4]);
    assert_eq!(
        uids(Within::Address {
            group: g,
            email: "fatture@studio.it".into()
        }),
        [2]
    );
    assert_eq!(
        uids(Within::Address {
            group: g,
            email: "matteo@studio.it".into()
        }),
        [1, 4]
    );
    assert_eq!(
        uids(Within::Address {
            group: g,
            email: "o'brien@studio.it".into()
        }),
        Vec::<u32>::new()
    );
    assert_eq!(
        store
            .unread_count(Folder::Inbox, Within::Group(g), Section::All)
            .unwrap(),
        3
    );
    assert_eq!(
        store
            .conversation_count(Folder::Inbox, Within::Group(g), Section::All)
            .unwrap(),
        3
    );
    // Search narrows to the group the same way.
    let found = |q: &str| {
        let mut v: Vec<u32> = store
            .search(&Query::parse(q), 10)
            .unwrap()
            .hits
            .into_iter()
            .map(|h| h.message.uid)
            .collect();
        v.sort();
        v
    };
    assert_eq!(found(&format!("group:{g}")), [1, 2, 4]);
    assert_eq!(
        store.indexed(&Query::parse(&format!("group:{g}"))).unwrap(),
        3
    );

    // A group with notices off keeps its mail quiet.
    assert!(store.notifies(a, "fatture@studio.it").unwrap());
    let mut work = store.address_groups().unwrap().remove(0);
    work.notify = false;
    store.save_address_group(&work).unwrap();
    assert!(!store.notifies(a, "fatture@studio.it").unwrap());
    assert!(!store.notifies(a, "").unwrap());
    assert!(store.notifies(a, "info@studio.it").unwrap());
    assert!(store.notifies(b, "teo@posta.it").unwrap());
}

#[test]
fn keeps_an_away_message_per_account() {
    let store = Store::open_in_memory().unwrap();
    let id = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    assert_eq!(store.away_message(id).unwrap(), None);
    let mut s = crate::away::Stored {
        message: crate::away::AwayMessage {
            on: true,
            start: Some(20_388),
            end: None,
            subject: "Away".into(),
            body: "Back soon".into(),
        },
        zone: 60,
        placed: true,
        device_dates: false,
    };
    store.set_away_message(id, &s).unwrap();
    assert_eq!(store.away_message(id).unwrap(), Some(s.clone()));
    s.message.on = false;
    s.placed = false;
    store.set_away_message(id, &s).unwrap();
    assert_eq!(store.away_messages().unwrap(), [(id, s)]);
    store.remove_account(id).unwrap();
    assert!(store.away_messages().unwrap().is_empty());
}

#[test]
fn accounts_round_trip() {
    let store = Store::open_in_memory().unwrap();
    let a = imap_account("Work", "a@example.org", "#2F8F83");
    let id = store.add_account(&a).unwrap();
    let jmap = Account {
        id: AccountId(0),
        name: "Fastmail".into(),
        email: "b@example.org".into(),
        sender_name: String::new(),
        color: "#8B5CD6".into(),
        kind: AccountKind::Jmap {
            session_url: "https://api.example.org/jmap/session".into(),
            username: String::new(),
        },
    };
    store.add_account(&jmap).unwrap();

    let all = store.accounts().unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0], Account { id, ..a });
    assert_eq!(all[1].kind, jmap.kind);
}

#[test]
fn an_account_changes_its_name_color_and_servers_but_keeps_its_mail() {
    let store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    let mut account = store.account(a).unwrap().unwrap();
    account.name = "Studio".into();
    account.sender_name = "Matteo Rossi".into();
    account.color = "#8B5CD6".into();
    account.kind = AccountKind::Imap {
        imap: Server {
            host: "mail.studio.it".into(),
            port: 143,
            security: Security::StartTls,
        },
        smtp: Server {
            host: "mail.studio.it".into(),
            port: 465,
            security: Security::Tls,
        },
        username: "matteo".into(),
    };
    store.update_account(&account).unwrap();
    assert_eq!(store.account(a).unwrap().unwrap(), account);
    assert_eq!(store.accounts().unwrap().len(), 1);
}

#[test]
fn templates_keep_and_list_the_last_used_first() {
    let store = Store::open_in_memory().unwrap();
    let t = |name: &str| MessageTemplate {
        name: name.into(),
        body: format!("Text of {name}"),
        ..MessageTemplate::default()
    };
    let invoice = store.save_message_template(&t("Invoice attached")).unwrap();
    let thanks = store.save_message_template(&t("Thanks, received")).unwrap();
    let names = || -> Vec<String> {
        store
            .message_templates()
            .unwrap()
            .into_iter()
            .map(|t| t.name)
            .collect()
    };
    assert_eq!(names(), ["Invoice attached", "Thanks, received"]);
    store.message_template_used(thanks, 10).unwrap();
    assert_eq!(names(), ["Thanks, received", "Invoice attached"]);
    store
        .save_message_template(&MessageTemplate {
            id: invoice,
            subject: "Invoice for October".into(),
            ..t("Invoice attached")
        })
        .unwrap();
    assert_eq!(
        store.message_templates().unwrap()[1].subject,
        "Invoice for October"
    );
    store.delete_message_template(thanks).unwrap();
    assert_eq!(names(), ["Invoice attached"]);
}

#[test]
fn deleting_account_removes_its_messages() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    store.upsert_messages(&[msg(a, 1, 100, false)]).unwrap();
    store
        .conn
        .execute("DELETE FROM account WHERE id = ?1", params![a.0])
        .unwrap();
    assert!(store.unified(Folder::Inbox, None, 10).unwrap().is_empty());
}

#[test]
fn signatures_keep_one_job_each_per_account() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    let b = store
        .add_account(&imap_account("Personal", "b@example.org", "#E0782F"))
        .unwrap();
    let work = Signature {
        account: a,
        label: "Work".into(),
        name: "Matteo Neri".into(),
        accent: Accent::Terracotta,
        template: Template::Logo,
        logo: Some(Logo {
            mime: "image/png".into(),
            data: vec![9; 10],
        }),
        for_new: true,
        for_replies: true,
        ..Default::default()
    };
    let w = store.save_signature(&work).unwrap();
    let short = Signature {
        account: a,
        label: "Short".into(),
        name: "Matteo".into(),
        for_replies: true,
        ..Default::default()
    };
    let s = store.save_signature(&short).unwrap();
    let other = Signature {
        account: b,
        label: "Home".into(),
        for_new: true,
        ..Default::default()
    };
    store.save_signature(&other).unwrap();

    let all = store.signatures().unwrap();
    assert_eq!(all.len(), 3);
    let got = store.signature(w).unwrap().unwrap();
    assert_eq!(got.template, Template::Logo);
    assert_eq!(got.accent, Accent::Terracotta);
    assert_eq!(got.logo.unwrap().data, vec![9; 10]);
    // Short took replies from Work; the other account kept its own.
    assert!(got.for_new && !got.for_replies);
    assert!(store.signature(s).unwrap().unwrap().for_replies);
    assert!(all.iter().any(|x| x.account == b && x.for_new));

    let mut edited = store.signature(s).unwrap().unwrap();
    edited.for_new = true;
    edited.name = "Teo".into();
    store.save_signature(&edited).unwrap();
    assert!(!store.signature(w).unwrap().unwrap().for_new);
    assert_eq!(store.signature(s).unwrap().unwrap().name, "Teo");

    store.delete_signature(s).unwrap();
    assert_eq!(store.signatures().unwrap().len(), 2);
    // They go with their account.
    store.remove_account(a).unwrap();
    assert_eq!(store.signatures().unwrap().len(), 1);
}

#[test]
fn all_or_nothing_keeps_every_write_or_none() {
    let store = Store::open_in_memory().unwrap();
    store.set_setting("a", "before").unwrap();
    let failed: Result<()> = store.all_or_nothing(|s| {
        s.set_setting("a", "after")?;
        s.set_setting("b", "new")?;
        Err(StoreError::HeldHere)
    });
    assert!(failed.is_err());
    assert_eq!(store.setting("a").unwrap().as_deref(), Some("before"));
    assert_eq!(store.setting("b").unwrap(), None);
    store
        .all_or_nothing(|s| s.set_setting("a", "after"))
        .unwrap();
    assert_eq!(store.setting("a").unwrap().as_deref(), Some("after"));
}

#[test]
fn contact_groups_keep_their_addresses_and_leave_a_mark_when_deleted() {
    use crate::contact_groups::ContactGroup;
    let store = Store::open_in_memory().unwrap();
    let uid = store
        .save_contact_group(
            &ContactGroup {
                uid: String::new(),
                name: " Book club ".into(),
                addresses: vec![
                    "Luca <luca@example.org>, giulia@example.org".into(),
                    "nope".into(),
                ],
            },
            100,
        )
        .unwrap();
    store
        .save_contact_group(
            &ContactGroup {
                uid: String::new(),
                name: "Accountants".into(),
                addresses: vec!["studio@example.org".into()],
            },
            100,
        )
        .unwrap();
    let groups = store.contact_groups().unwrap();
    assert_eq!(
        groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(),
        ["Accountants", "Book club"]
    );
    assert_eq!(
        groups[1].addresses,
        ["Luca <luca@example.org>", "giulia@example.org"]
    );
    // Edited in place.
    store
        .save_contact_group(
            &ContactGroup {
                uid: uid.clone(),
                name: "Book club".into(),
                addresses: vec!["marco@example.org".into()],
            },
            200,
        )
        .unwrap();
    assert_eq!(
        store.contact_groups().unwrap()[1].addresses,
        ["marco@example.org"]
    );
    store.delete_contact_group(&uid, 300).unwrap();
    assert_eq!(store.contact_groups().unwrap().len(), 1);
    let (deleted, at): (bool, i64) = store
        .conn
        .query_row(
            "SELECT deleted, updated_at FROM contact_group WHERE uid = ?1",
            params![uid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(deleted);
    assert_eq!(at, 300);
}
