//! Notices about new mail, bills and parcels, and when they stay quiet.

use std::sync::Mutex;

use piuma_core::{notify, AccountId, Store};

use super::connections::{hold, reader, store};
use super::now_secs;
use crate::api::engine::{
    AwayInfo, EngineError, MailNotice, NoReplyInfo, NotifyMode, NotifySettings, VaultReminder,
};

impl From<notify::Notice> for MailNotice {
    fn from(n: notify::Notice) -> Self {
        MailNotice {
            account_id: n.account.0,
            mailbox: n.mailbox,
            uid: n.uid,
            sender: n.sender,
            sender_email: n.sender_email,
            subject: n.subject,
            preview: n.preview,
            count: n.count,
            reminder: None,
            people: n.people,
            silent: false,
            away: None,
            no_reply: None,
        }
    }
}

/// What new mail deserves a notification, by the person's settings.
pub(crate) fn notices_for(arrived: &[notify::Arrival], store: &Mutex<Store>) -> Vec<MailNotice> {
    if arrived.is_empty() {
        return Vec::new();
    }
    let Ok(store) = hold(store) else {
        return Vec::new();
    };
    let settings = notify::Settings::load(&store).unwrap_or_default();
    // Groups with notices off stay quiet, and so do muted conversations.
    let mut arrived: Vec<notify::Arrival> = arrived
        .iter()
        .filter(|a| {
            store
                .notifies(a.summary.account, &a.summary.reply.recipients)
                .unwrap_or(true)
                && !store
                    .thread_muted(a.summary.account, &a.summary.mailbox, a.summary.uid)
                    .unwrap_or(false)
        })
        .cloned()
        .collect();
    // Senders written to, conversations replied to and the person's own
    // addresses are people.
    let _ = notify::known_people(&store, &mut arrived);
    notify::notices(&arrived, &settings, now_secs())
        .into_iter()
        .filter(|n| !store.is_muted(&n.sender_email).unwrap_or(false))
        .map(Into::into)
        .collect()
}

pub(crate) fn vault_reminders(utc_offset_minutes: i32) -> Result<Vec<MailNotice>, EngineError> {
    let now = now_secs();
    let week_minute = notify::week_minute_at(now, utc_offset_minutes);
    let store = store()?;
    let settings = notify::Settings::load(&store)?;
    let mut notices = Vec::new();
    if let Some(away) = notify::take_away(&store, &settings, week_minute)? {
        notices.push(MailNotice {
            account_id: 0,
            mailbox: "INBOX".into(),
            uid: 0,
            sender: String::new(),
            sender_email: String::new(),
            subject: String::new(),
            preview: String::new(),
            count: away.emails,
            reminder: None,
            people: false,
            silent: false,
            away: Some(AwayInfo {
                emails: away.emails,
                people: away.people,
                names: away.names,
            }),
            no_reply: None,
        });
    }
    if settings.mode == notify::Mode::Off || !settings.reminders_at(week_minute) {
        return Ok(notices);
    }
    let day = |at: i64| (at + i64::from(utc_offset_minutes) * 60).div_euclid(86_400);
    for (m, _) in store.take_reminded(now)? {
        notices.push(MailNotice {
            account_id: m.account.0,
            mailbox: m.mailbox,
            uid: m.uid,
            sender: waits_on(&m.to),
            sender_email: String::new(),
            subject: m.subject,
            preview: String::new(),
            count: 1,
            reminder: None,
            people: false,
            silent: false,
            away: None,
            no_reply: Some(NoReplyInfo {
                sent_days_ago: (day(now) - day(m.received_at)).max(0) as u32,
            }),
        });
    }
    if !(settings.parcels || settings.due) {
        return Ok(notices);
    }
    let today = piuma_core::vault::Day::local(now, utc_offset_minutes);
    for (m, _, card) in store.vault_cards(None, now - piuma_core::store::VAULT_SPAN)? {
        let Some(remind) = piuma_core::vault::remind(&card, today) else {
            continue;
        };
        let due_in = match remind {
            piuma_core::vault::Remind::Parcel if settings.parcels => None,
            piuma_core::vault::Remind::Due(days) if settings.due => Some(days as u32),
            _ => continue,
        };
        if !store.take_vault_notice(&card.key, remind.tag(), now)? {
            continue;
        }
        notices.push(MailNotice {
            account_id: m.account.0,
            mailbox: m.mailbox,
            uid: m.uid,
            sender: card.merchant.clone(),
            sender_email: String::new(),
            subject: card.title.clone(),
            preview: String::new(),
            count: 1,
            people: false,
            silent: false,
            away: None,
            no_reply: None,
            reminder: Some(VaultReminder {
                due_in,
                merchant: card.merchant,
                title: card.title,
                time: card.time,
                amount: card.amount,
                currency: card.currency,
                key: card.key,
            }),
        });
    }
    Ok(notices)
}

/// Who sent mail waits on, as a notice names them: the first person it
/// went to, by first name ("Luca" for "Luca Bianchi, Sara Conti"), or the
/// address when that is all there is.
fn waits_on(to: &str) -> String {
    let first = to.split(',').next().unwrap_or("").trim();
    if first.contains('@') {
        return first.to_owned();
    }
    first.split_whitespace().next().unwrap_or(first).to_owned()
}

impl From<notify::Settings> for NotifySettings {
    fn from(s: notify::Settings) -> Self {
        NotifySettings {
            mode: match s.mode {
                notify::Mode::People => NotifyMode::People,
                notify::Mode::All => NotifyMode::All,
                notify::Mode::Off => NotifyMode::Off,
            },
            quiet: s.quiet,
            quiet_from: s.quiet_from,
            quiet_to: s.quiet_to,
            weekends: s.weekends,
            hold: s.hold,
            parcels: s.parcels,
            due: s.due,
        }
    }
}

impl NotifySettings {
    pub(crate) fn to_core(self) -> notify::Settings {
        notify::Settings {
            mode: match self.mode {
                NotifyMode::People => notify::Mode::People,
                NotifyMode::All => notify::Mode::All,
                NotifyMode::Off => notify::Mode::Off,
            },
            quiet: self.quiet,
            quiet_from: self.quiet_from,
            quiet_to: self.quiet_to,
            weekends: self.weekends,
            hold: self.hold,
            parcels: self.parcels,
            due: self.due,
        }
    }
}

pub(crate) fn quiet_notices(
    notices: Vec<MailNotice>,
    week_minute: u16,
) -> Result<Vec<MailNotice>, EngineError> {
    let store = reader()?;
    let settings = notify::Settings::load(&store)?;
    let mut out = Vec::new();
    for mut n in notices {
        // Reminders came at their hour already: quiet hours only take
        // their sound.
        if n.reminder.is_some() || n.away.is_some() || n.no_reply.is_some() {
            n.silent = n.away.is_none() && settings.quiet_at(week_minute);
            out.push(n);
            continue;
        }
        let covered = notify::covers(&store, AccountId(n.account_id))?;
        match settings.quiet(week_minute, covered) {
            notify::Quiet::Ring => out.push(n),
            notify::Quiet::Silent => {
                n.silent = true;
                out.push(n);
            }
            notify::Quiet::Hold => notify::hold(
                &store,
                &notify::Notice {
                    account: AccountId(n.account_id),
                    mailbox: n.mailbox,
                    uid: n.uid,
                    sender: n.sender,
                    sender_email: n.sender_email,
                    subject: n.subject,
                    preview: n.preview,
                    count: n.count,
                    people: n.people,
                },
            )?,
        }
    }
    Ok(out)
}
