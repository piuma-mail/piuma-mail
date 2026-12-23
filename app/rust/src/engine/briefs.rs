//! What the app tells about a conversation and about a sender.

use piuma_core::{reading, AccountId, MessageSummary};

use super::connections::{bulk_reader, reader, store, StoreGuard};
use super::now_secs;
use super::preferences::{switch, VERIFIED_SENDER};
use crate::api::engine::{
    EngineError, SenderAddressRow, SenderBriefInfo, SenderStats, ThreadBrief, TrustedSenderInfo,
    SENDER_STATS_DAYS,
};

pub(crate) fn thread_brief(
    account_id: i64,
    thread: String,
) -> Result<Option<ThreadBrief>, EngineError> {
    brief_with(bulk_reader, own_words, account_id, &thread)
}

/// A message's own words, from its text and its HTML.
fn own_words(text: &str, html: Option<&str>) -> String {
    piuma_core::brief::own_words(&reading::readable(text, html))
}

/// How many bodies are read at a time.
const BODIES_AT_ONCE: usize = 8;

/// [`thread_brief`] on the connection `connect` gives, held only while it
/// reads: `words` makes text of a body with none held, so a long HTML
/// message keeps no other read waiting.
///
/// The bodies are read newest first, a few at a time, until what they say
/// fills [`TRANSCRIPT_CHARS`]. Older messages count, but say nothing: the
/// transcript has no room for them, and a decision that far back is not
/// where the conversation stands.
fn brief_with<'a>(
    connect: impl Fn() -> Result<StoreGuard<'a>, EngineError>,
    words: impl Fn(&str, Option<&str>) -> String,
    account_id: i64,
    thread: &str,
) -> Result<Option<ThreadBrief>, EngineError> {
    let (messages, mine) = {
        let store = connect()?;
        let messages: Vec<MessageSummary> = store
            .conversation(AccountId(account_id), thread)?
            .into_iter()
            .map(|(m, _)| m)
            .collect();
        let mine: Vec<String> = store
            .accounts()?
            .into_iter()
            .map(|a| a.email.to_lowercase())
            .collect();
        (messages, mine)
    };
    let mut lines: Vec<(String, String)> = Vec::with_capacity(messages.len());
    let mut notes = Vec::with_capacity(messages.len());
    let mut room = Some(TRANSCRIPT_CHARS);
    // Newest first, turned around below.
    for batch in messages.rchunks(BODIES_AT_ONCE) {
        let mut bodies = if room.is_some() {
            connect()?.body_texts(batch)?
        } else {
            vec![None; batch.len()]
        };
        for m in batch.iter().rev() {
            let body = bodies.pop().flatten();
            let own = mine.contains(&m.from_email.to_lowercase());
            let who = if own {
                "You"
            } else {
                first_name(&m.from_name, &m.from_email)
            };
            let text = match (room, body) {
                (None, _) => String::new(),
                (Some(_), Some((text, html))) => words(&text, html.as_deref()),
                (Some(_), None) => m.preview.clone(),
            };
            room = room.and_then(|r| r.checked_sub(piuma_core::brief::line_size(who, &text)));
            lines.push((who.to_owned(), text.clone()));
            notes.push(piuma_core::brief::Note { mine: own, text });
        }
    }
    lines.reverse();
    notes.reverse();
    let Some(brief) = piuma_core::brief::thread(&notes) else {
        return Ok(None);
    };
    let last = &messages[messages.len() - 1];
    Ok(Some(ThreadBrief {
        points: brief.points,
        your_turn: brief.your_turn,
        asked_by: first_name(&last.from_name, &last.from_email).to_owned(),
        transcript: piuma_core::brief::transcript(&lines, TRANSCRIPT_CHARS),
    }))
}

/// About 2,500 tokens: room for the instructions and the answer within
/// the 4,000 Gemini Nano and Apple's model take.
const TRANSCRIPT_CHARS: usize = 9000;

fn first_name<'a>(name: &'a str, email: &'a str) -> &'a str {
    if name.is_empty() {
        email.split('@').next().unwrap_or_default()
    } else {
        name.split_whitespace().next().unwrap_or_default()
    }
}

pub(crate) fn sender_brief(email: String) -> Result<Option<SenderBriefInfo>, EngineError> {
    let store = reader()?;
    let mail = store.from_sender(&email, 20)?;
    // Only a person waits for a reply: not a booking, a list, a no-reply.
    let person = match mail.first() {
        Some(m) => store.by_person(m.account, &m.mailbox, m.uid)?,
        None => false,
    };
    // One letter per message: Gmail lists the same one in the inbox and
    // in All Mail, which would count an old thread twice.
    let mut seen = std::collections::HashSet::new();
    let letters: Vec<piuma_core::brief::Letter> = mail
        .into_iter()
        .filter(|m| m.reply.message_id.is_empty() || seen.insert(m.reply.message_id.clone()))
        .map(|m| piuma_core::brief::Letter {
            subject: m.subject,
            received_at: m.received_at,
            answered: m.flags.answered,
        })
        .collect();
    let last = store.last_sent_to(&email)?;
    Ok(
        piuma_core::brief::sender(&letters, last, now_secs()).map(|b| SenderBriefInfo {
            recent: b.recent,
            topic: b.topic,
            waiting: b.waiting && person,
        }),
    )
}

pub(crate) fn sender_stats(email: String) -> Result<SenderStats, EngineError> {
    let since = now_secs() - SENDER_STATS_DAYS as i64 * 86_400;
    let (recent, opened, in_newsletters) = reader()?.sender_stats(&email, since)?;
    Ok(SenderStats {
        recent,
        opened,
        in_newsletters,
    })
}

