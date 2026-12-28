//! What the Flutter app can ask the engine. Every function here is mirrored
//! in Dart by flutter_rust_bridge (`lib/engine/`). This file only declares
//! them, with the types they carry; what they do is in [`crate::engine`].

use flutter_rust_bridge::frb;
use piuma_core::pending::{ARCHIVE_READ_NEWSLETTERS, ARCHIVE_UNOPENED_NEWSLETTERS};
use piuma_core::{files, notify, AccountId};

use crate::engine::{
    account_folders, account_setup, briefs, drafting, invitations, mail_lists, message_actions,
    message_reading, newsletter_list, notices, preferences, search_results, sender_pictures,
    sending, signature_info, startup, translation, vault_board, waiting_mail, watchers,
};
use crate::frb_generated::StreamSink;

// What the other bridge files use.
pub(crate) use crate::engine::account_setup::{
    add_checked_account, keep_account, pins_of, signed_in,
};
pub(crate) use crate::engine::connections::{
    bulk_reader, engine, is_open, reader, store, StoreGuard,
};
pub(crate) use crate::engine::drafting::save_waiting_drafts;
pub(crate) use crate::engine::errors::certificate_error;
pub(crate) use crate::engine::mail_lists::{
    combine_rows, filter, in_conversation, inbox_row, with_files,
};
pub(crate) use crate::engine::message_reading::{body_block, file_risk};
pub(crate) use crate::engine::notices::notices_for;
pub(crate) use crate::engine::now_secs;
pub(crate) use crate::engine::preferences::switch;
pub(crate) use crate::engine::sending::{deliver_outbox, send_outbox_at};
pub(crate) use crate::engine::startup::kick_maintenance;
pub(crate) use crate::engine::watchers::{changes_dropped, stop_watching, watch_account, WATCHED};

/// What went wrong, so the app can word it in the person's language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    NotOpen,
    WrongPassword,
    Unreachable,
    InsecureConnection,
    Keychain,
    /// Linux with no Secret Service running: nowhere safe for passwords.
    NoKeyring,
    /// The server's certificate was refused; `detail` is the certificate
    /// as JSON ([`certificate_error`]), for the person to decide.
    Certificate,
    /// OAuth: this build has no client for the provider, and none was
    /// given.
    SignInUnavailable,
    /// OAuth: the person closed or cancelled the provider's page.
    SignInCancelled,
    /// OAuth: the provider refused (the person said no, the answer was
    /// forged, the client is wrong).
    SignInDenied,
    /// OAuth: new servers for an account that signs in with a provider's
    /// page that aren't that provider's, or not over TLS.
    OAuthServers,
    /// A recipient is not an email address; `detail` is the address.
    BadAddress,
    NoRecipients,
    /// The outgoing server refused the message.
    Rejected,
    /// A logo that is not a PNG or JPEG image.
    NotAnImage,
    /// A logo that stays over 40 KB even when shrunk.
    TooBig,
    /// Sync: the recovery phrase doesn't open the space.
    WrongPhrase,
    /// Sync: the recovery phrase was the space's, and was replaced since:
    /// only the newest one opens it.
    OldPhrase,
    /// Sync: the code typed on the other device wasn't the one shown.
    WrongCode,
    /// Sync: this device isn't linked, or sync is off.
    NotLinked,
    /// Sync: the mailbox holds no space.
    NoSpace,
    /// Sync: nobody answered a pairing in time, or it was cancelled.
    Expired,
    /// Sync: a linked device said "Not me".
    Refused,
    /// Sync: the mailbox to move the space to holds another one.
    Taken,
    /// Sync: only an older copy of the space was found, and left out.
    Rollback,
    /// Sync: the space was written by a newer version of Piuma.
    Outdated,
    /// Sync: two devices removed each other and nothing tells which came
    /// first: the space can't be joined until the mailbox holds only one
    /// side.
    Conflict,
    /// An account still has mail written in it that hasn't gone (see
    /// `account_unsent`): it isn't removed until that is sent or deleted.
    Unsent,
    /// The account holds the sync space: move sync to another mailbox or
    /// turn sync off before removing it.
    SyncHome,
    /// Not enough free room on the disk for what was asked.
    DiskFull,
    /// An address on a server not trusted with the sign-in, or one a
    /// redirect took the sign-in away to: it wasn't followed.
    Untrusted,
    Other,
}

#[derive(Debug, Clone)]
pub struct EngineError {
    pub kind: ErrorKind,
    /// Technical detail for logs and bug reports.
    pub detail: String,
}

#[derive(Debug, Clone, Copy)]
pub enum ConnectionSecurity {
    Tls,
    StartTls,
    None,
}

#[derive(Debug, Clone)]
pub struct AccountInfo {
    pub id: i64,
    pub name: String,
    pub email: String,
    /// The person's name in From; may be empty.
    pub sender_name: String,
    /// "#RRGGBB".
    pub color: String,
}

/// One row of the unified inbox.
#[derive(Debug, Clone)]
pub struct InboxRow {
    /// Server copies, populated only for a combined row across accounts.
    pub copies: Vec<MessageRef>,
    pub account_id: i64,
    pub mailbox: String,
    pub uid: u32,
    pub from_name: String,
    pub from_email: String,
    pub subject: String,
    pub preview: String,
    /// Seconds since the Unix epoch.
    pub received_at: i64,
    pub seen: bool,
    pub flagged: bool,
    /// Message-ID, for replies; may be empty.
    pub message_id: String,
    /// References, space separated.
    pub references: String,
    /// Reply-To when it differs from the sender; may be empty.
    pub reply_to: String,
    /// Who it went to, names or addresses, comma separated.
    pub to: String,
    /// The conversation it belongs to; empty for a single message.
    pub thread: String,
    /// How many messages that conversation has (1 for a single message).
    pub messages: u32,
    /// The folder it is in, when that folder has a job.
    pub folder: Option<MailFolder>,
    /// How many files are attached, and how many of them are pictures,
    /// as far as this device has listed them; 0 in lists that don't say.
    pub files: u32,
    pub pictures: u32,
    /// It carries an invite, as far as its cached body says.
    pub invite: bool,
    /// Its labels' keywords (`LabelsToApprove`).
    pub labels: Vec<String>,
}

/// A list of every account's messages with the same job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailFolder {
    Inbox,
    Sent,
    Archive,
    Drafts,
    Newsletters,
    Snoozed,
}

/// A half of the inbox, as its tabs show it; `All` for the whole list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxTab {
    All,
    People,
    Notifications,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncEventKind {
    /// Downloading: `done` of `total` new messages.
    Progress,
    /// In line with the server; `added` and `removed` say what changed.
    Synced,
    /// The server can't be reached right now; retrying on its own.
    Offline,
    /// The password stopped working; the account needs attention.
    SignInFailed,
    /// Mail waiting in the outbox went out; `added` says how many.
    OutboxSent,
    /// Changes made here (a move, read or unread, a label) that the server
    /// kept refusing were given up; `removed` says how many. Their
    /// messages are back as the server has them.
    ChangesDropped,
    /// Android: the engine got a secret for the Keystore (a renewed
    /// sign-in): `take_new_secrets` has it, to keep at once.
    SecretsChanged,
}

#[derive(Debug, Clone)]
pub struct SyncEvent {
    pub kind: SyncEventKind,
    pub account_id: i64,
    pub done: u32,
    pub total: u32,
    pub added: u32,
    pub removed: u32,
    pub reason: String,
    /// With [SyncEventKind::Synced]: what deserves a notification.
    pub notices: Vec<MailNotice>,
}

/// One notification: a sender's newest message, and how many came.
#[derive(Debug, Clone)]
pub struct MailNotice {
    pub account_id: i64,
    pub mailbox: String,
    pub uid: u32,
    pub sender: String,
    pub sender_email: String,
    pub subject: String,
    pub preview: String,
    pub count: u32,
    /// Set for a Vault notice, which the app and the service put in words.
    pub reminder: Option<VaultReminder>,
    /// Written by a person, not a machine.
    pub people: bool,
    /// Shown without a sound (quiet hours); set by [`quiet_notices`].
    pub silent: bool,
    /// Set for "While you were away", once quiet hours that held notices
    /// back are over; the app and the service put it in words.
    pub away: Option<AwayInfo>,
    /// Set for "Remind me if nobody replies": sent mail back at the top
    /// of the inbox. `sender` is who it waits on.
    pub no_reply: Option<NoReplyInfo>,
}

/// Sent mail nobody has replied to, back as its reminder asked.
#[derive(Debug, Clone)]
pub struct NoReplyInfo {
    /// Whole days, by the calendar, since it was sent.
    pub sent_days_ago: u32,
}

