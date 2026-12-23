//! The Vault's cards.

use super::{imap_account, msg};
use crate::model::{Folder, ListInfo, MessageSummary, ReplyInfo};
use crate::store::{Store, VAULT_SPAN};

#[test]
fn a_failed_charge_is_settled_by_a_later_receipt() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    let now = 1_792_060_200;
    let mail = |uid, at, subject: &str| MessageSummary {
        from_name: "Acme".into(),
        subject: subject.into(),
        reply: ReplyInfo {
            message_id: format!("<{uid}@acme.example>"),
            ..ReplyInfo::default()
        },
        ..msg(a, uid, at, false)
    };
    store
        .upsert_messages(&[
            mail(
                1,
                now - 3000,
                "There was a problem with your recent payment for Acme",
            ),
            mail(2, now - 2000, "Your payment failed"),
        ])
        .unwrap();
    for uid in [1, 2] {
        store
            .set_body(
                a,
                "INBOX",
                uid,
                "Your recent Acme payment has failed. Update your card.",
            )
            .unwrap();
    }
    store.vault_unchecked(a, "INBOX", now, 100).unwrap();
    let cards = store.vault_cards(None, 0).unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!((cards[0].0.uid, cards[0].2.status.as_str()), (2, "failed"));
    assert!(!cards[0].2.paid);

    store
        .upsert_messages(&[mail(3, now - 1000, "Your Acme receipt")])
        .unwrap();
    store
        .set_body(a, "INBOX", 3, "Thank you for your payment.\nTotal: €9.99")
        .unwrap();
    store.vault_unchecked(a, "INBOX", now, 100).unwrap();
    let cards = store.vault_cards(None, 0).unwrap();
    assert_eq!(cards.len(), 2);
    assert!(cards.iter().all(|(_, _, c)| c.paid));
}

#[test]
fn features_turned_off_stop_and_pick_up_again() {
    use crate::features::{NEWSLETTERS, VAULT};
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    let now = 1_792_060_200;
    let letter = MessageSummary {
        from_email: "issue@forma.example".into(),
        list: ListInfo {
            newsletter: true,
            unsubscribe: "https://forma.example/u".into(),
            one_click: true,
            bulk: false,
        },
        ..msg(a, 2, now - 200, false)
    };
    let lunch = MessageSummary {
        subject: "Lunch on Friday?".into(),
        reply: ReplyInfo {
            message_id: "<1@club.example>".into(),
            ..ReplyInfo::default()
        },
        ..msg(a, 1, now - 100, false)
    };

    // Newsletters off: they stay in the inbox, new ones too.
    store.set_feature(NEWSLETTERS, false).unwrap();
    store.upsert_messages(&[letter]).unwrap();
    assert_eq!(store.count(Folder::Newsletters).unwrap(), 0);
    assert_eq!(store.count(Folder::Inbox).unwrap(), 1);
    assert!(store.newsletters_without_body(a, 10).unwrap().is_empty());
    // On again: back to their own list, unsubscribe kept.
    store.set_feature(NEWSLETTERS, true).unwrap();
    assert_eq!(store.count(Folder::Newsletters).unwrap(), 1);
    assert_eq!(store.count(Folder::Inbox).unwrap(), 0);
    assert_eq!(
        store.list_info(a, "INBOX", 2).unwrap().unsubscribe,
        "https://forma.example/u"
    );
    // A sender moved to the inbox stays there.
    store
        .set_sender_zone("issue@forma.example", Folder::Inbox)
        .unwrap();
    store.set_feature(NEWSLETTERS, false).unwrap();
    store.set_feature(NEWSLETTERS, true).unwrap();
    assert_eq!(store.count(Folder::Newsletters).unwrap(), 0);

    // Vault off: no card is read, and none is shown.
    store.set_feature(VAULT, false).unwrap();
    store.upsert_messages(&[lunch]).unwrap();
    store
        .set_body(a, "INBOX", 1, "See you at the club.")
        .unwrap();
    store.pin_to_vault(a, "INBOX", 1, now).unwrap();
    assert!(store
        .vault_unchecked(a, "INBOX", now, 100)
        .unwrap()
        .is_empty());
    assert!(store.vault_cards(None, 0).unwrap().is_empty());
    // On again: the mail already here makes its card.
    store.set_feature(VAULT, true).unwrap();
    store.vault_unchecked(a, "INBOX", now, 100).unwrap();
    assert_eq!(store.vault_cards(None, 0).unwrap().len(), 1);
    // Off hides the cards made, and keeps them.
    store.set_feature(VAULT, false).unwrap();
    assert!(store.vault_cards(None, 0).unwrap().is_empty());
    store.set_feature(VAULT, true).unwrap();
    assert_eq!(store.vault_cards(None, 0).unwrap().len(), 1);
}

