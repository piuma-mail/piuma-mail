//! Invitations: as the app shows them, and the answer sent back.

use piuma_core::smtp::Draft;
use piuma_core::{invite, AccountId, Store};

use super::account_setup::signed_in;
use super::connections::store;
use super::message_reading::full_body;
use super::now_secs;
use super::sending::{deliver_outgoing, queue_draft};
use crate::api::engine::{
    DeliveryKind, EngineError, ErrorKind, InviteAnswer, InviteInfo, InviteMethod, InvitePerson,
    InviteSent, SentMessage,
};

fn answer_info(a: invite::Answer) -> InviteAnswer {
    match a {
        invite::Answer::Accepted => InviteAnswer::Accepted,
        invite::Answer::Tentative => InviteAnswer::Tentative,
        invite::Answer::Declined => InviteAnswer::Declined,
    }
}

fn person_info(p: invite::Person) -> InvitePerson {
    InvitePerson {
        name: p.name,
        email: p.email,
        answer: p.answer.map(answer_info),
    }
}

pub(super) fn invite_info(
    store: &Store,
    id: AccountId,
    i: invite::Invite,
) -> Result<InviteInfo, EngineError> {
    let me = store.account(id)?.map(|a| a.email).unwrap_or_default();
    let answered_here = store
        .invite_answer(id, &i.uid)?
        .and_then(|(a, _)| invite::Answer::from_partstat(&a));
    let answer = answered_here.or_else(|| i.attendee(&me).and_then(|p| p.answer));
    let yours = i
        .organizer
        .as_ref()
        .is_some_and(|o| o.email.eq_ignore_ascii_case(&me));
    Ok(InviteInfo {
        method: match i.method {
            invite::Method::Request => InviteMethod::Request,
            invite::Method::Cancel => InviteMethod::Cancel,
            invite::Method::Reply => InviteMethod::Reply,
            invite::Method::Publish => InviteMethod::Publish,
        },
        uid: i.uid,
        summary: i.summary,
        location: i.location,
        start: i.start,
        end: i.end,
        all_day: i.all_day,
        floating: i.floating,
        repeats: i.repeats,
        rrule: i.rrule,
        organizer: i.organizer.map(person_info),
        attendees: i.attendees.into_iter().map(person_info).collect(),
        answer: answer.map(answer_info),
        yours,
    })
}

pub(crate) async fn answer_invite(
    account_id: i64,
    mailbox: String,
    uid: u32,
    answer: InviteAnswer,
    subject: String,
    text: String,
) -> Result<InviteSent, EngineError> {
    let id = AccountId(account_id);
    let body = full_body(id, mailbox.clone(), uid).await?;
    let ics = body
        .calendar
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "no invite in this message"))?;
    let event = invite::parse(&ics)
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "the invite can't be read"))?;
    let organizer = event
        .organizer
        .clone()
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "the invite has no organizer"))?;
    let (account, _) = signed_in(id)?;
    let answer = match answer {
        InviteAnswer::Accepted => invite::Answer::Accepted,
        InviteAnswer::Tentative => invite::Answer::Tentative,
        InviteAnswer::Declined => invite::Answer::Declined,
    };
    let reply = invite::reply(
        &ics,
        &account.sender_name,
        &account.email,
        answer,
        now_secs(),
    )
    .ok_or_else(|| EngineError::new(ErrorKind::Other, "the invite can't be answered"))?;
    let replying_to = store()?.message(id, &mailbox, uid)?.map(|m| m.reply);
    let to = if organizer.name.trim().is_empty() {
        organizer.email.clone()
    } else {
        format!("{} <{}>", organizer.name.trim(), organizer.email)
    };
    let draft = Draft {
        from_name: account.sender_name.clone(),
        from_email: account.email.clone(),
        to: vec![to],
        subject,
        body: text,
        in_reply_to: replying_to
            .as_ref()
            .map(|r| r.message_id.clone())
            .filter(|m| !m.is_empty()),
        references: replying_to
            .map(|r| {
                r.references
                    .split_whitespace()
                    .map(str::to_owned)
                    .chain(Some(r.message_id).filter(|m| !m.is_empty()))
                    .collect()
            })
            .unwrap_or_default(),
        calendar: Some(reply),
        ..Draft::default()
    };
    let email = account.email.clone();
    let queued = queue_draft(id, draft, None, None, false, None)?;
    let delivery = deliver_outgoing(queued.id).await?;
    let sent = match delivery.kind {
        DeliveryKind::Refused => {
            return Err(EngineError::new(ErrorKind::Rejected, delivery.detail))
        }
        DeliveryKind::Insecure => {
            return Err(EngineError::new(
                ErrorKind::InsecureConnection,
                delivery.detail,
            ))
        }
        kind => SentMessage {
            message_id: queued.message_id,
            filed: delivery.filed,
            queued: kind != DeliveryKind::Sent,
        },
    };
    store()?.set_invite_answer(
        id,
        &event.uid,
        answer.partstat(),
        event.sequence,
        now_secs(),
    )?;
    let added_to = match answer {
        invite::Answer::Declined => None,
        _ => crate::api::calendars::add_invite(&ics, &email, answer).await,
    };
    Ok(InviteSent {
        queued: sent.queued,
        added_to,
    })
}