/// What came while quiet hours held notices back.
#[derive(Debug, Clone)]
pub struct AwayInfo {
    pub emails: u32,
    /// Of those, written by people.
    pub people: u32,
    /// Who, newest first, at most three.
    pub names: Vec<String>,
}

/// A Vault notice (`Notifications`): a parcel arriving today, or a bill
/// due soon. Its message is the card's newest email.
#[derive(Debug, Clone)]
pub struct VaultReminder {
    /// None for a parcel; days left for a bill (0: due today).
    pub due_in: Option<u32>,
    pub merchant: String,
    /// The item or the bill.
    pub title: String,
    /// "HH:MM" when the email gives one.
    pub time: String,
    /// In cents, with its ISO currency.
    pub amount: Option<i64>,
    pub currency: String,
    /// The card's key, for one notice per card.
    pub key: String,
}

#[frb(init)]
pub fn init_app() {
    startup::init_app()
}

/// Opens (or creates) the local database. Call once at startup, and wait
/// for it: when the app was updated, the database is copied
/// (`piuma.db.before-update`) and its schema brought up to date first,
/// which on a big mailbox takes a while ("Updating your mail"). Work on
/// many messages is then done in the background, a step at a time
/// ([`Store::maintain`]).
pub fn open_engine(db_path: String) -> Result<(), EngineError> {
    startup::open_engine(db_path)
}

/// Whether `from`→`to` translates on this device with Firefox's models:
/// "installed", "supported" (downloaded first) or "unsupported".
pub async fn translate_status(from: String, to: String) -> Result<String, EngineError> {
    translation::translate_status(from, to).await
}

/// About how many bytes `from`→`to` still downloads.
pub async fn translate_download_size(from: String, to: String) -> Result<Option<u64>, EngineError> {
    translation::translate_download_size(from, to).await
}

/// How far a pair's download is, 0 to 1, while [translate_texts] waits.
pub fn watch_translate_progress(sink: StreamSink<f64>) -> Result<(), EngineError> {
    translation::watch_translate_progress(sink)
}

/// A language pair downloaded for translation, as "de-en".
pub struct TranslatePair {
    pub name: String,
    pub bytes: u64,
}

/// The pairs downloaded for translation, for Settings › Appearance.
pub async fn translate_pairs() -> Result<Vec<TranslatePair>, EngineError> {
    translation::translate_pairs().await
}

/// Deletes a downloaded pair ("de-en"); it downloads again when used.
pub async fn remove_translate_pair(name: String) -> Result<(), EngineError> {
    translation::remove_translate_pair(name).await
}

/// `texts` in `to`, one for one, downloading the pair first if needed.
pub async fn translate_texts(
    texts: Vec<String>,
    from: String,
    to: String,
) -> Result<Vec<String>, EngineError> {
    translation::translate_texts(texts, from, to).await
}