#[test]
fn a_parcel_keeps_its_order_total_and_first_day() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    let now = 1_792_060_200;
    let mail = |uid, at, subject: &str| MessageSummary {
        from_name: "Montagna Shop".into(),
        subject: subject.into(),
        reply: ReplyInfo {
            message_id: format!("<{uid}@shop.example>"),
            ..ReplyInfo::default()
        },
        ..msg(a, uid, at, false)
    };
    store
        .upsert_messages(&[
            mail(1, now - 3 * 86_400, "Your order has shipped"),
            mail(2, now - 1000, "Your order was delivered"),
        ])
        .unwrap();
    let tracking = "Tracking number: 1Z999AA10123456784";
    store
        .set_body(
            a,
            "INBOX",
            1,
            &format!("{tracking}\nOrder total: €124.78\nFree returns for 100 days."),
        )
        .unwrap();
    store
        .set_body(
            a,
            "INBOX",
            2,
            &format!("Your parcel has been delivered.\n{tracking}"),
        )
        .unwrap();
    store.vault_unchecked(a, "INBOX", now, 100).unwrap();
    let cards = store.vault_cards(None, 0).unwrap();
    assert_eq!(cards.len(), 1);
    let card = &cards[0].2;
    assert_eq!(card.stage, crate::vault::Stage::Delivered);
    assert_eq!(card.amount, Some(12478));
    assert_eq!(card.return_days, 100);
    assert_eq!(card.first, "2026-10-12");
}

#[test]
fn mail_moved_to_the_vault_keeps_its_card_in_archive() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    let now = 1_792_060_200;
    let mail = |mailbox: &str, uid, id: &str| MessageSummary {
        mailbox: mailbox.into(),
        subject: "Lunch on Friday?".into(),
        reply: ReplyInfo {
            message_id: id.into(),
            ..ReplyInfo::default()
        },
        ..msg(a, uid, now - 100, false)
    };
    store
        .upsert_messages(&[mail("INBOX", 1, "<1@club.example>"), mail("INBOX", 2, "")])
        .unwrap();
    store
        .set_body(a, "INBOX", 1, "See you at the club.")
        .unwrap();
    // Nothing in it makes a card, but it was moved to the Vault.
    assert!(store.vault_cards(None, 0).unwrap().is_empty());
    assert!(store.pin_to_vault(a, "INBOX", 1, now).unwrap());
    // Without a Message-ID it couldn't be followed.
    assert!(!store.pin_to_vault(a, "INBOX", 2, now).unwrap());
    let cards = store.vault_cards(None, 0).unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].2.kind, crate::vault::Kind::Bill);
    assert!(cards[0].2.paid);
    assert_eq!(cards[0].2.title, "Lunch on Friday?");

    // Archived: the copy there is fetched whole and makes it again.
    store.remove_messages(a, "INBOX", &[1]).unwrap();
    store
        .upsert_messages(&[mail("Archive", 7, "<1@club.example>")])
        .unwrap();
    assert_eq!(store.vault_unchecked(a, "Archive", now, 100).unwrap(), [7]);
    store
        .set_body(a, "Archive", 7, "See you at the club.")
        .unwrap();
    store.vault_unchecked(a, "Archive", now, 100).unwrap();
    let cards = store.vault_cards(None, 0).unwrap();
    assert_eq!(
        cards
            .iter()
            .map(|(m, _, _)| (m.mailbox.as_str(), m.uid))
            .collect::<Vec<_>>(),
        [("Archive", 7)]
    );
}

