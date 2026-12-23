//! Android's background service (`AndroidBackground`): the engine keeps
//! running with no app on screen, and the service shows the notices
//! itself. Its Kotlin side waits on [`wait`] in a thread of its own; the
//! JNI wrappers are in `android.rs`, so this file builds and tests
//! everywhere.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use piuma_core::remote::Remote;
use piuma_core::{Account, AccountId, Login, Store};

use crate::api::engine::{self, MailNotice};

/// Whether the service shows the notices.
static ON: AtomicBool = AtomicBool::new(false);
static QUEUE: Mutex<Vec<MailNotice>> = Mutex::new(Vec::new());
static ARRIVED: Condvar = Condvar::new();
/// Accounts whose server refused the password, for [`sign_in_notices`].
static FAILED: Mutex<Vec<SignInNotice>> = Mutex::new(Vec::new());

/// "Tell me when it can't sign in", with the app closed: one notice the
/// first time an account's password is refused, until it signs in again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInNotice {
    pub account_id: i64,
    pub name: String,
    pub cancelled: bool,
    /// The server's certificate was refused, not the password.
    pub certificate: bool,
}

/// From now on notices wait for [`wait`] instead of going to the app.
pub fn enable() {
    ON.store(true, Ordering::SeqCst);
}

pub fn enabled() -> bool {
    ON.load(Ordering::SeqCst)
}

/// Keeps notices for the service, while it is on.
pub(crate) fn push(notices: &[MailNotice]) {
    if !enabled() || notices.is_empty() {
        return;
    }
    QUEUE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .extend_from_slice(notices);
    ARRIVED.notify_all();
}

/// Wakes [`wait`] up: the engine got a secret for the Keystore.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn wake() {
    // Taken while wait() looks, so the wake-up isn't lost.
    drop(QUEUE.lock().unwrap_or_else(|e| e.into_inner()));
    ARRIVED.notify_all();
}

/// The notices that came since the last call, waiting at most `timeout`
/// for one; empty when none came. Also returns early when the engine got
/// a secret for the Keystore (`MailService.kt` keeps it right after).
pub fn wait(timeout: Duration) -> Vec<MailNotice> {
    let queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    let (mut queue, _) = ARRIVED
        .wait_timeout_while(queue, timeout, |q| {
            q.is_empty()
                && FAILED.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
                && !crate::credentials::has_kept()
        })
        .unwrap_or_else(|e| e.into_inner());
    std::mem::take(&mut *queue)
}

/// Where an account is marked as told, so the notice comes once even
/// when Android starts the process again. Kept on this device.
fn told_key(account: AccountId) -> String {
    format!("sign_in.told.{}", account.0)
}

/// The account's server refused its password: keeps a notice for the
/// service, unless the app shows its own, the person turned it off, or
/// it was given already.
/// `certificate`: it was the server's certificate, not the password.
pub(crate) fn sign_in_failed(account: AccountId, certificate: bool) {
    if enabled() {
        tell(account, certificate);
    }
}

fn tell(account: AccountId, certificate: bool) {
    let Ok(store) = engine::store() else { return };
    let notice = told(&store, account);
    let Some(mut notice) = notice else { return };
    notice.certificate = certificate;
    FAILED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(notice);
    drop(store);
    // Taken while wait() looks, so the wake-up isn't lost.
    drop(QUEUE.lock().unwrap_or_else(|e| e.into_inner()));
    ARRIVED.notify_all();
}

/// The notice to give for an account that can't sign in, marking it as
/// given; None when it's turned off or was given already.
fn told(store: &Store, account: AccountId) -> Option<SignInNotice> {
    // As `sign_in_alert`: on unless turned off.
    let alert = store
        .setting(&format!("account.{}.sign_in_alert", account.0))
        .ok()
        .flatten();
    if alert.as_deref() == Some("off") || is_told(store, account) {
        return None;
    }
    let a = store
        .accounts()
        .ok()?
        .into_iter()
        .find(|a| a.id == account)?;
    store.set_setting(&told_key(account), "1").ok()?;
    Some(SignInNotice {
        account_id: account.0,
        name: a.name,
        cancelled: false,
        certificate: false,
    })
}