#[frb(sync)]
pub fn accounts() -> Result<Vec<AccountInfo>, EngineError> {
    Ok(reader()?
        .accounts()?
        .iter()
        .map(AccountInfo::from)
        .collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsSource {
    /// A provider the engine knows.
    Known,
    /// Published by the mail domain.
    Published,
    /// Usual host names that answered.
    Guessed,
}

/// Server settings found from an email address.
#[derive(Debug, Clone)]
pub struct FoundSettings {
    pub imap_host: String,
    pub imap_port: u16,
    pub imap_security: ConnectionSecurity,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_security: ConnectionSecurity,
    pub username: String,
    pub source: SettingsSource,
    /// The JMAP session, when the domain serves JMAP: the account then
    /// uses it in place of IMAP and SMTP.
    pub jmap_url: Option<String>,
    /// The provider (`microsoft`, `google`) whose own sign-in page these
    /// servers want, in place of a password.
    pub oauth: Option<String>,
}

/// Looks for the server settings of an address. None means the person
/// has to enter them.
pub async fn discover_settings(email: String) -> Result<Option<FoundSettings>, EngineError> {
    account_setup::discover_settings(email).await
}

/// An outgoing server. Left out, the engine guesses `smtp.<domain>:465`.
#[derive(Debug, Clone)]
pub struct OutgoingServer {
    pub host: String,
    pub port: u16,
    pub security: ConnectionSecurity,
}

/// A server certificate the person chose to trust, by its SHA-256
/// fingerprint (`AB:CD:…`), for the server `host`.
#[derive(Debug, Clone)]
pub struct TrustedCertificate {
    pub host: String,
    pub fingerprint: String,
}

/// Checks the settings against the server, saves the password in the
/// system keychain and adds the account. `trusted` are certificates the
/// person chose to trust for its servers, after a [ErrorKind::Certificate].
#[allow(clippy::too_many_arguments)]
pub async fn add_imap_account(
    name: String,
    email: String,
    sender_name: String,
    color: String,
    host: String,
    port: u16,
    security: ConnectionSecurity,
    username: String,
    password: String,
    smtp: Option<OutgoingServer>,
    trusted: Vec<TrustedCertificate>,
) -> Result<AccountInfo, EngineError> {
    account_setup::add_imap_account(
        name,
        email,
        sender_name,
        color,
        host,
        port,
        security,
        username,
        password,
        smtp,
        trusted,
    )
    .await
}

/// Checks the login against a JMAP server, saves the password in the
/// system keychain and adds the account.
#[allow(clippy::too_many_arguments)]
pub async fn add_jmap_account(
    name: String,
    email: String,
    sender_name: String,
    color: String,
    session_url: String,
    password: String,
    api_token: bool,
    trusted: Vec<TrustedCertificate>,
) -> Result<AccountInfo, EngineError> {
    account_setup::add_jmap_account(
        name,
        email,
        sender_name,
        color,
        session_url,
        password,
        api_token,
        trusted,
    )
    .await
}

/// How many conversations a unified folder lists; [account] keeps one
/// account's, all when None, [group] and [address] one group's or one of
/// its addresses', [tab] one half of the inbox, and [unread] only the
/// conversations with something unread.
pub fn folder_count(
    folder: MailFolder,
    account: Option<i64>,
    group: Option<i64>,
    address: Option<String>,
    tab: Option<InboxTab>,
    unread: bool,
) -> Result<u32, EngineError> {
    mail_lists::folder_count(folder, account, group, address, tab, unread)
}

pub fn folder_unread(
    folder: MailFolder,
    account: Option<i64>,
    group: Option<i64>,
    address: Option<String>,
    tab: Option<InboxTab>,
) -> Result<u32, EngineError> {
    mail_lists::folder_unread(folder, account, group, address, tab)
}

/// Rows `offset..offset+limit` of a unified folder, newest first: one per
/// conversation, showing its newest message there. [account] keeps one
/// account's, all when None; [unread] only conversations with something
/// unread.
#[allow(clippy::too_many_arguments)]
pub fn folder_page(
    folder: MailFolder,
    account: Option<i64>,
    group: Option<i64>,
    address: Option<String>,
    tab: Option<InboxTab>,
    unread: bool,
    offset: u32,
    limit: u32,
) -> Result<Vec<InboxRow>, EngineError> {
    mail_lists::folder_page(folder, account, group, address, tab, unread, offset, limit)
}

/// Every message of a conversation, oldest first.
pub fn conversation(account_id: i64, thread: String) -> Result<Vec<InboxRow>, EngineError> {
    mail_lists::conversation(account_id, thread)
}

/// "In short" over a long conversation, as in `FeatureSummary`: found on
/// this device from the messages already here.
#[derive(Debug, Clone)]
pub struct ThreadBrief {
    pub points: Vec<String>,
    /// What the last message asks of you, in its own words.
    pub your_turn: Option<String>,
    /// Who asks it.
    pub asked_by: String,
    /// The messages' own words, for the device's own model to rewrite
    /// [points] from where it has one.
    pub transcript: String,
}

/// The gist of a conversation; None when it is short or plain. Messages
/// not downloaded yet count with their preview.
pub fn thread_brief(account_id: i64, thread: String) -> Result<Option<ThreadBrief>, EngineError> {
    briefs::thread_brief(account_id, thread)
}

/// "In short" on a sender's card; None for someone who wrote once.
#[derive(Debug, Clone)]
pub struct SenderBriefInfo {
    pub recent: u32,
    pub topic: Option<String>,
    pub waiting: bool,
}

#[frb(sync)]
pub fn sender_brief(email: String) -> Result<Option<SenderBriefInfo>, EngineError> {
    briefs::sender_brief(email)
}

/// How much a sender writes, for a newsletter's card.
#[derive(Debug, Clone)]
pub struct SenderStats {
    /// Emails in the last [SENDER_STATS_DAYS] days.
    pub recent: u32,
    /// Of those, opened.
    pub opened: u32,
    /// Their mail goes to Newsletters.
    pub in_newsletters: bool,
}

/// The days [sender_stats] looks back.
pub const SENDER_STATS_DAYS: u32 = 56;

#[frb(sync)]
pub fn sender_stats(email: String) -> Result<SenderStats, EngineError> {
    briefs::sender_stats(email)
}

/// One message as a list row, with its conversation, e.g. to open it from
/// a notification. None when it is gone.
pub fn message_row(
    account_id: i64,
    mailbox: String,
    uid: u32,
) -> Result<Option<InboxRow>, EngineError> {
    mail_lists::message_row(account_id, mailbox, uid)
}

/// Rows that copies of one message in several accounts are combined into:
/// labels, starred, snoozed and waiting use the same identity rule. Which
/// rows a page has is decided in SQLite.
#[frb(ignore)]
pub(crate) trait CombinedRow {
    fn row(&mut self) -> &mut InboxRow;
}

#[frb(ignore)]
impl CombinedRow for InboxRow {
    fn row(&mut self) -> &mut InboxRow {
        self
    }
}

#[frb(ignore)]
impl CombinedRow for SnoozedRow {
    fn row(&mut self) -> &mut InboxRow {
        &mut self.row
    }
}

#[frb(ignore)]
impl CombinedRow for WaitingRow {
    fn row(&mut self) -> &mut InboxRow {
        &mut self.row
    }
}

/// Conversations per period, for the list's section headers. `edges` are
/// descending timestamps; the result has one count per pair of edges.
pub fn folder_counts_between(
    folder: MailFolder,
    account: Option<i64>,
    group: Option<i64>,
    address: Option<String>,
    tab: Option<InboxTab>,
    unread: bool,
    edges: Vec<i64>,
) -> Result<Vec<u32>, EngineError> {
    mail_lists::folder_counts_between(folder, account, group, address, tab, unread, edges)
}

/// Follows every account not followed yet, and sends what happens to
/// this stream from now on. Safe to call again, after adding an account.
pub fn start_sync(sink: StreamSink<SyncEvent>) -> Result<(), EngineError> {
    watchers::start_sync(sink)
}

/// The `reason` of a [SyncEventKind::SignInFailed] for a server
/// certificate that was refused, rather than the password.
pub const CERTIFICATE_REFUSED: &str = "certificate";

/// The reminders due now, each given once: sent mail nobody has replied
/// to, back as "Remind me" asked; and the Vault's, a parcel on its
/// delivery day, a bill within three days of its due date, as the
/// switches in Settings › Notifications allow. None before 8:00 or in the
/// night's quiet hours. First, once quiet hours that held notices back are
/// over, "While you were away". `utc_offset_minutes` says where "today"
/// is.
pub fn vault_reminders(utc_offset_minutes: i32) -> Result<Vec<MailNotice>, EngineError> {
    notices::vault_reminders(utc_offset_minutes)
}

/// True while Android's background service shows the notifications, so
/// the app does not show them twice.
#[frb(sync)]
pub fn native_notices() -> bool {
    crate::background::enabled()
}

/// Android only, where the app keeps passwords in the Android Keystore:
/// hands one over at start, before [`start_sync`]. Elsewhere it does
/// nothing; the engine reads the system keychain itself.
#[frb(sync)]
pub fn remember_password(account_id: i64, password: String) {
    account_setup::remember_password(account_id, password)
}

/// Checks a new password for an account whose sign-in failed, saves it in
/// the system keychain and follows the account again. `trusted` are
/// certificates the person chose to trust for its servers, after a
/// [ErrorKind::Certificate]: kept only once the check went through, and
/// only for the account's own servers.
pub async fn sign_in_again(
    account_id: i64,
    password: String,
    trusted: Vec<TrustedCertificate>,
) -> Result<(), EngineError> {
    account_setup::sign_in_again(account_id, password, trusted).await
}

/// The readable text of a message. Downloads it the first time.
pub async fn message_body(
    account_id: i64,
    mailbox: String,
    uid: u32,
) -> Result<String, EngineError> {
    message_reading::message_body(account_id, mailbox, uid).await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Paragraph,
    Heading,
    ListItem,
    Image,
    Rule,
    Code,
}

/// A run of text with one look.
#[derive(Debug, Clone)]
pub struct TextSpan {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    /// Already cleaned of tracking parameters. http, https or mailto.
    pub link: Option<String>,
    /// The text shows a different address than where the link goes.
    pub suspicious: bool,
}

#[derive(Debug, Clone)]
pub struct BodyImage {
    /// Remote address, empty when the image is in `data`.
    pub url: String,
    pub data: Option<Vec<u8>>,
    pub alt: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub link: Option<String>,
}

#[derive(Debug, Clone)]
pub struct BodyBlock {
    pub kind: BlockKind,
    /// Heading level (1 large, 2 small) or list depth.
    pub level: u8,
    /// Quote depth, 0 when not quoted.
    pub quote: u8,
    pub marker: String,
    pub spans: Vec<TextSpan>,
    pub image: Option<BodyImage>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackerKind {
    Pixel,
    Font,
    Style,
}

#[derive(Debug, Clone)]
pub struct StoppedTracker {
    pub kind: TrackerKind,
    pub host: String,
    pub count: u32,
}

/// A message made safe to read: see `piuma_core::reading`.
/// A file attached to a message.
#[derive(Debug, Clone)]
pub struct AttachmentInfo {
    /// Where it is in the message, to fetch it with [save_attachment].
    pub part_id: u32,
    pub name: String,
    pub mime: String,
    pub size: u64,
    /// Why it deserves a word before it opens, from its name.
    pub risk: Option<FileRisk>,
}

/// Why a file deserves a word before it opens (`ProtectionToApprove`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileRisk {
    /// A program or a script.
    Program,
    /// A program named like a document ("invoice.pdf.exe").
    Disguised,
    /// An Office file with macros.
    Macros,
    /// An archive locked with a password.
    Locked,
    /// A web page, which opens in the browser.
    Web,
}

/// Whether a saved file is an archive locked with a password, which no
/// scanner can look into: opening it asks first.
pub async fn locked_archive(path: String) -> bool {
    std::fs::read(&path).is_ok_and(|data| files::locked_archive(&data))
}

#[derive(Debug, Clone)]
pub struct ReadableMessage {
    pub blocks: Vec<BodyBlock>,
    pub attachments: Vec<AttachmentInfo>,
    pub remote_images: u32,
    pub trackers: Vec<StoppedTracker>,
    pub links_cleaned: u32,
    /// The sender is trusted: their images load on their own.
    pub trusted: bool,
    /// Remote images wait for consent (the default).
    pub block_images: bool,
    /// The calendar invite it carries, if any.
    pub invite: Option<InviteInfo>,
    /// Days with a time in its words, offered for a calendar.
    pub dates: Vec<super::calendars::FoundDateInfo>,
    /// It was built as a layout: its original is worth a look.
    pub layout: bool,
    /// The language it is written in ("de"), when sure, for Translate.
    pub language: Option<String>,
}

/// An email as it was sent, made safe for the web view.
#[derive(Debug, Clone)]
pub struct OriginalMessage {
    pub html: String,
    /// Links whose text shows another site: the link, and that text.
    pub suspicious: Vec<SuspiciousLink>,
}

#[derive(Debug, Clone)]
pub struct SuspiciousLink {
    pub link: String,
    pub shown: String,
}

/// The message's original layout (`OriginalToApprove`). With
/// `load_images`, its remote images come in too, fetched by the engine.
pub async fn message_original(
    account_id: i64,
    mailbox: String,
    uid: u32,
    load_images: bool,
) -> Result<OriginalMessage, EngineError> {
    message_reading::message_original(account_id, mailbox, uid, load_images).await
}

/// The switches of Privacy & security. All on unless turned off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrivacySettings {
    pub block_images: bool,
    pub stop_pixels: bool,
    pub clean_links: bool,
    pub warn_links: bool,
    /// "Show verified sender": the mark of DKIM, SPF and DMARC.
    pub verified_sender: bool,
    /// "Sender pictures": contact photos and verified company logos.
    pub sender_pictures: bool,
    /// "Website icons": for companies without a logo.
    pub website_icons: bool,
}

pub fn privacy_settings() -> Result<PrivacySettings, EngineError> {
    preferences::privacy_settings()
}

/// Whether the sender of a message read here is verified: the account's
/// server vouched for its From. False while "Show verified sender" is off.
#[frb(sync)]
pub fn sender_verified(account_id: i64, mailbox: String, uid: u32) -> Result<bool, EngineError> {
    message_reading::sender_verified(account_id, mailbox, uid)
}

/// Why a message's sender isn't who they say, for the reader's warning
/// band (`ProtectionToApprove` section 2).
#[derive(Debug, Clone)]
pub struct SenderWarning {
    pub kind: SenderWarningKind,
    /// The domain in From.
    pub domain: String,
    /// The domain it looks like, and how many emails came from that one.
    pub like: Option<String>,
    pub like_count: u32,
    /// The company its name claims.
    pub brand: Option<String>,
    pub dmarc_failed: bool,
    pub signed_by: Option<String>,
    pub sent_by: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SenderWarningKind {
    LooksLike,
    Brand,
    DmarcFailed,
}

/// The warning for a message's sender, or None when nothing is wrong or
/// its body isn't kept yet.
pub fn sender_warning(
    account_id: i64,
    mailbox: String,
    uid: u32,
) -> Result<Option<SenderWarning>, EngineError> {
    message_reading::sender_warning(account_id, mailbox, uid)
}

pub fn set_privacy_settings(settings: PrivacySettings) -> Result<(), EngineError> {
    preferences::set_privacy_settings(settings)
}

/// The switches of Settings › Features. All on unless turned off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeatureSettings {
    pub newsletters: bool,
    pub vault: bool,
    pub attachments: bool,
    /// "In short" above long conversations.
    pub in_short: bool,
    pub translate: bool,
    /// "Add to calendar" for dates found in the text.
    pub found_dates: bool,
}

#[frb(sync)]
pub fn feature_settings() -> Result<FeatureSettings, EngineError> {
    preferences::feature_settings()
}

pub fn set_feature_settings(settings: FeatureSettings) -> Result<(), EngineError> {
    preferences::set_feature_settings(settings)
}

/// Settings › Organizing: read newsletters more than a week old leave
/// for Archive with the next sync. On unless turned off.
pub fn archive_read_newsletters() -> Result<bool, EngineError> {
    Ok(store()?.setting(ARCHIVE_READ_NEWSLETTERS)?.as_deref() != Some("off"))
}

pub fn set_archive_read_newsletters(on: bool) -> Result<(), EngineError> {
    store()?.set_setting(ARCHIVE_READ_NEWSLETTERS, if on { "on" } else { "off" })?;
    Ok(())
}

/// Settings › Organizing, every night: newsletters
/// left unopened for 30 days leave for Archive. Off unless turned on.
pub struct UnopenedNewsletters {
    pub on: bool,
    /// How many it archived on this device, every account.
    pub archived: u32,
}

pub fn unopened_newsletters() -> Result<UnopenedNewsletters, EngineError> {
    preferences::unopened_newsletters()
}

pub fn set_unopened_newsletters(on: bool) -> Result<(), EngineError> {
    store()?.set_setting(ARCHIVE_UNOPENED_NEWSLETTERS, if on { "on" } else { "off" })?;
    Ok(())
}

/// "Notify me about" in Settings › Notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyMode {
    People,
    All,
    Off,
}

