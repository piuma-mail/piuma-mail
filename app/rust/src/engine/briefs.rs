//! What the app tells about a conversation and about a sender.

use piuma_core::{reading, AccountId};

use super::connections::{reader, store};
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
    let store = store()?;
    let messages = store.conversation(AccountId(account_id), &thread)?;
    let mine: Vec<String> = store
        .accounts()?
        .into_iter()
        .map(|a| a.email.to_lowercase())
        .collect();
    let mut notes = Vec::new();
    let mut lines = Vec::new();
    for (m, _) in &messages {
        let text = match store.full_body(m.account, &m.mailbox, m.uid)? {
            Some(body) => {
                piuma_core::brief::own_words(&reading::readable(&body.text, body.html.as_deref()))
            }
            None => m.preview.clone(),
        };
        let own = mine.contains(&m.from_email.to_lowercase());
        let who = if own {
            "You"
        } else {
            first_name(&m.from_name, &m.from_email)
        };
        lines.push((who.to_owned(), text.clone()));
        notes.push(piuma_core::brief::Note { mine: own, text });
    }
    let Some(brief) = piuma_core::brief::thread(&notes) else {
        return Ok(None);
    };
    let last = &messages[messages.len() - 1].0;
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