#[test]
fn the_vault_keeps_one_card_per_parcel_and_bill() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Personal", "a@example.org", "#E0782F"))
        .unwrap();
    let now = 1_792_060_200;
    let mail = |uid, at, subject: &str| MessageSummary {
        subject: subject.into(),
        reply: ReplyInfo {
            message_id: format!("<{uid}@shop.example>"),
            ..ReplyInfo::default()
        },
        ..msg(a, uid, at, false)
    };
    store
        .upsert_messages(&[
            mail(1, now - 3000, "Your order has shipped"),
            mail(2, now - 2000, "Out for delivery: your order"),
            mail(3, now - 1000, "La tua bolletta di ottobre"),
            mail(4, now - 500, "Lunch on Friday?"),
            mail(5, now - 400, "Your invoice"),
            mail(6, now - VAULT_SPAN - 10, "Your old invoice"),
        ])
        .unwrap();
    // Bodies already here make their card at once; the others are
    // worth fetching, and the rest are passed over.
    store
        .set_body(
            a,
            "INBOX",
            1,
            "Shipped with DHL. Tracking number: JD0146000062",
        )
        .unwrap();
    assert_eq!(
        store.vault_unchecked(a, "INBOX", now, 100).unwrap(),
        [5, 3, 2]
    );
    // Until fetched, they wait.
    assert_eq!(
        store.vault_unchecked(a, "INBOX", now, 100).unwrap(),
        [5, 3, 2]
    );
    store
        .set_body(
            a,
            "INBOX",
            2,
            "Your parcel is out for delivery. Tracking number: JD0146000062",
        )
        .unwrap();
    store
        .set_body(
            a,
            "INBOX",
            3,
            "Totale da pagare: 64,20 €\nScadenza: 30/10/2026",
        )
        .unwrap();
    store.skip_vault(a, "INBOX", &[5]).unwrap();
    assert!(store
        .vault_unchecked(a, "INBOX", now, 100)
        .unwrap()
        .is_empty());

    let cards = store.vault_cards(None, now - VAULT_SPAN).unwrap();
    assert_eq!(
        cards
            .iter()
            .map(|(m, _, c)| (m.uid, c.kind))
            .collect::<Vec<_>>(),
        [
            (3, crate::vault::Kind::Bill),
            (2, crate::vault::Kind::Shipment)
        ]
    );
    assert_eq!(cards[1].2.stage, crate::vault::Stage::Transit);
    assert_eq!(cards[1].1, Some(Folder::Inbox));

    // Paid sticks to the bill, wherever its email goes.
    let key = cards[0].2.key.clone();
    store.set_paid(&key, true, now).unwrap();
    assert!(store.vault_cards(Some(a), 0).unwrap()[0].2.paid);
    store.set_paid(&key, false, now).unwrap();
    assert!(!store.vault_cards(Some(a), 0).unwrap()[0].2.paid);

    // A card made before payments read as paid follows its subject.
    store
        .conn
        .execute(
            "UPDATE message SET subject = '€6.10 payment to Anthropic Ireland' WHERE uid = 3",
            [],
        )
        .unwrap();
    assert!(store.vault_cards(Some(a), 0).unwrap()[0].2.paid);

    // A deleted email takes its card with it.
    store.remove_messages(a, "INBOX", &[3]).unwrap();
    assert_eq!(store.vault_cards(None, 0).unwrap().len(), 1);
    store.remove_messages(a, "INBOX", &[2]).unwrap();
    // The older email about the same parcel is what's left.
    let left = store.vault_cards(None, 0).unwrap();
    assert_eq!(
        (left[0].0.uid, left[0].2.stage),
        (1, crate::vault::Stage::Shipped)
    );
}

#[test]
fn a_vault_notice_is_given_once() {
    let store = Store::open_in_memory().unwrap();
    assert!(store.take_vault_notice("TRK1", "parcel", 1).unwrap());
    assert!(!store.take_vault_notice("TRK1", "parcel", 2).unwrap());
    assert!(store.take_vault_notice("TRK1", "due", 2).unwrap());
}