/// Settings › Notifications. Times are minutes after local midnight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotifySettings {
    pub mode: NotifyMode,
    pub quiet: bool,
    pub quiet_from: u16,
    pub quiet_to: u16,
    /// Quiet all day on Saturday and Sunday.
    pub weekends: bool,
    /// While quiet: no notices (summed up at the end), not just no sound.
    pub hold: bool,
    /// Vault: parcels on their delivery day, bills three days ahead.
    pub parcels: bool,
    pub due: bool,
}

#[frb(sync)]
pub fn notify_settings() -> Result<NotifySettings, EngineError> {
    Ok(notify::Settings::load(&*reader()?)?.into())
}

#[frb(sync)]
pub fn set_notify_settings(settings: NotifySettings) -> Result<(), EngineError> {
    Ok(settings.to_core().save(&*store()?)?)
}

/// Whether the phone's swipe hint is still to play. The first ask says
/// yes and marks it played, so it plays once on this device.
#[frb(sync)]
pub fn take_swipe_hint() -> Result<bool, EngineError> {
    preferences::take_swipe_hint()
}

/// Settings › Appearance: light, dark, or as the system is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeChoice {
    Light,
    Dark,
    Automatic,
}

/// Settings › Appearance. Automatic, comfortable rows, two lines of
/// preview until changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppearanceSettings {
    pub theme: ThemeChoice,
    pub compact: bool,
    pub preview_lines: u8,
    /// Translate's target language ("it"); None follows the app's.
    pub translate_into: Option<String>,
    /// The app's language ("it"); None follows the device's.
    pub language: Option<String>,
    /// An email built as a layout opens as it was sent (true) or in the
    /// clean reading view (false, the default). Remote images wait for
    /// consent either way.
    pub open_original: bool,
}

#[frb(sync)]
pub fn appearance_settings() -> Result<AppearanceSettings, EngineError> {
    preferences::appearance_settings()
}

#[frb(sync)]
pub fn set_appearance_settings(settings: AppearanceSettings) -> Result<(), EngineError> {
    preferences::set_appearance_settings(settings)
}

/// `notices` as quiet hours leave them at `week_minute` (minutes since
/// Monday 00:00, local time): those of covered accounts lose their sound,
/// or, with "No notices", are kept for "While you were away" and left out.
/// Reminders (the Vault's and "Remind me"'s) are never held, only silent.
#[frb(sync)]
pub fn quiet_notices(
    notices: Vec<MailNotice>,
    week_minute: u16,
) -> Result<Vec<MailNotice>, EngineError> {
    notices::quiet_notices(notices, week_minute)
}

/// Whether `week_minute` (minutes since Monday 00:00, local time) falls
/// in the quiet hours.
#[frb(sync)]
pub fn notify_quiet_at(week_minute: u16) -> Result<bool, EngineError> {
    Ok(notify::Settings::load(&*reader()?)?.quiet_at(week_minute))
}

/// The local week minute now, for [`quiet_notices`].
#[frb(sync)]
pub fn week_minute_now(utc_offset_minutes: i32) -> u16 {
    notify::week_minute_at(now_secs(), utc_offset_minutes)
}

/// Whether quiet hours cover an account; one switched off rings as usual.
#[frb(sync)]
pub fn notify_covers(account_id: i64) -> Result<bool, EngineError> {
    Ok(notify::covers(&*reader()?, AccountId(account_id))?)
}

#[frb(sync)]
pub fn set_notify_covers(account_id: i64, covered: bool) -> Result<(), EngineError> {
    Ok(notify::set_covers(
        &*store()?,
        AccountId(account_id),
        covered,
    )?)
}

/// What was stopped in the messages first read in the last `days` days.
#[derive(Debug, Clone, Copy)]
pub struct PrivacyStats {
    /// Every tracker, pixels included.
    pub trackers: u32,
    pub pixels: u32,
    pub links_cleaned: u32,
    pub suspicious_links: u32,
}

pub fn privacy_stats(days: u32) -> Result<PrivacyStats, EngineError> {
    preferences::privacy_stats(days)
}

#[derive(Debug, Clone)]
pub struct TrustedSenderInfo {
    pub email: String,
    /// The name in their latest message; may be empty.
    pub name: String,
    /// When they were trusted, in seconds since the epoch.
    pub since: i64,
}

/// The message as blocks the app draws. Downloads it the first time.
/// `utc_offset_minutes` is where you are, to read days like "Friday".
pub async fn message_readable(
    account_id: i64,
    mailbox: String,
    uid: u32,
    utc_offset_minutes: i32,
) -> Result<ReadableMessage, EngineError> {
    message_reading::message_readable(account_id, mailbox, uid, utc_offset_minutes).await
}

/// Fetches one attachment and saves it in `folder` under a name no other
/// file there has. Returns the saved file's path.
pub async fn save_attachment(
    account_id: i64,
    mailbox: String,
    uid: u32,
    part_id: u32,
    name: String,
    folder: String,
) -> Result<String, EngineError> {
    message_reading::save_attachment(account_id, mailbox, uid, part_id, name, folder).await
}

/// A remote image, once the person allowed it. [message] names the
/// message it is in ("account/mailbox/uid", or any other name for one
/// outside the mailbox): the images of one message share a total
/// (`piuma_core::images::MAX_TOTAL_BYTES`). Without it, the image shares
/// one total with every other unnamed one.
pub async fn fetch_image(url: String, message: Option<String>) -> Result<Vec<u8>, EngineError> {
    sender_pictures::fetch_image(url, message).await
}