pub(crate) fn trusted_senders() -> Result<Vec<TrustedSenderInfo>, EngineError> {
    Ok(store()?
        .trusted_senders()?
        .into_iter()
        .map(|t| TrustedSenderInfo {
            email: t.email,
            name: t.name,
            since: t.since,
        })
        .collect())
}

pub(crate) fn sender_addresses(email: String) -> Result<Vec<SenderAddressRow>, EngineError> {
    let store = store()?;
    let shown = switch(&store, VERIFIED_SENDER)?;
    Ok(store
        .sender_addresses(&email)?
        .into_iter()
        .map(|a| SenderAddressRow {
            email: a.email,
            account_id: a.account.0,
            emails: a.emails,
            verified: shown && a.verified,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::Mutex;

    use piuma_core::{Account, AccountKind, Security, Server, Store};

    use super::super::connections::{hold, holds_any, pick_bulk};
    use super::*;

    /// A database file with a conversation of `count` messages from Julia,
    /// each `chars` long: the first, oldest one says when and how much.
    fn conversation(name: &str, count: u32, chars: usize) -> (std::path::PathBuf, Store, i64) {
        let dir = std::env::temp_dir().join(format!("piuma-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("piuma.db");
        let mut store = Store::open(&path).unwrap();
        let server = |port| Server {
            host: "127.0.0.1".into(),
            port,
            security: Security::None,
        };
        let account = store
            .add_account(&Account {
                id: AccountId(0),
                name: "Work".into(),
                email: "me@example.org".into(),
                sender_name: String::new(),
                color: "#3451D1".into(),
                kind: AccountKind::Imap {
                    imap: server(143),
                    smtp: server(25),
                    username: "me".into(),
                },
            })
            .unwrap();
        let mail: Vec<MessageSummary> = (1..=count)
            .map(|uid| {
                let mut m = MessageSummary {
                    account,
                    mailbox: "INBOX".into(),
                    uid,
                    from_name: "Julia Reed".into(),
                    from_email: "julia@example.org".into(),
                    to: String::new(),
                    subject: "Catalog".into(),
                    preview: "Not the body".into(),
                    received_at: i64::from(uid),
                    flags: Default::default(),
                    reply: Default::default(),
                    list: Default::default(),
                };
                m.reply.message_id = format!("<{uid}@example.org>");
                if uid > 1 {
                    m.reply.references = "<1@example.org>".into();
                }
                m
            })
            .collect();
        store.upsert_messages(&mail).unwrap();
        for uid in 1..=count {
            let mut text = format!("Message number {uid}. We agreed on {uid} euro. ");
            while text.len() < chars {
                text.push_str("Some more words about it. ");
            }
            store.set_body(account, "INBOX", uid, &text).unwrap();
        }
        (dir, store, account.0)
    }

    #[test]
    fn a_long_conversation_is_read_only_as_far_as_the_summary_goes() {
        let (dir, store, account) = conversation("brief-long", 200, 1_000);
        let store = Mutex::new(store);
        let (connected, converted) = (Cell::new(0), Cell::new(0));
        let brief = brief_with(
            || {
                connected.set(connected.get() + 1);
                Ok(hold(&store)?)
            },
            |text, html| {
                assert!(!holds_any(), "a body converted while the database is held");
                converted.set(converted.get() + 1);
                own_words(text, html)
            },
            account,
            "<1@example.org>",
        )
        .unwrap()
        .unwrap();
        // Nine messages fill 9,000 characters: two batches, not 200 bodies.
        assert!((8..=10).contains(&converted.get()), "{}", converted.get());
        assert_eq!(connected.get(), 3);
        assert!(brief.transcript.chars().count() <= TRANSCRIPT_CHARS);
        assert!(brief.transcript.contains("Message number 200."));
        assert!(!brief.transcript.contains("Message number 190."));
        assert!(!brief.points.is_empty());
        drop(store);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_short_conversation_is_read_whole_oldest_first() {
        let (dir, store, account) = conversation("brief-short", 10, 0);
        let store = Mutex::new(store);
        let brief = brief_with(|| Ok(hold(&store)?), own_words, account, "<1@example.org>")
            .unwrap()
            .unwrap();
        let said: Vec<&str> = brief.transcript.lines().collect();
        assert_eq!(said.len(), 10);
        assert!(
            said[0].starts_with("Julia: Message number 1."),
            "{}",
            said[0]
        );
        assert!(
            said[9].starts_with("Julia: Message number 10."),
            "{}",
            said[9]
        );
        drop(store);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The connection that writes is held throughout, as by a long sync
    /// batch: the summary comes all the same, and never asks for it.
    #[test]
    fn a_summary_does_not_wait_for_the_connection_that_writes() {
        let (dir, store, account) = conversation("brief-writer", 40, 1_000);
        let readers = [Mutex::new(
            Store::open_reader(dir.join("piuma.db")).unwrap(),
        )];
        let writer = Mutex::new(store);
        std::thread::scope(|s| {
            let held = writer.lock().unwrap();
            let (done, told) = std::sync::mpsc::channel();
            let (readers, writer) = (&readers, &writer);
            s.spawn(move || {
                let brief = brief_with(
                    || Ok(pick_bulk(readers, writer)?),
                    own_words,
                    account,
                    "<1@example.org>",
                );
                done.send(brief.unwrap().is_some()).unwrap();
            });
            let told = told.recv_timeout(std::time::Duration::from_secs(20));
            drop(held);
            assert_eq!(told, Ok(true));
        });
        drop((readers, writer));
        let _ = std::fs::remove_dir_all(dir);
    }
}
