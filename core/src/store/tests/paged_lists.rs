//! Starred, Waiting and Snoozed: counted and read a page at a time.

use super::{imap_account, msg, plan};
use crate::model::{AccountId, Flags, Folder, MessageSummary, ReplyInfo};
use crate::store::mailbox::starred;
use crate::store::snoozes::{snoozed, waiting};
use crate::store::Store;

const DAY: i64 = 86_400;
const NOW: i64 = 100 * DAY;

fn two_accounts() -> (Store, AccountId, AccountId) {
    let store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    let b = store
        .add_account(&imap_account("Home", "b@example.org", "#E0782F"))
        .unwrap();
    for id in [a, b] {
        store.set_folder_role(id, Folder::Sent, "Sent").unwrap();
        store
            .set_folder_role(id, Folder::Snoozed, "Snoozed")
            .unwrap();
    }
    (store, a, b)
}

fn star(account: AccountId, uid: u32, at: i64, id: &str) -> MessageSummary {
    MessageSummary {
        flags: Flags {
            flagged: true,
            ..Flags::default()
        },
        reply: ReplyInfo {
            message_id: id.into(),
            ..ReplyInfo::default()
        },
        ..msg(account, uid, at, false)
    }
}

fn sent(account: AccountId, uid: u32, at: i64, id: &str) -> MessageSummary {
    MessageSummary {
        mailbox: "Sent".into(),
        reply: ReplyInfo {
            message_id: id.into(),
            recipients: "a@example.org b@example.org luca@example.org".into(),
            ..ReplyInfo::default()
        },
        ..msg(account, uid, at, true)
    }
}

fn keys(rows: &[MessageSummary]) -> Vec<(i64, u32)> {
    rows.iter().map(|m| (m.account.0, m.uid)).collect()
}

/// Pages of `size` are the whole list, cut: nothing twice, nothing lost.
fn pages(size: u32, page: impl Fn(u32, u32) -> Vec<MessageSummary>) -> Vec<(i64, u32)> {
    let whole = keys(&page(0, u32::MAX));
    let mut cut = Vec::new();
    for at in (0..).step_by(size as usize) {
        let rows = keys(&page(at, size));
        if rows.is_empty() {
            break;
        }
        cut.extend(rows);
    }
    assert_eq!(cut, whole);
    whole
}

#[test]
fn starred_is_paged_with_a_message_in_two_accounts_once() {
    let (mut store, a, b) = two_accounts();
    let mut trashed = star(a, 9, 900, "<t@x>");
    trashed.mailbox = "Trash".into();
    store.set_trash_mailbox(a, Some("Trash")).unwrap();
    store
        .upsert_messages(&[
            star(a, 1, 100, "<1@x>"),
            star(a, 2, 200, "<both@x>"),
            star(a, 3, 300, ""),
            star(a, 4, 300, ""),
            // Twice in one account only: two rows, as before.
            star(a, 5, 500, "<twice@x>"),
            star(a, 6, 500, "<twice@x>"),
            msg(a, 7, 700, false),
            star(b, 1, 250, "<both@x>"),
            star(b, 2, 50, "<b@x>"),
            trashed,
        ])
        .unwrap();
    assert_eq!(store.starred_count(None).unwrap(), 7);
    assert_eq!(store.starred_count(Some(a)).unwrap(), 6);
    assert_eq!(store.starred_count(Some(b)).unwrap(), 2);
    // Newest first; the copy in A follows the newer one in B.
    let (a, b) = (a.0, b.0);
    let whole = pages(2, |at, n| store.starred_page(None, at, n).unwrap());
    assert_eq!(
        whole,
        [
            (a, 6),
            (a, 5),
            (a, 4),
            (a, 3),
            (b, 1),
            (a, 2),
            (a, 1),
            (b, 2)
        ]
    );
    // It counts as one: the row after it is where a page starts.
    let next = store.starred_page(None, 5, 1).unwrap();
    assert_eq!(keys(&next), [(a, 1)]);
    let one = pages(4, |at, n| {
        store.starred_page(Some(AccountId(a)), at, n).unwrap()
    });
    assert_eq!(one, [(a, 6), (a, 5), (a, 4), (a, 3), (a, 2), (a, 1)]);
    // Unstarred in the account shown first: the other copy takes its place.
    store.set_flagged(AccountId(b), "INBOX", 1, false).unwrap();
    assert_eq!(store.starred_count(None).unwrap(), 7);
    assert_eq!(keys(&store.starred_page(None, 4, 1).unwrap()), [(a, 2)]);
}