/// The picture of a company sender (`PicturesToApprove`): its brand logo,
/// or its website's icon, as a square PNG; none for people at mail
/// providers, while "Sender pictures" is off, or when there is nothing. A
/// photo in one of the person's address books comes before any of these.
///
/// A logo is only for the message [account_id], [mailbox], [uid], and only
/// when that message's own DMARC check passed (`Store::logo_allowed`):
/// never for a domain because some other message of it was verified. It
/// is looked up only when [opened] (the person is reading that message),
/// and kept per organization; a list shows it once it is kept. Icons are
/// looked up once per domain, as before, when "Website icons" is on.
pub async fn sender_picture(
    email: String,
    account_id: Option<i64>,
    mailbox: Option<String>,
    uid: Option<u32>,
    opened: bool,
) -> Result<Option<Vec<u8>>, EngineError> {
    sender_pictures::sender_picture(email, account_id, mailbox, uid, opened).await
}

/// Always load a sender's images, or stop.
pub fn set_sender_trusted(email: String, trusted: bool) -> Result<(), EngineError> {
    Ok(store()?.set_trusted(&email, trusted, now_secs())?)
}

/// Whether a sender's new mail makes no notification.
#[frb(sync)]
pub fn sender_muted(email: String) -> Result<bool, EngineError> {
    Ok(reader()?.is_muted(&email)?)
}

/// Mute a sender's notifications, or let them come again.
pub fn set_sender_muted(email: String, muted: bool) -> Result<(), EngineError> {
    Ok(store()?.set_muted(&email, muted)?)
}

/// Whether a sender's new mail goes straight to Trash.
#[frb(sync)]
pub fn sender_blocked(email: String) -> Result<bool, EngineError> {
    Ok(reader()?.is_blocked(&email)?)
}

/// Block a sender (their new mail goes to Trash, with no notice), or
/// let their mail in again.
pub fn set_sender_blocked(email: String, blocked: bool) -> Result<(), EngineError> {
    Ok(store()?.set_blocked(&email, blocked)?)
}