fn is_told(store: &Store, account: AccountId) -> bool {
    store
        .setting(&told_key(account))
        .ok()
        .flatten()
        .is_some_and(|v| !v.is_empty())
}

/// The account reached its server again: the next refusal is told anew.
pub(crate) fn signed_in(account: AccountId) {
    let Ok(store) = engine::store() else { return };
    let mut failed = FAILED.lock().unwrap_or_else(|e| e.into_inner());
    let queued = recover_sign_in(&store, account, &mut failed);
    drop(failed);
    drop(store);
    if queued {
        drop(QUEUE.lock().unwrap_or_else(|e| e.into_inner()));
        ARRIVED.notify_all();
    }
}

/// Whether it queued a withdrawal, the account having been told.
fn recover_sign_in(store: &Store, account: AccountId, pending: &mut Vec<SignInNotice>) -> bool {
    if !is_told(store, account) {
        return false;
    }
    store.set_setting(&told_key(account), "").ok();
    // Replace an undelivered failure, or withdraw a notice already posted.
    pending.retain(|n| n.account_id != account.0);
    pending.push(SignInNotice {
        account_id: account.0,
        name: String::new(),
        cancelled: true,
        certificate: false,
    });
    true
}

/// The account is being removed: its failure goes, waiting or shown.
pub(crate) fn forget(account: AccountId) {
    let Ok(store) = engine::store() else { return };
    let mut failed = FAILED.lock().unwrap_or_else(|e| e.into_inner());
    let queued = forget_sign_in(&store, account, &mut failed);
    drop(failed);
    drop(store);
    if queued {
        drop(QUEUE.lock().unwrap_or_else(|e| e.into_inner()));
        ARRIVED.notify_all();
    }
}

fn forget_sign_in(store: &Store, account: AccountId, pending: &mut Vec<SignInNotice>) -> bool {
    pending.retain(|n| n.account_id != account.0);
    recover_sign_in(store, account, pending)
}

/// The sign-in notices kept since the last call, as JSON: each with the
/// notification's id, the account's name and the payload that opens its
/// details.
pub fn sign_in_notices() -> String {
    let failed = std::mem::take(&mut *FAILED.lock().unwrap_or_else(|e| e.into_inner()));
    sign_in_json(&failed)
}