#[test]
fn an_account_being_removed_leaves_the_paged_lists() {
    let (mut store, a, b) = two_accounts();
    store
        .upsert_messages(&[
            star(a, 1, NOW - DAY, "<both@x>"),
            star(b, 1, NOW - DAY, "<both@x>"),
            star(b, 2, NOW - DAY, "<b@x>"),
            sent(b, 3, NOW - DAY, "<s@x>"),
        ])
        .unwrap();
    assert_eq!(store.starred_count(None).unwrap(), 2);
    assert_eq!(store.waiting_count(None, NOW, 0).unwrap().0, 1);
    store.start_removing_account(b).unwrap();
    assert_eq!(keys(&store.starred_page(None, 0, 9).unwrap()), [(a.0, 1)]);
    assert_eq!(store.starred_count(None).unwrap(), 1);
    assert_eq!(store.waiting_count(None, NOW, 0).unwrap().0, 0);
}

#[test]
fn waiting_is_paged_after_what_waits_for_nobody_is_left_out() {
    let (mut store, a, b) = two_accounts();
    let mut mail = vec![
        sent(a, 100, NOW - 2 * DAY, "<both@x>"),
        sent(b, 100, NOW - 2 * DAY, "<both@x>"),
        sent(b, 101, NOW - 40 * DAY, "<long-ago@x>"),
    ];
    for uid in 1..=30 {
        let mut m = sent(
            a,
            uid,
            NOW - i64::from(uid) * DAY / 2,
            &format!("<{uid}@x>"),
        );
        match uid % 3 {
            // To nobody but the person, a machine and a list.
            1 => {
                m.reply.recipients = "A@example.org no-reply@shop.example news@list.example".into()
            }
            2 => m.preview = "Thanks!".into(),
            _ => {}
        }
        mail.push(m);
    }
    let mut news = msg(a, 1, NOW, false);
    news.from_email = "news@list.example".into();
    news.list.unsubscribe = "https://list.example/u".into();
    mail.push(news);
    store.upsert_messages(&mail).unwrap();
    assert_eq!(store.waiting_count(None, NOW, 0).unwrap(), (11, 0));
    // From the sixth day back: 12, 15, ..., 30.
    assert_eq!(
        store.waiting_count(Some(a), NOW, NOW - 5 * DAY).unwrap(),
        (11, 7)
    );
    let whole = pages(4, |at, n| store.waiting_page(None, NOW, at, n).unwrap());
    let (a, b) = (a.0, b.0);
    assert_eq!(
        whole,
        [
            (a, 3),
            (a, 100),
            (b, 100),
            (a, 6),
            (a, 9),
            (a, 12),
            (a, 15),
            (a, 18),
            (a, 21),
            (a, 24),
            (a, 27),
            (a, 30)
        ]
    );
    let row = &store.waiting_page(None, NOW, 1, 1).unwrap()[0];
    // Another account's address is someone, as it always was.
    assert_eq!(row.reply.recipients, "b@example.org luca@example.org");
    // Each account's own copy, for the reminders.
    assert_eq!(store.waiting(None, NOW).unwrap().len(), 12);
}

#[test]
fn a_message_waits_as_long_as_the_row_that_shows_it() {
    let (mut store, a, b) = two_accounts();
    store
        .upsert_messages(&[
            sent(a, 1, NOW - 4 * DAY, "<both@x>"),
            sent(b, 1, NOW - 6 * DAY, "<both@x>"),
        ])
        .unwrap();
    let long = NOW - 5 * DAY;
    // One row, the newer copy: the older one behind it is not another.
    assert_eq!(
        store.waiting_page(None, NOW, 0, 1).unwrap()[0].received_at,
        NOW - 4 * DAY
    );
    assert_eq!(store.waiting_count(None, NOW, long).unwrap(), (1, 0));
    // By itself each account has its own copy.
    assert_eq!(store.waiting_count(Some(a), NOW, long).unwrap(), (1, 0));
    assert_eq!(store.waiting_count(Some(b), NOW, long).unwrap(), (1, 1));
}