pub fn trusted_senders() -> Result<Vec<TrustedSenderInfo>, EngineError> {
    briefs::trusted_senders()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureTemplate {
    Minimal,
    Classic,
    Monogram,
    Logo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureAccent {
    Blue,
    Black,
    Terracotta,
}

/// A signature, as the Signatures screen edits it.
#[derive(Debug, Clone)]
pub struct SignatureInfo {
    /// 0 for a new one.
    pub id: i64,
    pub account_id: i64,
    pub label: String,
    pub template: SignatureTemplate,
    pub name: String,
    pub role: String,
    pub company: String,
    pub phone: String,
    pub website: String,
    pub accent: SignatureAccent,
    /// PNG or JPEG, already shrunk with `shrink_signature_logo`.
    pub logo: Option<Vec<u8>>,
    pub for_new: bool,
    pub for_replies: bool,
}

/// Every signature, by account, oldest first.
#[frb(sync)]
pub fn signatures() -> Result<Vec<SignatureInfo>, EngineError> {
    Ok(reader()?
        .signatures()?
        .into_iter()
        .map(Into::into)
        .collect())
}

/// Stores a signature (new when its id is 0) and returns its id.
#[frb(sync)]
pub fn save_signature(signature: SignatureInfo) -> Result<i64, EngineError> {
    Ok(store()?.save_signature(&signature.to_core())?)
}

#[frb(sync)]
pub fn delete_signature(id: i64) -> Result<(), EngineError> {
    Ok(store()?.delete_signature(id)?)
}

/// A logo picked from disk, made small enough for every email.
#[frb(sync)]
pub fn shrink_signature_logo(data: Vec<u8>) -> Result<Vec<u8>, EngineError> {
    signature_info::shrink_signature_logo(data)
}

/// The lines a signature shows, name first, as the email will have them.
#[frb(sync)]
pub fn signature_lines(signature: SignatureInfo) -> Vec<String> {
    signature.to_core().lines()
}

/// The plain-text version of a signature, "-- " line included.
#[frb(sync)]
pub fn signature_text(signature: SignatureInfo) -> String {
    signature.to_core().text()
}

/// A message ready to go.
#[derive(Debug, Clone)]
pub struct OutgoingMessage {
    pub account_id: i64,
    /// One of the account's aliases to send from; None (or an address that
    /// isn't the account's) sends from the account's own.
    pub from_email: Option<String>,
    pub files: Vec<OutgoingFile>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub body: String,
    /// Message-ID being answered, for replies.
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    /// The signature to add, if any.
    pub signature_id: Option<i64>,
    /// [signature_id] was picked by hand (None: "No signature"), so a saved
    /// draft keeps it rather than going back to the account's own.
    pub signature_picked: bool,
    /// Its saved copy in Drafts, deleted once it is sent or saved again.
    pub draft: Option<MessageRef>,
    /// "Remind me if nobody replies": once sent, it comes back to the top
    /// of the inbox at this time (Unix seconds) if nobody has replied.
    pub remind_at: Option<i64>,
    /// Bold, italic and links over [body].
    pub marks: Vec<BodyMark>,
    /// Pictures inside the text, one for each U+FFFC in [body], in order.
    pub images: Vec<InlineImageData>,
    /// Goes as plain text only (`format=flowed`).
    pub plain_text: bool,
    /// Asks for a read receipt.
    pub read_receipt: bool,
    /// Marked important.
    pub high_priority: bool,
}

/// A picture inside a message being written.
#[derive(Debug, Clone)]
pub struct InlineImageData {
    pub name: String,
    pub mime: String,
    pub data: Vec<u8>,
}

/// Bold, italic or a link over the characters `start..end` of a body
/// (counted in characters, as `String.runes` counts them).
#[derive(Debug, Clone)]
pub struct BodyMark {
    pub kind: BodyMarkKind,
    pub start: u32,
    pub end: u32,
    /// A link's address; empty for the others.
    pub url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyMarkKind {
    Bold,
    Italic,
    Link,
}

#[derive(Debug, Clone)]
pub struct OutgoingFile {
    pub name: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct SentMessage {
    pub message_id: String,
    /// False when the copy is not in Sent yet (the outbox files it later).
    pub filed: bool,
    /// It waits in the outbox: the server could not be reached, or it may
    /// have gone and the person is to check.
    pub queued: bool,
}

/// Sends a message from one of the accounts and files a copy in Sent.
/// It is kept in the outbox first, so it is never lost; when the server
/// can't be reached it waits there instead.
pub async fn send_message(message: OutgoingMessage) -> Result<SentMessage, EngineError> {
    sending::send_message(message).await
}

/// Keeps a message in the outbox to send once its Undo window
/// (`undo_seconds`) has passed: from that moment it is on disk, and goes
/// even if the app closes in the window (at the next start). Returns its
/// outbox id, to take it back ([reopen_outgoing]) or to wait for it
/// ([deliver_outgoing]).
pub fn send_with_undo(message: OutgoingMessage, undo_seconds: u32) -> Result<i64, EngineError> {
    sending::send_with_undo(message, undo_seconds)
}

/// Keeps a message to send at `send_at` (Unix seconds), from this
/// device: it waits in the outbox and goes at that time, or as soon as
/// the app runs again after it, dated when it goes. Returns its outbox id.
pub fn schedule_message(message: OutgoingMessage, send_at: i64) -> Result<i64, EngineError> {
    sending::schedule_message(message, send_at)
}

/// What became of a message of the outbox ([deliver_outgoing]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryKind {
    /// The server took it.
    Sent,
    /// It waits in the outbox: the server can't be reached, or deferred it.
    Waiting,
    /// It waits in the outbox: the server refused the password.
    WrongPassword,
    /// The server refused it; it stays in the outbox with the reason.
    Refused,
    /// The connection could not be made secure (a certificate that
    /// doesn't check out); it stays in the outbox with the reason.
    Insecure,
    /// The server may have taken it; it stays in the outbox, marked so.
    MaybeSent,
    /// Not in the outbox: taken back or deleted meanwhile.
    Gone,
}

#[derive(Debug, Clone)]
pub struct Delivery {
    pub kind: DeliveryKind,
    /// With [DeliveryKind::Sent]: whether its copy is in Sent already.
    pub filed: bool,
    /// The server's words, for Refused, Insecure and MaybeSent.
    pub detail: String,
}

/// Sends one message of the outbox once its time has come (waiting for
/// it: the end of an Undo window) and says what became of it. Taken back
/// meanwhile, it doesn't go ([DeliveryKind::Gone]). Safe beside every
/// other sender: whoever claims it first sends it, and the others learn
/// what happened.
pub async fn deliver_outgoing(id: i64) -> Result<Delivery, EngineError> {
    sending::deliver_outgoing(id).await
}

/// A message waiting in the outbox.
#[derive(Debug, Clone)]
pub struct OutboxItem {
    pub id: i64,
    pub account_id: i64,
    pub to: Vec<String>,
    pub subject: String,
    pub body: String,
    pub queued_at: i64,
    /// Why the server refused it, or why it may have gone; None while it
    /// only waits.
    pub error: Option<String>,
    /// When it goes, in Unix seconds, for mail sent later.
    pub send_at: Option<i64>,
    pub state: OutboxState,
    /// Sent with Undo: [send_at] ends the Undo window.
    pub undo: bool,
    /// A Redirect: the message as it came, with nothing of its own to
    /// edit. It is never reopened ([reopen_outgoing] refuses it), only
    /// deleted ([delete_outgoing]) or tried again ([retry_outgoing]).
    pub redirect: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboxState {
    /// Waits for its time or for the server.
    Waiting,
    /// On its way now.
    Sending,
    /// The server refused it; [OutboxItem::error] says why.
    Refused,
    /// The server may have taken it: the person checks Sent.
    MaybeSent,
}

/// The outbox, oldest first: one account's, or every account's.
pub fn outbox(account_id: Option<i64>) -> Result<Vec<OutboxItem>, EngineError> {
    sending::outbox(account_id)
}

/// Takes a message back out of the outbox to edit it: it no longer goes
/// on its own. Not while it is being sent, and never a Redirect, which has
/// no body or files of its own to edit: it stays where it is.
pub fn reopen_outgoing(id: i64) -> Result<OutgoingMessage, EngineError> {
    sending::reopen_outgoing(id)
}

/// Tries the outbox of every account now, e.g. a while after a message
/// was queued, when no new mail woke the watchers.
pub fn send_outbox_now() -> Result<(), EngineError> {
    sending::send_outbox_now()
}

/// Deletes a message from the outbox without sending it. Not while it is
/// being sent.
pub fn delete_outgoing(id: i64) -> Result<(), EngineError> {
    sending::delete_outgoing(id)
}

/// Sends a message of the outbox again now: one that waits (for its
/// time or the server), or that the server refused or may have taken,
/// when the person says so. Then [deliver_outgoing] says what became of
/// it. Not while it is being sent.
pub fn retry_outgoing(id: i64) -> Result<(), EngineError> {
    sending::retry_outgoing(id)
}

/// Keeps what is being written in its account's Drafts folder, in place of
/// its earlier copy (`message.draft`), even one in another account.
/// Returns where the new copy is. Offline, the draft waits on this device
/// and goes up at the next sync; the copy returned then has no mailbox.
pub async fn save_draft(message: OutgoingMessage) -> Result<MessageRef, EngineError> {
    drafting::save_draft(message).await
}

/// Deletes a saved copy of a draft for good, without Trash.
/// Throws a draft away for good, as "Discard" says, rather than to Trash:
/// an autosaved copy nobody finished is no mail to keep.
pub async fn discard_draft(draft: MessageRef) -> Result<(), EngineError> {
    drafting::discard_draft(draft).await
}

/// A saved draft, to go on writing it.
pub async fn open_draft(draft: MessageRef) -> Result<OutgoingMessage, EngineError> {
    drafting::open_draft(draft).await
}

/// Hides a message from the lists while its action can be undone, or
/// shows it again after Undo. Not on the thread that draws: a sync writing
/// a batch holds the database for a moment.
pub fn set_message_hidden(
    account_id: i64,
    mailbox: String,
    uid: u32,
    hidden: bool,
) -> Result<(), EngineError> {
    Ok(store()?.set_hidden(AccountId(account_id), &mailbox, uid, hidden)?)
}

/// One message, as the store names it.
#[derive(Debug, Clone)]
pub struct MessageRef {
    pub account_id: i64,
    pub mailbox: String,
    pub uid: u32,
}

/// Marks messages read or unread on this device. Call
/// [`push_messages_seen`] next to tell their servers. Off the app's
/// thread: opening an email never waits for a sync writing.
pub fn set_messages_seen(messages: Vec<MessageRef>, seen: bool) -> Result<(), EngineError> {
    message_actions::set_messages_seen(messages, seen)
}

/// Tells the servers which messages were marked read or unread. The
/// change is queued first, so a sync whose flags were read before it
/// reached the server doesn't put the old state back meanwhile; it leaves
/// the queue once the server has it. When a server can't be reached the
/// change waits and goes out once it can; on any other failure they go
/// back to how they were here, and this fails.
pub async fn push_messages_seen(messages: Vec<MessageRef>, seen: bool) -> Result<(), EngineError> {
    message_actions::push_messages_seen(messages, seen).await
}

/// Where a message goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageAction {
    Archive,
    Delete,
    /// Report spam: to the account's spam folder, which is never made.
    Junk,
    /// Not spam: from the spam folder back to the inbox.
    NotJunk,
}

/// Moves messages to Archive, Trash or spam on their servers, one command per
/// folder. When a server can't be reached the move waits, the messages
/// stay hidden, and it goes out once it can; on any other failure the
/// messages of that account are shown again.
pub async fn apply_message_action(
    messages: Vec<MessageRef>,
    action: MessageAction,
) -> Result<(), EngineError> {
    message_actions::apply_message_action(messages, action).await
}

/// The account's spam folder, by its server name, once a sync found one:
/// Report spam is offered only then.
#[frb(sync)]
pub fn junk_mailbox(account_id: i64) -> Result<Option<String>, EngineError> {
    Ok(reader()?.junk_mailbox(AccountId(account_id))?)
}

/// One of an account's own folders, in tree order.
#[derive(Debug, Clone)]
pub struct AccountFolderInfo {
    /// What the server calls it: pass it back to open or move to it.
    pub mailbox: String,
    pub name: String,
    pub depth: u32,
    /// False for a folder that only holds other folders.
    pub selectable: bool,
    pub unread: u32,
    /// How many emails it holds on the server.
    pub total: u32,
    /// Subscribed: shown in the lists; the others show on demand.
    pub subscribed: bool,
}

/// An account's own folders (not Inbox, Sent, Archive, Drafts, Trash or
/// spam), as last seen on its server.
pub fn account_folders(account_id: i64) -> Result<Vec<AccountFolderInfo>, EngineError> {
    account_folders::account_folders(account_id)
}

/// Keeps the order the person dragged some sibling folders into, first
/// to last; every list of the account's folders follows it.
pub fn set_folder_order(account_id: i64, mailboxes: Vec<String>) -> Result<(), EngineError> {
    store()?.set_folder_order(AccountId(account_id), &mailboxes)?;
    Ok(())
}

/// Makes a folder of the account's own, at the top of its list, on the
/// server. Returns its server name.
pub async fn create_folder(account_id: i64, name: String) -> Result<String, EngineError> {
    account_folders::create_folder(account_id, name).await
}

/// Asks the server for the account's folders now, without downloading
/// messages, and keeps them for [`account_folders`]: "Move to…" calls it
/// when it opens, so a folder made elsewhere a moment ago is there
/// without waiting for the next look (every few minutes).
pub async fn refresh_account_folders(account_id: i64) -> Result<(), EngineError> {
    account_folders::refresh_account_folders(account_id).await
}

/// How many conversations one of an account's folders lists here.
pub fn mailbox_count(account_id: i64, mailbox: String) -> Result<u32, EngineError> {
    let store = store()?;
    let view = filter(&store, None, false);
    Ok(store.mailbox_count(AccountId(account_id), &mailbox, view)?)
}

/// Rows `offset..offset+limit` of one of an account's folders, newest
/// first, one per conversation.
pub fn mailbox_page(
    account_id: i64,
    mailbox: String,
    offset: u32,
    limit: u32,
) -> Result<Vec<InboxRow>, EngineError> {
    account_folders::mailbox_page(account_id, mailbox, offset, limit)
}

/// Conversations per period in one of an account's folders, like
/// [`folder_counts_between`].
pub fn mailbox_counts_between(
    account_id: i64,
    mailbox: String,
    edges: Vec<i64>,
) -> Result<Vec<u32>, EngineError> {
    account_folders::mailbox_counts_between(account_id, mailbox, edges)
}

/// Brings one of an account's folders up to date, the newest
/// [`imap::ROUND`] messages at a time. Returns how many are left; call
/// again while it is more than 0.
pub async fn sync_mailbox_now(account_id: i64, mailbox: String) -> Result<u32, EngineError> {
    account_folders::sync_mailbox_now(account_id, mailbox).await
}

/// Delivers waiting outbox mail and syncs INBOX for one account, returning
/// any new-mail notices. Used by iOS `BGAppRefreshTask` so newly arrived
/// messages are handed to notifications and outbox delivery is awaited
/// before the OS suspends the process.
pub async fn background_check_account(account_id: i64) -> Result<Vec<MailNotice>, EngineError> {
    crate::background::check_account(account_id).await
}

/// Moves messages of one account to one of its own folders. When the
/// server can't be reached the move waits, the messages stay hidden, and
/// it goes out once it can; on any other failure they are shown again.
pub async fn move_messages_to(
    messages: Vec<MessageRef>,
    target: String,
) -> Result<(), EngineError> {
    message_actions::move_messages_to(messages, target).await
}

/// A snoozed message, and when it comes back (Unix seconds; None when
/// no device of the person's knows, e.g. snoozed in another app).
pub struct SnoozedRow {
    pub row: InboxRow,
    pub until: Option<i64>,
}

/// Rows `offset..offset+limit` of Snoozed: snoozed mail of every account
/// (or one), the soonest back first.
pub fn snoozed_page(
    account: Option<i64>,
    offset: u32,
    limit: u32,
) -> Result<Vec<SnoozedRow>, EngineError> {
    waiting_mail::snoozed_page(account, offset, limit)
}

/// How many rows of [snoozed_page] come back before each of `edges` (Unix
/// seconds, ascending) but not before the one ahead of it, then how many
/// come back later or when nobody knows: all of them, without edges.
pub fn snoozed_counts(account: Option<i64>, edges: Vec<i64>) -> Result<Vec<u32>, EngineError> {
    waiting_mail::snoozed_counts(account, edges)
}

/// Sent mail nobody has answered yet, and who it waits on.
pub struct WaitingRow {
    pub row: InboxRow,
    /// The people it went to, by address (not yourself, lists or
    /// machines): who Write again goes to.
    pub to: Vec<String>,
    /// "Remind me if nobody replies": when it comes back to the top of
    /// the inbox (Unix seconds), if it still waits then.
    pub remind_at: Option<i64>,
}

/// Rows `offset..offset+limit` of Waiting: mail you sent to people in the
/// last 30 days that nobody has answered yet, newest first, of every
/// account (or one).
pub fn waiting_page(
    account: Option<i64>,
    offset: u32,
    limit: u32,
) -> Result<Vec<WaitingRow>, EngineError> {
    waiting_mail::waiting_page(account, offset, limit)
}

/// How many rows Waiting has.
pub struct WaitingCount {
    pub all: u32,
    /// Of those, sent before the time asked about.
    pub long: u32,
}

/// How many rows [waiting_page] goes through, and how many of them were
/// sent before `long_before` (Unix seconds).
pub fn waiting_count(account: Option<i64>, long_before: i64) -> Result<WaitingCount, EngineError> {
    waiting_mail::waiting_count(account, long_before)
}

/// Mail of Waiting whose reminder has come: back at the top of the inbox,
/// the latest back first, of every account (or one).
pub fn reminded(account: Option<i64>) -> Result<Vec<WaitingRow>, EngineError> {
    waiting_mail::reminded(account)
}

/// "Remind me if nobody replies" for sent mail: back at the top of the
/// inbox at `at` (Unix seconds) if nobody has replied by then; None
/// ("Don't remind me") forgets it. Kept on this device.
pub fn remind_me(message: MessageRef, at: Option<i64>) -> Result<(), EngineError> {
    waiting_mail::remind_me(message, at)
}

/// Leaves sent mail out of Waiting; it stays in Sent.
pub fn stop_waiting(message: MessageRef) -> Result<(), EngineError> {
    waiting_mail::stop_waiting(message)
}

/// Snoozes messages until `until` (Unix seconds): they leave the list at
/// once, wait in the account's Snoozed folder and come back to the inbox,
/// unread, at that time. When the server can't be reached the move waits
/// and goes out once it can; on any other failure they are shown again.
/// With `unless_reply` ("If nobody replies") they also come back as soon
/// as someone else writes in their thread.
pub async fn snooze_messages(
    messages: Vec<MessageRef>,
    until: i64,
    unless_reply: bool,
) -> Result<(), EngineError> {
    waiting_mail::snooze_messages(messages, until, unless_reply).await
}

/// Brings snoozed messages back to the inbox now, unread.
pub async fn wake_messages(messages: Vec<MessageRef>) -> Result<(), EngineError> {
    waiting_mail::wake_messages(messages).await
}

/// A message found by a search.
pub struct SearchHit {
    pub row: InboxRow,
    /// Where the body matched, each match between U+0002 and U+0003; empty
    /// when the body didn't match.
    pub snippet: String,
    /// Whether it came with files.
    pub files: bool,
}

/// Someone who wrote to the person.
pub struct Contact {
    pub name: String,
    pub email: String,
    /// How many of their messages are on this device.
    pub messages: u32,
}

pub struct SearchResult {
    /// How many messages match in all; `hits` holds the newest of them.
    pub total: u32,
    pub hits: Vec<SearchHit>,
    /// Senders matching the words, most frequent first.
    pub people: Vec<Contact>,
    /// The files of the newest messages found.
    pub files: Vec<AttachedFile>,
    /// How many messages the search looked through.
    pub searched: u32,
    pub millis: u32,
}

/// Searches every message on this device. `query` is what the person
/// typed, operators included (`from:`, `account:`, `is:unread`, `after:`,
/// `before:`, `has:attachment`, `in:vault`, `in:newsletter`,
/// `from:people`).
pub fn search(query: String, limit: u32) -> Result<SearchResult, EngineError> {
    search_results::search(query, limit)
}

/// Someone who writes often, for "Frequent contacts".
pub struct FrequentContact {
    pub name: String,
    pub email: String,
    /// The account their newest message came to, for its dot.
    pub account_id: i64,
}

/// What an empty search shows (`SearchEmpty`).
pub struct SearchStart {
    /// The people who wrote most in the last six months.
    pub frequent: Vec<FrequentContact>,
    /// What was searched lately, newest first.
    pub recent: Vec<String>,
    /// How many messages search looks through on this device.
    pub indexed: u32,
}

/// The start of an empty search: frequent contacts, recent searches and
/// how much is indexed.
pub fn search_start() -> Result<SearchStart, EngineError> {
    search_results::search_start()
}

/// Someone suggested while an address is typed in compose.
pub struct RecipientSuggestion {
    pub name: String,
    pub email: String,
    /// Written to ("Wrote to"), or only wrote ("Wrote to you").
    pub written_to: bool,
    /// In one of the account's address books ("Contact").
    pub from_contacts: bool,
    /// The address book's label for the address ("work", "home"), or
    /// empty.
    pub label: String,
}

/// The people to suggest while an address is typed in compose: first those
/// written to, then the address books' contacts, then those who wrote.
pub fn suggest_recipients(
    typed: String,
    limit: u32,
) -> Result<Vec<RecipientSuggestion>, EngineError> {
    search_results::suggest_recipients(typed, limit)
}

/// Keeps a search among the recent ones, or with `forget` removes it.
pub fn note_search(query: String, forget: bool) -> Result<(), EngineError> {
    Ok(store()?.note_search(&query, forget)?)
}

/// Forgets every recent search.
pub fn clear_searches() -> Result<(), EngineError> {
    Ok(store()?.clear_searches()?)
}

/// A newsletter in the Newsletters list.
#[derive(Debug, Clone)]
pub struct NewsletterRow {
    pub row: InboxRow,
    /// Minutes to read it; 0 until its body is known.
    pub minutes: u32,
}

/// Rows `offset..offset+limit` of Newsletters, newest first. [account]
/// keeps one account's, all when None.
pub fn newsletters_page(
    account: Option<i64>,
    offset: u32,
    limit: u32,
) -> Result<Vec<NewsletterRow>, EngineError> {
    newsletter_list::newsletters_page(account, offset, limit)
}

/// The address of a newsletter issue's cover: its first photo, when the
/// sender's images may load (trusted, or remote images not blocked) and
/// its body is already here. Nothing is fetched to find it.
pub async fn newsletter_cover(
    account_id: i64,
    mailbox: String,
    uid: u32,
) -> Result<Option<String>, EngineError> {
    newsletter_list::newsletter_cover(account_id, mailbox, uid).await
}

/// How a newsletter can be left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsubscribeKind {
    /// Its headers give no way.
    None,
    /// One request, nothing to open.
    OneClick,
    /// A message to the list's address.
    Mail,
    /// A page of the sender's, in the browser.
    Page,
}

#[derive(Debug, Clone)]
pub struct Unsubscribe {
    pub kind: UnsubscribeKind,
    /// The page, or the address the message goes to.
    pub address: String,
    /// For [UnsubscribeKind::Mail]: the subject and text of the message
    /// the list's header asks for, shown before it is sent from the
    /// person's account.
    pub subject: String,
    pub body: String,
}

/// How the list a message came from can be left.
pub fn unsubscribe_info(
    account_id: i64,
    mailbox: String,
    uid: u32,
) -> Result<Unsubscribe, EngineError> {
    newsletter_list::unsubscribe_info(account_id, mailbox, uid)
}

/// Leaves the list a message came from, with one request or a message
/// to its address (the one [unsubscribe_info] showed). A page to open is
/// the app's to open.
pub async fn unsubscribe(account_id: i64, mailbox: String, uid: u32) -> Result<(), EngineError> {
    newsletter_list::unsubscribe(account_id, mailbox, uid).await
}

/// Whether replies to an address go unread (no-reply, bounces): the
/// reader warns before a quick reply. Role addresses like `info@` don't.
#[frb(sync)]
pub fn no_reply_address(email: String) -> bool {
    piuma_core::automation::no_reply_address(&email)
}

/// Whether a message's sender counts as a person: People, not
/// Notifications.
#[frb(sync)]
pub fn message_by_person(account_id: i64, mailbox: String, uid: u32) -> Result<bool, EngineError> {
    Ok(reader()?.by_person(AccountId(account_id), &mailbox, uid)?)
}

/// Puts a sender's inbox mail in People ([people] true) or Notifications
/// from now on, what is there already included; None lets its headers
/// decide again.
pub fn set_sender_side(email: String, people: Option<bool>) -> Result<(), EngineError> {
    Ok(store()?.set_sender_side(&email, people)?)
}

/// Where a sender's inbox mail goes from now on, what is there already
/// included: [MailFolder::Inbox] or [MailFolder::Newsletters].
pub fn set_sender_zone(email: String, folder: MailFolder) -> Result<(), EngineError> {
    Ok(store()?.set_sender_zone(&email, folder.into())?)
}

/// What a Vault card is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultKind {
    Shipment,
    Bill,
    Flight,
    /// A table, a room, a ticket: a place on a day.
    Booking,
    /// Something you sold: to ship, on its way to the buyer, paid out.
    Sale,
    /// A date that costs you if missed: a renewal, an expiry, a fine.
    Deadline,
    /// A gift card or a voucher, with its code.
    Voucher,
    /// A payslip, a statement, a tax form: a file to keep.
    Document,
}

/// How far a parcel has come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParcelStage {
    Ordered,
    Shipped,
    Transit,
    Delivered,
}