fn sign_in_json(failed: &[SignInNotice]) -> String {
    let items: Vec<String> = failed
        .iter()
        .map(|n| {
            if n.cancelled {
                return format!(r#"{{"id":{},"cancel":true}}"#, sign_in_id(n.account_id));
            }
            format!(
                r#"{{"id":{},"name":{},"payload":{},"certificate":{}}}"#,
                sign_in_id(n.account_id),
                quote(&n.name),
                quote(&format!("account\n{}", n.account_id)),
                n.certificate,
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

/// One notification per account, apart from its mail's.
fn sign_in_id(account_id: i64) -> i32 {
    let mut hash: u32 = 0x811c_9dc5;
    for b in format!("sign-in\n{account_id}").bytes() {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    ((hash & 0x7fff_ffff) | 2) as i32
}

/// Opens the engine on its database. Returns every account's id, to hand
/// their passwords to [`start`].
pub fn open(db_path: &str) -> Result<Vec<i64>, engine::EngineError> {
    engine::open_engine(db_path.to_owned())?;
    Ok(engine::accounts()?.into_iter().map(|a| a.id).collect())
}

/// Follows every account, as the app does, with the notices for the
/// service. Safe to call when the app already follows them.
pub fn start(passwords: &[(i64, String)]) -> Result<(), engine::EngineError> {
    remember(passwords);
    enable();
    let accounts = engine::store()?.accounts()?;
    for account in accounts {
        engine::watch_account(account)?;
    }
    Ok(())
}

/// Delivers waiting outbox mail and syncs INBOX for one account, returning
/// notices for newly arrived messages. Shared between Android's periodic
/// `check_once` and iOS's `BGAppRefreshTask` (`background_check_account`).
async fn check_account_once(
    account: &Account,
    password: &Login,
    store: &Arc<Mutex<Store>>,
    report_sign_in: bool,
) -> Vec<MailNotice> {
    // The same way the app sends it: claimed in the database, so
    // the app and this look never send one message twice, and
    // its copy in Drafts goes once it is sent.
    engine::deliver_outbox(account, password).await;
    let mut conn = match Remote::open(account, password).await {
        Ok(conn) => conn,
        Err(e) => {
            if report_sign_in && (e.is_auth() || e.is_certificate()) {
                tell(account.id, e.is_certificate());
            }
            return Vec::new();
        }
    };
    signed_in(account.id);
    let report = conn.sync_mailbox(store, account.id, "INBOX").await.ok();
    conn.close().await;
    match report {
        Some(r) => engine::notices_for(&r.arrived, store),
        None => Vec::new(),
    }
}

/// One look at every inbox, for "Every 15 minutes": new mail, and the
/// outbox. Accounts already followed are left alone. Returns the notices.
pub fn check_once(passwords: &[(i64, String)]) -> Result<Vec<MailNotice>, engine::EngineError> {
    remember(passwords);
    let engine = engine::engine()?;
    let accounts = engine::store()?.accounts()?;
    let mut notices = Vec::new();
    for account in accounts {
        let followed = engine::WATCHED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&account.id.0);
        let Ok(password) = crate::login::load(account.id) else {
            continue;
        };
        if followed {
            continue;
        }
        let store = engine.store.clone();
        notices.extend(
            engine
                .runtime
                .block_on(check_account_once(&account, &password, &store, true)),
        );
    }
    Ok(notices)
}

/// One background outbox delivery and INBOX check for `account_id`, returning
/// any new-mail notices. Used by iOS `BGAppRefreshTask`, where accounts are
/// registered in `WATCHED` while the app is suspended by the OS.
pub(crate) async fn check_account(account_id: i64) -> Result<Vec<MailNotice>, engine::EngineError> {
    let engine = engine::engine()?;
    let id = AccountId(account_id);
    let Some(account) = engine::store()?.account(id)? else {
        return Ok(Vec::new());
    };
    let Ok(password) = crate::login::load(id) else {
        return Ok(Vec::new());
    };
    let store = engine.store.clone();
    engine
        .runtime
        .spawn(async move { check_account_once(&account, &password, &store, false).await })
        .await
        .map_err(|e| engine::EngineError::new(engine::ErrorKind::Other, e.to_string()))
}

/// Sends what waits in every account's outbox, once, the way the app
/// does: for the job Android runs when a message's time comes (the end of
/// its Undo window, a Send later time) and the app may have been swiped
/// away. Claims in the database keep it from going twice beside the app.
pub fn send_outbox_once() -> Result<(), engine::EngineError> {
    let engine = engine::engine()?;
    let accounts = engine::store()?.accounts()?;
    for account in accounts {
        let Ok(password) = crate::login::load(account.id) else {
            continue;
        };
        engine
            .runtime
            .block_on(engine::deliver_outbox(&account, &password));
    }
    Ok(())
}

/// What a button on a notice asks for (`Notifications`): the message is
/// the notice's payload, "account\nmailbox\nuid".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoticeAction {
    Archive,
    /// To the Trash, as Delete in the app.
    Delete,
    /// Only read: every action marks the message read first.
    Read,
    /// Until this time, in Unix seconds.
    Snooze(i64),
    /// A short reply typed on the notice, sent from the message's account.
    Reply(String),
    /// The same, to everyone the message went to (from a watch showing the notice).
    ReplyAll(String),
}

fn message_of(payload: &str) -> Option<engine::MessageRef> {
    let mut parts = payload.splitn(3, '\n');
    let account_id = parts.next()?.parse().ok()?;
    let mailbox = parts.next()?.to_owned();
    let uid = parts.next()?.parse().ok()?;
    Some(engine::MessageRef {
        account_id,
        mailbox,
        uid,
    })
}

/// "Re: " before a subject that doesn't have it yet.
fn reply_subject(subject: &str) -> String {
    if subject.trim_start().to_lowercase().starts_with("re:") {
        subject.to_owned()
    } else {
        format!("Re: {subject}")
    }
}

/// Does what a notice's button asks, as the app would: the message is
/// read, then archived, snoozed or answered. A server that can't be
/// reached gets it later, from the pending queue or the outbox.
pub fn act(payload: &str, action: NoticeAction) -> Result<(), engine::EngineError> {
    let bad = || engine::EngineError::new(engine::ErrorKind::Other, "unknown message");
    let message = message_of(payload).ok_or_else(bad)?;
    let engine = engine::engine()?;
    engine::set_messages_seen(vec![message.clone()], true)?;
    engine
        .runtime
        .block_on(engine::push_messages_seen(vec![message.clone()], true))
        .ok();
    let all = matches!(action, NoticeAction::ReplyAll(_));
    match action {
        NoticeAction::Read => Ok(()),
        NoticeAction::Archive => engine.runtime.block_on(engine::apply_message_action(
            vec![message],
            engine::MessageAction::Archive,
        )),
        NoticeAction::Delete => engine.runtime.block_on(engine::apply_message_action(
            vec![message],
            engine::MessageAction::Delete,
        )),
        NoticeAction::Snooze(until) => {
            engine
                .runtime
                .block_on(engine::snooze_messages(vec![message], until, false))
        }
        NoticeAction::Reply(text) | NoticeAction::ReplyAll(text) => {
            let (row, signature) = {
                let store = engine::store()?;
                let account = AccountId(message.account_id);
                let row = store
                    .message(account, &message.mailbox, message.uid)?
                    .ok_or_else(bad)?;
                let signature = store
                    .signatures()?
                    .into_iter()
                    .find(|s| s.account == account && s.for_replies)
                    .map(|s| s.id);
                (row, signature)
            };
            let sender = if row.reply.reply_to.is_empty() {
                row.from_email.clone()
            } else {
                row.reply.reply_to.clone()
            };
            // Every Reply-To, and for Reply all everyone else: from the
            // headers, read again when the message is older than them.
            let envelope = engine
                .runtime
                .block_on(crate::api::reply::message_envelope(
                    message.account_id,
                    message.mailbox.clone(),
                    message.uid,
                ))
                .ok();
            // Reply all from a watch or a notice goes at once: never for a
            // blind copy, nor to people only a Mail-Followup-To names.
            if all
                && envelope
                    .as_ref()
                    .is_none_or(|e| crate::api::reply::others(e) == 0)
            {
                return Err(engine::EngineError::new(
                    engine::ErrorKind::Other,
                    "Reply all needs the app for this email",
                ));
            }
            let (to, cc) = match envelope {
                Some(e) if all && !e.reply_all_to.is_empty() => (e.reply_all_to, e.reply_all_cc),
                Some(e) if !e.reply_to.is_empty() => (e.reply_to, Vec::new()),
                _ => (vec![sender], Vec::new()),
            };
            let mut references: Vec<String> = row
                .reply
                .references
                .split_whitespace()
                .map(str::to_owned)
                .collect();
            let in_reply_to = (!row.reply.message_id.is_empty()).then(|| {
                references.push(row.reply.message_id.clone());
                row.reply.message_id.clone()
            });
            engine
                .runtime
                .block_on(engine::send_message(engine::OutgoingMessage {
                    account_id: message.account_id,
                    from_email: crate::api::groups::reply_from(
                        message.account_id,
                        message.mailbox.clone(),
                        message.uid,
                    )
                    .ok()
                    .flatten(),
                    files: Vec::new(),
                    to,
                    cc,
                    bcc: Vec::new(),
                    subject: reply_subject(&row.subject),
                    body: text,
                    in_reply_to,
                    references,
                    signature_id: signature,
                    signature_picked: false,
                    draft: None,
                    remind_at: None,
                    marks: Vec::new(),
                    images: Vec::new(),
                    plain_text: false,
                    read_receipt: false,
                    high_priority: false,
                }))
                .map(|_| ())
        }
    }
}

/// Android's passwords come from its Keystore, by way of the service;
/// elsewhere the engine reads the system keychain itself.
fn remember(passwords: &[(i64, String)]) {
    #[cfg(target_os = "android")]
    for (id, password) in passwords {
        crate::credentials::remember(AccountId(*id), password);
    }
    #[cfg(not(target_os = "android"))]
    let _ = passwords;
}

/// [text], from an email (a name, a subject, a preview, what the Vault
/// read), as a JSON string with its direction controls made harmless
/// (`piuma_core::bidi::neutralize`): the system shows it as it is, so an
/// override in a sender's name can't reorder the notice.
fn untrusted(text: &str) -> String {
    quote(&piuma_core::bidi::neutralize(text))
}

/// How many more people Reply all reaches than Reply, from the headers
/// kept with the message: 0 when they aren't known yet.
fn others(account_id: i64, mailbox: &str, uid: u32) -> u32 {
    let Ok(store) = engine::reader() else {
        return 0;
    };
    let account = AccountId(account_id);
    let Ok(Some(envelope)) = store.envelope(account, mailbox, uid) else {
        return 0;
    };
    // Counted as the app does; 0 for a blind copy (answering everyone
    // would tell them) and for a Reply all to be seen in compose first.
    crate::api::reply::describe(&store, account, mailbox, uid, &envelope)
        .map(|e| crate::api::reply::others(&e))
        .unwrap_or(0)
}

/// Notices as the service reads them: a JSON array, each with the
/// notification's id, who and what, the payload the app opens, and
/// whether it is silent (see [`quiet`]).
pub fn to_json(notices: &[MailNotice]) -> String {
    let items: Vec<String> = notices
        .iter()
        .map(|n| {
            let vault = n.reminder.as_ref().map_or(String::new(), |r| {
                format!(
                    r#","vault":{{"dueIn":{},"merchant":{},"title":{},"time":{},"amount":{},"currency":{}}}"#,
                    r.due_in.map_or(-1, i64::from),
                    untrusted(&r.merchant),
                    untrusted(&r.title),
                    quote(&r.time),
                    r.amount.unwrap_or(-1),
                    quote(&r.currency),
                )
            });
            let away = n.away.as_ref().map_or(String::new(), |a| {
                let names: Vec<String> = a.names.iter().map(|n| untrusted(n)).collect();
                format!(
                    r#","away":{{"emails":{},"people":{},"names":[{}]}}"#,
                    a.emails,
                    a.people,
                    names.join(",")
                )
            });
            let no_reply = n.no_reply.as_ref().map_or(String::new(), |r| {
                format!(r#","noReply":{{"sentDaysAgo":{}}}"#, r.sent_days_ago)
            });
            // How many more people Reply all reaches, for its button on a
            // watch; left out when none (or the headers aren't known yet).
            let others = if n.count == 1 && n.away.is_none() && n.reminder.is_none() {
                others(n.account_id, &n.mailbox, n.uid)
            } else {
                0
            };
            let others = if others > 0 {
                format!(r#","others":{others}"#)
            } else {
                String::new()
            };
            format!(
                r#"{{"id":{},"sender":{},"count":{},"subject":{},"preview":{},"payload":{},"silent":{}{}{}{}{}}}"#,
                notice_id(n),
                untrusted(&n.sender),
                n.count,
                untrusted(&n.subject),
                untrusted(&n.preview),
                quote(&if n.away.is_some() {
                    // Opens the inbox.
                    "inbox".to_owned()
                } else {
                    format!("{}\n{}\n{}", n.account_id, n.mailbox, n.uid)
                }),
                n.silent,
                vault,
                away,
                no_reply,
                others
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

/// `notices` as the quiet hours leave them at `week_minute` (minutes
/// since Monday 00:00, local time); unchanged if the engine can't say.
pub fn quiet(notices: Vec<MailNotice>, week_minute: u16) -> Vec<MailNotice> {
    engine::quiet_notices(notices.clone(), week_minute).unwrap_or(notices)
}

/// One notification per sender and account: a newer one replaces it;
/// a Vault notice, one per card; a reminder, one per sent email; "While
/// you were away", always the same.
fn notice_id(n: &MailNotice) -> i32 {
    let key = match &n.reminder {
        Some(r) => format!("vault\n{}", r.key),
        None if n.away.is_some() => "away".to_owned(),
        None if n.no_reply.is_some() => {
            format!("no-reply\n{}\n{}\n{}", n.account_id, n.mailbox, n.uid)
        }
        None => format!("{}\n{}", n.account_id, n.sender_email.to_lowercase()),
    };
    // FNV-1a: stable across runs, unlike the std hasher.
    let mut hash: u32 = 0x811c_9dc5;
    for b in key.bytes() {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    // Id 1 is the service's own notice.
    ((hash & 0x7fff_ffff) | 2) as i32
}

/// A JSON string.
fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(sender_email: &str, subject: &str) -> MailNotice {
        MailNotice {
            account_id: 2,
            mailbox: "INBOX".into(),
            uid: 41,
            sender: "Sara \"S\" Conti".into(),
            sender_email: sender_email.into(),
            subject: subject.into(),
            preview: "Line one\nline two".into(),
            count: 2,
            reminder: None,
            people: true,
            silent: false,
            away: None,
            no_reply: None,
        }
    }

    #[test]
    fn a_notice_payload_names_its_message() {
        let m = message_of("2\nINBOX/Work\n41").unwrap();
        assert_eq!(
            (m.account_id, m.mailbox.as_str(), m.uid),
            (2, "INBOX/Work", 41)
        );
        assert!(message_of("2\nINBOX").is_none());
        assert!(message_of("x\nINBOX\n1").is_none());
        assert_eq!(reply_subject("Dinner on Friday?"), "Re: Dinner on Friday?");
        assert_eq!(reply_subject("RE: Quote"), "RE: Quote");
    }

    #[test]
    fn notices_wait_for_the_service_only_once_it_is_on() {
        push(&[notice("sara@studio.it", "Off")]);
        assert!(wait(Duration::from_millis(10)).is_empty());
        enable();
        push(&[notice("sara@studio.it", "On")]);
        let got = wait(Duration::from_millis(10));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].subject, "On");
        assert!(wait(Duration::from_millis(10)).is_empty());
    }

    #[test]
    fn json_escapes_and_keeps_one_id_per_sender() {
        let a = notice("Sara@Studio.it", "Quote \\ “print”");
        let b = notice("sara@studio.it", "Other");
        assert_eq!(notice_id(&a), notice_id(&b));
        assert_ne!(notice_id(&a), notice_id(&notice("luca@studio.it", "x")));
        assert!(notice_id(&a) > 1);
        let json = to_json(&[a]);
        assert!(json.starts_with(r#"[{"id":"#));
        assert!(json.contains(r#""sender":"Sara \"S\" Conti""#));
        assert!(json.contains(r#""subject":"Quote \\ “print”""#));
        assert!(json.contains(r#""preview":"Line one\nline two""#));
        assert!(json.contains(r#""payload":"2\nINBOX\n41""#));
        assert!(json.contains(r#""count":2"#));
        assert!(json.ends_with(r#""silent":false}]"#));
    }

    #[test]
    fn direction_controls_from_an_email_are_made_harmless() {
        let mut n = notice("x@y.it", "Pay \u{202E}gro.evil");
        n.sender = "Bank\u{2069}\u{200F}".into();
        n.preview = "\u{2066}see".into();
        n.reminder = Some(engine::VaultReminder {
            due_in: Some(3),
            merchant: "Enel\u{202D}".into(),
            title: "\u{2067}Bill".into(),
            time: String::new(),
            amount: None,
            currency: String::new(),
            key: "K".into(),
        });
        n.away = Some(engine::AwayInfo {
            emails: 2,
            people: 1,
            names: vec!["Dad\u{202E}".into()],
        });
        let json = to_json(&[n]);
        for c in [
            '\u{202E}', '\u{202D}', '\u{2066}', '\u{2067}', '\u{2069}', '\u{200F}',
        ] {
            assert!(!json.contains(c), "{c:?} left in {json}");
        }
        assert!(json.contains("\"sender\":\"Bank\u{FFFD}\u{2060}\""));
        assert!(json.contains("\"subject\":\"Pay \u{FFFD}gro.evil\""));
        assert!(json.contains("\"preview\":\"\u{FFFD}see\""));
        assert!(json.contains("\"merchant\":\"Enel\u{FFFD}\""));
        assert!(json.contains("\"title\":\"\u{FFFD}Bill\""));
        assert!(json.contains("\"names\":[\"Dad\u{FFFD}\"]"));
    }

    #[test]
    fn a_vault_notice_carries_its_card() {
        let mut n = notice("", "Desk lamp");
        n.reminder = Some(engine::VaultReminder {
            due_in: None,
            merchant: "Corriere Rapido".into(),
            title: "Desk lamp".into(),
            time: "10:00".into(),
            amount: None,
            currency: String::new(),
            key: "TRK123".into(),
        });
        let json = to_json(std::slice::from_ref(&n));
        assert!(json.contains(
            r#""vault":{"dueIn":-1,"merchant":"Corriere Rapido","title":"Desk lamp","time":"10:00","amount":-1,"currency":""}}]"#
        ));
        assert_ne!(notice_id(&n), notice_id(&notice("", "Desk lamp")));
    }

    #[test]
    fn a_reminder_says_how_long_it_has_waited() {
        let mut n = notice("", "Quote for the Acme site");
        n.sender = "Luca".into();
        n.no_reply = Some(engine::NoReplyInfo { sent_days_ago: 3 });
        let json = to_json(std::slice::from_ref(&n));
        assert!(json.ends_with(r#""silent":false,"noReply":{"sentDaysAgo":3}}]"#));
        assert_ne!(
            notice_id(&n),
            notice_id(&notice("", "Quote for the Acme site"))
        );
    }

    #[test]
    fn while_you_were_away_names_who_wrote() {
        let mut n = notice("", "");
        n.silent = true;
        n.away = Some(engine::AwayInfo {
            emails: 12,
            people: 3,
            names: vec!["Sara Conti".into(), "Dad".into()],
        });
        let json = to_json(std::slice::from_ref(&n));
        assert!(json.contains(r#""silent":true"#));
        assert!(json.contains(r#""away":{"emails":12,"people":3,"names":["Sara Conti","Dad"]}}]"#));
        let mut other = notice("x@y.it", "");
        other.away = n.away.clone();
        assert_eq!(notice_id(&n), notice_id(&other));
    }

    #[test]
    fn a_refused_password_is_told_once_until_it_signs_in() {
        let store = Store::open_in_memory().unwrap();
        let id = store
            .add_account(&piuma_core::Account {
                id: AccountId(0),
                name: "Work \"W\"".into(),
                email: "matteo@studio.it".into(),
                sender_name: "Matteo".into(),
                color: "#3451D1".into(),
                kind: piuma_core::AccountKind::Jmap {
                    session_url: "https://jmap.studio.it/session".into(),
                    username: "matteo".into(),
                },
            })
            .unwrap();
        let notice = told(&store, id).unwrap();
        assert_eq!(notice.name, "Work \"W\"");
        assert_eq!(told(&store, id), None);
        let other = SignInNotice {
            account_id: id.0 + 1,
            name: "Other".into(),
            cancelled: false,
            certificate: false,
        };
        let mut pending = vec![notice.clone(), other.clone()];
        assert!(recover_sign_in(&store, id, &mut pending));
        assert_eq!(pending[0], other);
        assert_eq!(pending[1].account_id, id.0);
        assert!(pending[1].cancelled);
        assert!(!is_told(&store, id));
        assert!(!recover_sign_in(&store, id, &mut pending));
        assert_eq!(pending.len(), 2); // Repeated success is quiet.
        assert!(told(&store, id).is_some()); // A genuine new refusal still alerts.
        let mut delivered = Vec::new();
        assert!(recover_sign_in(&store, id, &mut delivered));
        // Withdraw even after the queue was drained.
        assert!(delivered[0].cancelled);
        // Signed in again, then refused again.
        store.set_setting(&told_key(id), "").unwrap();
        assert!(told(&store, id).is_some());
        store.set_setting(&told_key(id), "").unwrap();
        store
            .set_setting(&format!("account.{}.sign_in_alert", id.0), "off")
            .unwrap();
        assert_eq!(told(&store, id), None);

        // Other tests' engines tell their own accounts' refusals into the
        // same queue meanwhile: only this test's notices are taken.
        let take = |ours: &[SignInNotice]| {
            let mut failed = FAILED.lock().unwrap();
            let (mine, rest): (Vec<_>, Vec<_>) = failed.drain(..).partition(|n| ours.contains(n));
            *failed = rest;
            sign_in_json(&mine)
        };
        FAILED.lock().unwrap().push(notice.clone());
        // Waiting wakes for it, with no mail.
        assert!(wait(Duration::from_secs(5)).is_empty());
        let json = take(std::slice::from_ref(&notice));
        assert_eq!(
            json,
            format!(
                r#"[{{"id":{},"name":"Work \"W\"","payload":"account\n{}","certificate":false}}]"#,
                sign_in_id(id.0),
                id.0
            )
        );
        assert_ne!(sign_in_id(id.0), sign_in_id(id.0 + 1));
        assert_eq!(take(std::slice::from_ref(&notice)), "[]");
        FAILED.lock().unwrap().extend(delivered.clone());
        assert_eq!(
            take(&delivered),
            format!(r#"[{{"id":{},"cancel":true}}]"#, sign_in_id(id.0))
        );
        assert_eq!(take(&delivered), "[]");
        assert_eq!(sign_in_json(&[]), "[]");
    }

    #[test]
    fn a_removed_account_takes_its_sign_in_notice_along() {
        let store = Store::open_in_memory().unwrap();
        let id = store
            .add_account(&piuma_core::Account {
                id: AccountId(0),
                name: "Work".into(),
                email: "matteo@studio.it".into(),
                sender_name: "Matteo".into(),
                color: "#3451D1".into(),
                kind: piuma_core::AccountKind::Jmap {
                    session_url: "https://jmap.studio.it/session".into(),
                    username: "matteo".into(),
                },
            })
            .unwrap();
        let other = SignInNotice {
            account_id: id.0 + 1,
            name: "Other".into(),
            cancelled: false,
            certificate: false,
        };
        // Told, and still waiting for the service: it goes, and what may
        // have been shown already is withdrawn.
        let mut pending = vec![told(&store, id).unwrap(), other.clone()];
        assert!(forget_sign_in(&store, id, &mut pending));
        assert_eq!(pending[0], other);
        assert_eq!(pending[1].account_id, id.0);
        assert!(pending[1].cancelled);
        assert_eq!(pending.len(), 2);
        assert!(!is_told(&store, id));
        // Never told: nothing to withdraw, and a stray failure still goes.
        let mut pending = vec![
            SignInNotice {
                account_id: id.0,
                name: "Work".into(),
                cancelled: false,
                certificate: false,
            },
            other.clone(),
        ];
        assert!(!forget_sign_in(&store, id, &mut pending));
        assert_eq!(pending, [other]);
    }
}