#[test]
fn snoozed_is_paged_the_soonest_back_first() {
    let (mut store, a, b) = two_accounts();
    let put = |account, uid, id: &str| MessageSummary {
        mailbox: "Snoozed".into(),
        reply: ReplyInfo {
            message_id: id.into(),
            ..ReplyInfo::default()
        },
        ..msg(account, uid, i64::from(uid), true)
    };
    store
        .upsert_messages(&[
            put(a, 1, "<1@x>"),
            put(a, 2, "<2@x>"),
            put(a, 3, "<3@x>"),
            put(a, 4, "<4@x>"),
            put(a, 5, "<both@x>"),
            put(b, 5, "<both@x>"),
        ])
        .unwrap();
    let at = |days: i64| Some(NOW + days * DAY);
    store
        .set_snooze_times(
            a,
            "Snoozed",
            &[(1, at(3)), (2, at(1)), (4, at(0)), (5, at(1))],
        )
        .unwrap();
    store.set_snooze_times(b, "Snoozed", &[(5, at(1))]).unwrap();
    let whole = pages(2, |from, n| {
        let rows = store.snoozed_page(None, from, n).unwrap();
        rows.into_iter().map(|(m, _)| m).collect()
    });
    let (x, y) = (a.0, b.0);
    // Nobody knows when 3 comes back: last.
    assert_eq!(whole, [(x, 4), (x, 5), (y, 5), (x, 2), (x, 1), (x, 3)]);
    assert_eq!(store.snoozed_page(None, 4, 9).unwrap()[0].1, None);
    // Today, tomorrow, later or unknown.
    let edges = [NOW + DAY, NOW + 2 * DAY];
    assert_eq!(store.snoozed_counts(None, &edges).unwrap(), [1, 2, 2]);
    assert_eq!(store.snoozed_counts(Some(b), &edges).unwrap(), [0, 1, 0]);
    assert_eq!(store.snoozed_counts(None, &[]).unwrap(), [5]);
}

#[test]
fn the_paged_lists_read_an_index() {
    let mut store = Store::open_in_memory().unwrap();
    let a = store
        .add_account(&imap_account("Work", "a@example.org", "#2F8F83"))
        .unwrap();
    let none: &dyn rusqlite::ToSql = &None::<i64>;
    let one: &dyn rusqlite::ToSql = &a.0;
    let n: &dyn rusqlite::ToSql = &50;
    let check = |store: &Store| {
        for (what, list, index) in [
            ("starred", starred(), "message_starred"),
            ("waiting", waiting(NOW), "message_by_folder"),
            ("snoozed", snoozed(), "message_by_folder"),
        ] {
            for (shown, account) in [(None, none), (Some(a), one)] {
                let count = plan(store, &list.count_sql(shown), &[account]);
                let page = plan(store, &list.page_sql(shown, "NULL"), &[account, n, n]);
                for plan in [&count, &page] {
                    let m = plan
                        .lines()
                        .find(|l| l.starts_with("SCAN m ") || l.starts_with("SEARCH m "))
                        .unwrap_or_else(|| panic!("{what}: {plan}"));
                    // One account may be found by an index of its own.
                    let own = shown.is_some() && m.contains("(account=?");
                    assert!(m.contains(index) || own, "{what}: {plan}");
                    // Copies are found by their Message-ID.
                    for d in plan.lines().filter(|l| l.contains(" d ")) {
                        assert!(d.contains("(message_id=?"), "{what}: {plan}");
                    }
                    assert!(
                        !plan.lines().any(|l| l.trim_start().starts_with("SCAN")
                            && !l.contains("INDEX")
                            && !l.contains("CONSTANT ROW")
                            && !l.contains("split")
                            && !l.contains("SCAN p")
                            // Accounts being removed, none or one of them.
                            && !l.contains("account_removal")),
                        "{what}: {plan}"
                    );
                }
                if what == "starred" {
                    assert!(
                        page.contains("SCAN m USING INDEX message_starred"),
                        "{page}"
                    );
                    // A page stops at its last row: nothing to sort.
                    assert!(!page.contains("TEMP B-TREE"), "{page}");
                }
            }
        }
    };
    check(&store);
    // With what `ANALYZE` learns of a mailbox of 20,000, 40 starred.
    let mail: Vec<_> = (1..=20_000)
        .map(|uid| {
            let mut m = msg(a, uid, i64::from(uid), false);
            m.flags.flagged = uid % 500 == 0;
            m
        })
        .collect();
    store.upsert_messages(&mail).unwrap();
    store.conn.execute_batch("ANALYZE").unwrap();
    check(&store);
    assert_eq!(store.starred_count(None).unwrap(), 40);
}