/// A card in the Vault, read on the device from the email it opens.
/// Only the fields of its kind are filled in.
#[derive(Debug, Clone)]
pub struct VaultCard {
    pub row: InboxRow,
    pub kind: VaultKind,
    /// What joins the emails about one thing; what Mark as paid keeps.
    pub key: String,
    /// The item, the bill, the place.
    pub title: String,
    /// The shop, the company billing, the airline.
    pub merchant: String,
    /// The merchant's VAT number, empty when unknown.
    pub vat_number: String,
    /// The day it arrives, is due, leaves or is booked for, "YYYY-MM-DD";
    /// empty when the email doesn't say.
    pub day: String,
    /// "HH:MM" on that day, or empty.
    pub time: String,
    pub carrier: String,
    pub tracking: String,
    pub stage: ParcelStage,
    pub last_scan: String,
    /// The carrier's page for the parcel, or empty: open it only when
    /// the person asks.
    pub track_url: String,
    /// In cents.
    pub amount: Option<i64>,
    /// ISO 4217, like "EUR".
    pub currency: String,
    pub paid: bool,
    pub number: String,
    pub origin: String,
    pub origin_city: String,
    pub destination: String,
    pub destination_city: String,
    pub arrives: String,
    pub seat: String,
    /// A train's coach, "4".
    pub coach: String,
    pub code: String,
    pub party: u32,
    /// A booking's "confirmed", "pending" or "cancelled"; a bill's
    /// "failed", "refund", "in", "renews" or "ending"; a parcel's
    /// "pickup"; a document's "payslip", "statement", "tax" or "contract".
    pub status: String,
    pub address: String,
    /// "train", "ferry", "bus", "stay", "parking", "car", "event",
    /// "table", or empty.
    pub travel: String,
    /// The day something ends, "YYYY-MM-DD": a check-out, a parking's or
    /// a car's return (its time in `arrives`), a pick-up point's last day,
    /// a plan's renewal or end, a voucher's expiry. Empty when none.
    pub until: String,
    /// "week", "month" or "year" for a plan; empty otherwise.
    pub period: String,
    /// The days a shop gives to send things back, 0 when unknown.
    pub return_days: u32,
    /// The day of the first email about it, "YYYY-MM-DD".
    pub first: String,
    /// The bill's PDF or the boarding pass, to fetch with [save_attachment].
    pub file: Option<u32>,
    pub file_name: String,
}

/// The Vault's cards, newest email first. [account] keeps one account's,
/// all when None.
pub fn vault_cards(account: Option<i64>) -> Result<Vec<VaultCard>, EngineError> {
    vault_board::vault_cards(account)
}

/// Marks a bill paid, or not, by its card's key.
pub fn set_vault_paid(key: String, paid: bool) -> Result<(), EngineError> {
    Ok(store()?.set_paid(&key, paid, now_secs())?)
}

/// A file received with a message, for the Attachments board.
#[derive(Debug, Clone)]
pub struct AttachedFile {
    /// The message it came with, and the list that message is in.
    pub row: InboxRow,
    /// Where it is in the message, to fetch it with [save_attachment].
    pub part_id: u32,
    pub name: String,
    pub mime: String,
    pub size: u64,
    /// Why it deserves a word before it opens, from its name.
    pub risk: Option<FileRisk>,
}

/// The files received, newest first. [account] keeps one account's, all
/// when None.
pub fn attached_files(account: Option<i64>) -> Result<Vec<AttachedFile>, EngineError> {
    vault_board::attached_files(account)
}

/// The files one address sent, newest first: a sender card's Attachments.
pub fn sender_files(email: String) -> Result<Vec<AttachedFile>, EngineError> {
    vault_board::sender_files(email)
}

/// An address a sender writes from, for their card's Addresses.
pub struct SenderAddressRow {
    pub email: String,
    /// The account most of its emails arrived in.
    pub account_id: i64,
    pub emails: u32,
    /// A server vouched for it, and verified sender is on.
    pub verified: bool,
}

/// The addresses a sender writes from, most emails first.
pub fn sender_addresses(email: String) -> Result<Vec<SenderAddressRow>, EngineError> {
    briefs::sender_addresses(email)
}

/// A small JPEG preview of an attached file for the Attachments board (a
/// picture, a PDF's first page, an office document's own preview),
/// fetched from the server the first time and kept. None for other files.
pub async fn attachment_thumb(
    account_id: i64,
    mailbox: String,
    uid: u32,
    part_id: u32,
) -> Result<Option<Vec<u8>>, EngineError> {
    vault_board::attachment_thumb(account_id, mailbox, uid, part_id).await
}

/// What an invite's calendar asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InviteMethod {
    /// An invite, or a change to one: it can be answered.
    Request,
    /// The event is off.
    Cancel,
    /// Someone answered an invite you sent.
    Reply,
    /// An event to look at, with nothing to answer.
    Publish,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InviteAnswer {
    Accepted,
    Tentative,
    Declined,
}

#[derive(Debug, Clone)]
pub struct InvitePerson {
    pub name: String,
    pub email: String,
    pub answer: Option<InviteAnswer>,
}

/// A calendar invite, as the card in the reader shows it.
#[derive(Debug, Clone)]
pub struct InviteInfo {
    pub method: InviteMethod,
    /// The event's UID, the same in your calendar once accepted.
    pub uid: String,
    pub summary: String,
    pub location: String,
    /// Unix seconds. With `floating`, the wall-clock time where the
    /// person is, written as if it were UTC.
    pub start: i64,
    pub end: i64,
    pub all_day: bool,
    pub floating: bool,
    /// It happens more than once; the card shows the first time.
    pub repeats: bool,
    /// Raw RRULE string when present, for "Add to Google Calendar" links.
    pub rrule: Option<String>,
    pub organizer: Option<InvitePerson>,
    pub attendees: Vec<InvitePerson>,
    /// How you answered: here, or as the invite says.
    pub answer: Option<InviteAnswer>,
    /// You sent it: there is nothing to answer.
    pub yours: bool,
}

/// Answers the invite a message carries: the organizer gets the reply
/// their calendar reads, with `subject` and `text` for people, and the
/// answer is kept here. Offline, it waits in the outbox.
pub async fn answer_invite(
    account_id: i64,
    mailbox: String,
    uid: u32,
    answer: InviteAnswer,
    subject: String,
    text: String,
) -> Result<InviteSent, EngineError> {
    invitations::answer_invite(account_id, mailbox, uid, answer, subject, text).await
}

/// What answering an invite did.
#[derive(Debug, Clone)]
pub struct InviteSent {
    /// The reply waits in the outbox, to go once the connection is back.
    pub queued: bool,
    /// The calendar the event was put in, if any.
    pub added_to: Option<String>,
}
