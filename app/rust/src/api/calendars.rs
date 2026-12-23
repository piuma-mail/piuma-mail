//! Connected calendars, for Settings › Calendars and the invite card:
//! CalDAV accounts and .ics feeds, which calendars count for
//! availability, and where accepted invites go.

use flutter_rust_bridge::frb;
use piuma_core::calendar::{self, CalDav, CalendarError};
use piuma_core::store::{CalendarRow, CalendarSource};
use piuma_core::{dates, invite, AccountId, AccountKind};

use super::engine::{now_secs, reader, store, EngineError, ErrorKind};
use crate::credentials;

/// How long events read from a server are trusted before reading again.
const FRESH: i64 = 15 * 60;
/// How far back and ahead events are kept for CalDAV and .ics feeds.
const BEHIND: i64 = 86_400;
const AHEAD: i64 = 90 * 86_400;
const FEED_AHEAD: i64 = 365 * 86_400;
/// A feed that doesn't say how often to read it is read daily, and none
/// more often than FRESH or less often than weekly.
const FEED_DEFAULT: i64 = 86_400;
const FEED_LONGEST: i64 = 7 * 86_400;

const DEFAULT: &str = "calendars.default";
const CONFLICTS: &str = "calendars.conflicts";
const FIND_DATES: &str = "calendars.find_dates";
/// Bumped when `.ics` feed expansion rules change so pre-upgrade feeds with
/// long refresh intervals re-expand promptly instead of waiting up to a week.
/// Tracked per source ID so one unreachable feed never forces healthy feeds
/// to re-download on every check.
const RRULE_VERSION: &str = "1";
/// How long an event made from a day in a message lasts.
const FOUND_LENGTH: i64 = 3600;

fn rrule_version_key(source_id: i64) -> String {
    format!("calendars.rrule_version.{source_id}")
}

fn cal_uncertain_key(cal_id: i64) -> String {
    format!("calendars.uncertain.cal.{cal_id}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarKind {
    CalDav,
    Ics,
}

/// Why the last read of a source failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarProblem {
    /// The server refused the sign-in, or its password can't be read.
    SignIn,
    /// A calendar is on a server the sign-in is not trusted with: it is
    /// not read.
    Untrusted,
    /// The server can't be reached, or answered with an error.
    Unreachable,
    Other,
}

#[derive(Debug, Clone)]
pub struct CalendarInfo {
    pub id: i64,
    pub name: String,
    /// "#RRGGBB", when the server keeps one.
    pub color: Option<String>,
    pub read_only: bool,
    /// Its events count when telling whether you are free.
    pub availability: bool,
}

#[derive(Debug, Clone)]
pub struct CalendarSourceInfo {
    pub id: i64,
    pub kind: CalendarKind,
    pub name: String,
    /// The user name, or the feed's address.
    pub detail: String,
    /// The email account it shares a password with.
    pub account_id: Option<i64>,
    pub calendars: Vec<CalendarInfo>,
    /// For a feed, how often it is read again, in seconds.
    pub updates_every: Option<i64>,
    /// The server's host, as "caldav.example.com".
    pub server: String,
    /// Why the last read failed; None after one that worked. What was
    /// read before stays.
    pub problem: Option<CalendarProblem>,
}

/// An email account whose provider offers a calendar too.
#[derive(Debug, Clone)]
pub struct CalendarSuggestion {
    pub account_id: i64,
    pub email: String,
}

#[derive(Debug, Clone)]
pub struct CalendarPrefs {
    /// Where accepted invites go; None when no calendar takes events.
    pub default_calendar: Option<i64>,
    /// Invites show when you are already busy.
    pub check_conflicts: bool,
    /// Days with a time in a message's words are offered for a calendar.
    pub find_dates: bool,
}

/// A day with a time in a message's words, offered for a calendar.
#[derive(Debug, Clone)]
pub struct FoundDateInfo {
    /// The block it is in, and where in the block's text, in UTF-16 units.
    pub block: u32,
    pub start: u32,
    pub end: u32,
    /// The wall-clock time it names, written as if it were UTC.
    pub at: i64,
    /// The event's uid, to add it with [add_found_date].
    pub uid: String,
    /// The calendar it went to, once added.
    pub added_to: Option<String>,
}

/// An event that makes you busy. With `floating` the times are the
/// wall-clock time where you are, written as if they were UTC.
#[derive(Debug, Clone)]
pub struct BusyInfo {
    pub uid: String,
    pub summary: String,
    pub start: i64,
    pub end: i64,
    pub all_day: bool,
    pub floating: bool,
    pub calendar: String,
    pub color: Option<String>,
}

/// Availability result for a queried time window.
#[derive(Debug, Clone)]
pub struct BusyResult {
    pub events: Vec<BusyInfo>,
    /// True when any availability-enabled source failed to load/refresh,
    /// failed a live far-future fetch, or contained an unexpandable recurrence
    /// rule so the UI must not claim "Free · no conflicts".
    pub uncertain: bool,
}

impl From<CalendarError> for EngineError {
    fn from(e: CalendarError) -> Self {
        let kind = match &e {
            CalendarError::WrongPassword => ErrorKind::WrongPassword,
            CalendarError::Certificate(r) => return super::engine::certificate_error(r),
            CalendarError::Untrusted(_) => ErrorKind::Untrusted,
            CalendarError::NotFound(_)
            | CalendarError::Connect { .. }
            | CalendarError::Status { .. } => ErrorKind::Unreachable,
            _ => ErrorKind::Other,
        };
        EngineError::new(kind, e.to_string())
    }
}

/// What a failed read is kept as, in the source's `error`.
fn problem_code(e: &EngineError) -> &'static str {
    match e.kind {
        ErrorKind::WrongPassword | ErrorKind::Keychain | ErrorKind::NoKeyring => "sign-in",
        ErrorKind::Untrusted => "untrusted",
        ErrorKind::Unreachable | ErrorKind::Certificate => "unreachable",
        _ => "other",
    }
}

/// Other too for what versions before kept: the error's own words.
fn problem_of(code: &str) -> CalendarProblem {
    match code {
        "sign-in" => CalendarProblem::SignIn,
        "untrusted" => CalendarProblem::Untrusted,
        "unreachable" => CalendarProblem::Unreachable,
        _ => CalendarProblem::Other,
    }
}

fn info(source: &CalendarSource, calendars: &[CalendarRow]) -> CalendarSourceInfo {
    CalendarSourceInfo {
        id: source.id,
        kind: if source.kind == "ics" {
            CalendarKind::Ics
        } else {
            CalendarKind::CalDav
        },
        name: source.name.clone(),
        detail: if source.kind == "ics" {
            source.url.clone()
        } else {
            source.username.clone()
        },
        account_id: source.account.map(|a| a.0),
        updates_every: (source.kind == "ics").then(|| fresh_for(source)),
        server: calendar::host(&source.url).unwrap_or_default(),
        problem: source.error.as_deref().map(problem_of),
        calendars: calendars
            .iter()
            .filter(|c| c.source == source.id)
            .map(|c| CalendarInfo {
                id: c.id,
                name: c.name.clone(),
                color: c.color.clone(),
                read_only: c.read_only,
                availability: c.availability,
            })
            .collect(),
    }
}

/// Every connected calendar, by where it comes from.
#[frb(sync)]
pub fn calendar_sources() -> Result<Vec<CalendarSourceInfo>, EngineError> {
    let store = reader()?;
    let calendars = store.calendars()?;
    Ok(store
        .calendar_sources()?
        .iter()
        .map(|s| info(s, &calendars))
        .collect())
}

/// Email accounts whose provider has a calendar with the same password,
/// not connected yet.
#[frb(sync)]
pub fn calendar_suggestions() -> Result<Vec<CalendarSuggestion>, EngineError> {
    let store = reader()?;
    let linked: Vec<AccountId> = store
        .calendar_sources()?
        .iter()
        .filter_map(|s| s.account)
        .collect();
    Ok(store
        .accounts()?
        .into_iter()
        .filter(|a| calendar::offers_calendar(&a.email) && !linked.contains(&a.id))
        .map(|a| CalendarSuggestion {
            account_id: a.id.0,
            email: a.email,
        })
        .collect())
}

/// A short name for a CalDAV server: the provider's, else its host.
fn server_name(home: &str, address: &str) -> String {
    let host = calendar::host(home).unwrap_or_default();
    if host.ends_with("icloud.com") {
        "iCloud".into()
    } else if host.ends_with("fastmail.com") {
        "Fastmail".into()
    } else if address.contains('@') && !address.contains("://") {
        address.trim().to_owned()
    } else {
        host
    }
}

/// Connects a CalDAV account: an email address or a server address, the
/// user name (empty: the email address) and the password, which goes in
/// the system keychain.
pub async fn connect_caldav(
    address: String,
    username: String,
    password: String,
) -> Result<CalendarSourceInfo, EngineError> {
    let username = if username.trim().is_empty() {
        address.trim().to_owned()
    } else {
        username.trim().to_owned()
    };
    let found = CalDav::new(&username, &password)?
        .discover(&address, None)
        .await?;
    let name = server_name(&found.home, &address);
    let id = store()?.add_calendar_source("caldav", &name, &found.home, &username, None)?;
    if let Err(e) = credentials::save_key(&credentials::calendar_key(id), &password) {
        store()?.delete_calendar_source(id)?;
        return Err(e);
    }
    finish(id, &found).await
}

/// Connects the calendar of an email account, with its password.
pub async fn connect_account_calendar(account_id: i64) -> Result<CalendarSourceInfo, EngineError> {
    let (account, login) = super::engine::signed_in(AccountId(account_id))?;
    // CalDAV takes a password; an account signed in with OAuth has none.
    let password = login
        .password_text()
        .ok_or_else(|| EngineError::new(ErrorKind::WrongPassword, "signed in with OAuth"))?;
    let found = CalDav::with_pins(&account.email, password, &login.pins)?
        .discover(&account.email, mail_host(&account.kind).as_deref())
        .await?;
    let name = server_name(&found.home, &account.email);
    let id = store()?.add_calendar_source(
        "caldav",
        &name,
        &found.home,
        &account.email,
        Some(account.id),
    )?;
    finish(id, &found).await
}

/// The account's mail server, where its calendar may be too.
fn mail_host(kind: &AccountKind) -> Option<String> {
    match kind {
        AccountKind::Imap { imap, .. } => Some(imap.host.clone()),
        AccountKind::Jmap { session_url, .. } => calendar::host(session_url),
    }
}

/// Subscribes to an .ics feed, read-only.
pub async fn subscribe_calendar(url: String) -> Result<CalendarSourceInfo, EngineError> {
    let url = calendar::feed_url(&url);
    let now = now_secs();
    let calendar::ExpandedFeed {
        name,
        occurrences,
        uncertain,
        refresh,
    } = calendar::feed_in(&url, now - BEHIND, now + FEED_AHEAD).await?;
    let name = name
        .or_else(|| calendar::host(&url))
        .unwrap_or_else(|| url.clone());
    let id = {
        let mut store = store()?;
        let id = store.add_calendar_source("ics", &name, &url, "", None)?;
        store.set_calendars(
            id,
            &[calendar::RemoteCalendar {
                url: url.clone(),
                name: name.clone(),
                color: None,
                read_only: true,
            }],
        )?;
        // A feed is mostly holidays and the like: it doesn't make you
        // busy unless you say so.
        for c in store.calendars()?.iter().filter(|c| c.source == id) {
            store.set_calendar_availability(c.id, false)?;
            store.set_calendar_occurrences(c.id, &occurrences)?;
            store.set_setting(&cal_uncertain_key(c.id), if uncertain { "1" } else { "" })?;
        }
        store.set_calendar_synced(id, now_secs())?;
        store.set_calendar_refresh(id, refresh)?;
        store.set_setting(&rrule_version_key(id), RRULE_VERSION)?;
        id
    };
    source_info(id)
}

async fn finish(id: i64, found: &calendar::Found) -> Result<CalendarSourceInfo, EngineError> {
    {
        let mut store = store()?;
        store.set_calendar_trust(id, &found.trust)?;
        store.set_calendars(id, &found.calendars)?;
    }
    // The events come now, so availability is right away; a failure here
    // leaves the calendars connected, to read again later, and is kept
    // on the source (see [refresh_source]).
    if refresh_source(id).await.is_ok() {
        // Calendars discovery left out as not trusted: said, not
        // silently dropped.
        if let Some(url) = found.untrusted.first() {
            record_refresh(id, Some(&CalendarError::Untrusted(url.clone()).into()));
        }
    }
    source_info(id)
}

fn source_info(id: i64) -> Result<CalendarSourceInfo, EngineError> {
    calendar_sources()?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "no such calendar"))
}

/// Disconnects a source: its calendars and events are forgotten here,
/// and stay on their server.
pub fn disconnect_calendar(source_id: i64) -> Result<(), EngineError> {
    disconnect(source_id, credentials::forget_key)
}

fn disconnect(source_id: i64, forget_key: impl FnOnce(&str)) -> Result<(), EngineError> {
    store()?.delete_calendar_source(source_id)?;
    // The keychain can take long to answer, or ask the person: the store is
    // not held meanwhile (the guard above went with its statement).
    forget_key(&credentials::calendar_key(source_id));
    let store = store()?;
    if let Some(default) = default_calendar(&store)? {
        if !store.calendars()?.iter().any(|c| c.id == default) {
            store.set_setting(DEFAULT, "")?;
        }
    }
    Ok(())
}

pub fn set_calendar_availability(calendar_id: i64, on: bool) -> Result<(), EngineError> {
    store()?.set_calendar_availability(calendar_id, on)?;
    Ok(())
}

fn default_calendar(store: &piuma_core::Store) -> Result<Option<i64>, EngineError> {
    let calendars = store.calendars()?;
    let chosen = store
        .setting(DEFAULT)?
        .and_then(|v| v.parse::<i64>().ok())
        .filter(|id| calendars.iter().any(|c| c.id == *id && !c.read_only));
    Ok(chosen.or_else(|| calendars.iter().find(|c| !c.read_only).map(|c| c.id)))
}

#[frb(sync)]
pub fn calendar_prefs() -> Result<CalendarPrefs, EngineError> {
    let store = reader()?;
    Ok(CalendarPrefs {
        default_calendar: default_calendar(&store)?,
        check_conflicts: store.setting(CONFLICTS)?.as_deref() != Some("0"),
        find_dates: store.setting(FIND_DATES)?.as_deref() != Some("0"),
    })
}

pub fn set_find_dates(on: bool) -> Result<(), EngineError> {
    store()?.set_setting(FIND_DATES, if on { "1" } else { "0" })?;
    Ok(())
}

pub fn set_default_calendar(calendar_id: i64) -> Result<(), EngineError> {
    store()?.set_setting(DEFAULT, &calendar_id.to_string())?;
    Ok(())
}

pub fn set_check_conflicts(on: bool) -> Result<(), EngineError> {
    store()?.set_setting(CONFLICTS, if on { "1" } else { "0" })?;
    Ok(())
}

/// Android only, where the app keeps passwords in the Android Keystore:
/// hands a calendar's password over at start.
#[frb(sync)]
pub fn remember_calendar_password(source_id: i64, password: String) {
    #[cfg(target_os = "android")]
    credentials::remember_key(&credentials::calendar_key(source_id), &password);
    #[cfg(not(target_os = "android"))]
    let _ = (source_id, password);
}

/// A CalDAV client for a source: a mail account's calendar trusts the
/// certificates trusted for the account; a calendar of its own, only what
/// the system trusts.
fn dav(source: &CalendarSource) -> Result<CalDav, EngineError> {
    let pins = source.account.map(crate::login::pins).unwrap_or_default();
    Ok(CalDav::with_pins(
        &source.username,
        &password(source)?,
        &pins,
    )?)
}

fn password(source: &CalendarSource) -> Result<String, EngineError> {
    match source.account {
        // An account signed in with OAuth has no password for CalDAV.
        Some(account) => crate::login::load(account)?
            .password_text()
            .map(str::to_owned)
            .ok_or_else(|| EngineError::new(ErrorKind::WrongPassword, "signed in with OAuth")),
        None => credentials::load_key(&credentials::calendar_key(source.id)),
    }
}

/// Reads a source's events again, and its list of calendars. A failure
/// (a server not trusted, a wrong password, no answer) never forgets
/// what was read before: it is kept on the source
/// (`CalendarSource::error`), for the app to say, until a read works.
async fn refresh_source(id: i64) -> Result<(), EngineError> {
    let result = read_source(id).await;
    record_refresh(id, result.as_ref().err());
    result
}

/// Keeps how the last read of a source went.
fn record_refresh(id: i64, error: Option<&EngineError>) {
    if let Some(e) = error {
        piuma_core::feedback::log(
            piuma_core::feedback::Level::Warn,
            "calendars",
            &format!("calendar source {id}: can't read it ({})", e.detail),
        );
    }
    if let Ok(store) = store() {
        let _ = store.set_calendar_error(id, error.map(problem_code), now_secs());
    }
}

async fn read_source(id: i64) -> Result<(), EngineError> {
    let source = store()?
        .calendar_sources()?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "no such calendar"))?;
    let now = now_secs();
    if source.kind == "ics" {
        let feed = calendar::feed_in(&source.url, now - BEHIND, now + FEED_AHEAD).await?;
        let mut store = store()?;
        let cals: Vec<CalendarRow> = store
            .calendars()?
            .into_iter()
            .filter(|c| c.source == id)
            .collect();
        for c in &cals {
            store.set_calendar_occurrences(c.id, &feed.occurrences)?;
            store.set_setting(
                &cal_uncertain_key(c.id),
                if feed.uncertain { "1" } else { "" },
            )?;
        }
        store.set_calendar_synced(id, now)?;
        store.set_calendar_refresh(id, feed.refresh)?;
        store.set_setting(&rrule_version_key(id), RRULE_VERSION)?;
        return Ok(());
    }
    let dav = dav(&source)?;
    // The servers its discovery trusted, and those of the calendars kept:
    // another shard of the same provider stays trusted.
    let email = source.account.map(|_| source.username.as_str());
    // The mail server too, as discovery took it for an account's calendar.
    let mail_host = match source.account {
        Some(account) => store()?.account(account)?.and_then(|a| mail_host(&a.kind)),
        None => None,
    };
    dav.trust_saved(&source.url, &source.trust, email, mail_host.as_deref());
    let kept: Vec<CalendarRow> = store()?
        .calendars()?
        .into_iter()
        .filter(|c| c.source == id)
        .collect();
    for c in &kept {
        dav.trust_kept(&c.url);
    }
    let mut untrusted = Vec::new();
    // A listing that failed (`Untrusted` included) changes nothing: the
    // calendars kept are read again, and the failure is said at the end.
    let listed = match dav.calendars(&source.url).await {
        Ok(listing) => {
            let calendars = keep_untrusted(&listing, &kept);
            untrusted = listing.untrusted;
            store()?.set_calendars(id, &calendars)?;
            Ok(())
        }
        Err(e) => Err(EngineError::from(e)),
    };
    let calendars: Vec<CalendarRow> = store()?
        .calendars()?
        .into_iter()
        .filter(|c| c.source == id)
        .collect();
    for c in calendars {
        let expanded = dav
            .events_expanded(&c.url, now - BEHIND, now + AHEAD)
            .await?;
        let mut db = store()?;
        db.set_calendar_occurrences(c.id, &expanded.occurrences)?;
        db.set_setting(
            &cal_uncertain_key(c.id),
            if expanded.uncertain { "1" } else { "" },
        )?;
    }
    // Up to date only once its list was read too: else it is read again
    // at the next chance, not after [FRESH].
    listed?;
    store()?.set_calendar_synced(id, now)?;
    // Said, not silently left out.
    match untrusted.into_iter().next() {
        Some(url) => Err(CalendarError::Untrusted(url).into()),
        None => Ok(()),
    }
}

/// The calendars to keep after listing a home: those listed, and the ones
/// kept here that the listing left out only because their server is not
/// trusted. Forgetting those would delete their events.
fn keep_untrusted(
    listing: &calendar::Listing,
    kept: &[CalendarRow],
) -> Vec<calendar::RemoteCalendar> {
    let mut out = listing.calendars.clone();
    for c in kept {
        if listing.untrusted.contains(&c.url) && !out.iter().any(|o| o.url == c.url) {
            out.push(calendar::RemoteCalendar {
                url: c.url.clone(),
                name: c.name.clone(),
                color: c.color.clone(),
                read_only: c.read_only,
            });
        }
    }
    out
}

/// How long a source's events are trusted before reading it again.
fn fresh_for(source: &CalendarSource) -> i64 {
    match source.kind.as_str() {
        "ics" => source
            .refresh
            .unwrap_or(FEED_DEFAULT)
            .clamp(FRESH, FEED_LONGEST),
        _ => FRESH,
    }
}

/// Reads again the sources not read in the last minutes. Errors are left
/// for the next time: what was read before still counts.
/// Also forces a one-time per-source re-expansion of pre-upgrade `.ics` feeds
/// so healthy feeds pick up recurrence expansion promptly even if another feed
/// is temporarily unreachable.
pub async fn refresh_calendars() -> Result<(), EngineError> {
    let now = now_secs();
    let stale: Vec<i64> = {
        let db = store()?;
        let mut out = Vec::new();
        for s in db.calendar_sources()? {
            let needs_upgrade = s.kind == "ics"
                && db.setting(&rrule_version_key(s.id))?.as_deref() != Some(RRULE_VERSION);
            if needs_upgrade || s.synced.is_none_or(|at| now - at > fresh_for(&s)) {
                out.push(s.id);
            }
        }
        out
    };
    for id in stale {
        let _ = refresh_source(id).await;
    }
    Ok(())
}

/// What makes you busy around a span (Unix seconds), from the calendars
/// that count for availability, read again first if they are stale.
/// When the span falls outside a source's cached window (e.g. an invite
/// more than 90 days ahead), fetches that span directly so far-future
/// invites are never falsely marked free. Transient far-future fetch
/// failures return `uncertain: true` on this result without poisoning
/// `CalendarSource::error` for cached near-term invites.
pub async fn busy_between(start: i64, end: i64) -> Result<BusyResult, EngineError> {
    refresh_calendars().await?;
    let mut out: Vec<BusyInfo> = store()?
        .busy(start, end)?
        .into_iter()
        .map(|b| BusyInfo {
            uid: b.uid,
            summary: b.summary,
            start: b.start,
            end: b.end,
            all_day: b.all_day,
            floating: b.floating,
            calendar: b.calendar,
            color: b.color,
        })
        .collect();

    // Check whether any availability-enabled calendar failed, had unexpandable
    // recurrence rules, or doesn't cover [start, end] in its cached window.
    let (sources, calendars, cal_uncertain) = {
        let db = store()?;
        let sources = db.calendar_sources()?;
        let calendars = db.calendars()?;
        let mut flags = std::collections::HashSet::new();
        for c in &calendars {
            if c.availability && db.setting(&cal_uncertain_key(c.id))?.as_deref() == Some("1") {
                flags.insert(c.id);
            }
        }
        (sources, calendars, flags)
    };
    let mut uncertain = false;
    let query_from = start - 86_400;
    let query_to = end + 86_400;
    for source in sources {
        let enabled: Vec<CalendarRow> = calendars
            .iter()
            .filter(|c| c.source == source.id && c.availability)
            .cloned()
            .collect();
        if enabled.is_empty() {
            continue;
        }
        if source.error.is_some() || enabled.iter().any(|c| cal_uncertain.contains(&c.id)) {
            uncertain = true;
        }
        let ahead = if source.kind == "ics" {
            FEED_AHEAD
        } else {
            AHEAD
        };
        let covered = source
            .synced
            .is_some_and(|at| start >= at - BEHIND && end <= at + ahead);
        if covered {
            continue;
        }
        match fetch_window(&source, &enabled, query_from, query_to).await {
            Ok((extra, window_uncertain)) => {
                uncertain |= window_uncertain;
                for b in extra {
                    let dup = out.iter().any(|o| {
                        o.uid == b.uid
                            && o.start == b.start
                            && o.end == b.end
                            && o.calendar == b.calendar
                    });
                    if !dup {
                        out.push(b);
                    }
                }
            }
            Err(_) => {
                // Report uncertainty for this query only; never poison
                // CalendarSource::error for other cached invites.
                uncertain = true;
            }
        }
    }
    out.sort_by_key(|b| b.start);
    Ok(BusyResult {
        events: out,
        uncertain,
    })
}

async fn fetch_window(
    source: &CalendarSource,
    calendars: &[CalendarRow],
    from: i64,
    to: i64,
) -> Result<(Vec<BusyInfo>, bool), EngineError> {
    let mut out = Vec::new();
    if source.kind == "ics" {
        let feed = calendar::feed_in(&source.url, from, to).await?;
        for c in calendars {
            for e in feed.occurrences.iter().filter(|e| !e.transparent) {
                out.push(BusyInfo {
                    uid: e.uid.clone(),
                    summary: e.summary.clone(),
                    start: e.start,
                    end: e.end,
                    all_day: e.all_day,
                    floating: e.floating,
                    calendar: c.name.clone(),
                    color: c.color.clone(),
                });
            }
        }
        return Ok((out, feed.uncertain));
    }
    let dav = dav(source)?;
    let email = source.account.map(|_| source.username.as_str());
    let mail_host = match source.account {
        Some(account) => store()?.account(account)?.and_then(|a| mail_host(&a.kind)),
        None => None,
    };
    dav.trust_saved(&source.url, &source.trust, email, mail_host.as_deref());
    for c in calendars {
        dav.trust_kept(&c.url);
    }
    let mut uncertain = false;
    for c in calendars {
        let expanded = dav.events_expanded(&c.url, from, to).await?;
        uncertain |= expanded.uncertain;
        for e in expanded.occurrences.into_iter().filter(|e| !e.transparent) {
            out.push(BusyInfo {
                uid: e.uid,
                summary: e.summary,
                start: e.start,
                end: e.end,
                all_day: e.all_day,
                floating: e.floating,
                calendar: c.name.clone(),
                color: c.color.clone(),
            });
        }
    }
    Ok((out, uncertain))
}

/// Puts an accepted invite in the calendar chosen for invites. Gives that
/// calendar's name, or None when there is none or the server refused.
/// The days with a time in a message, when there is a calendar to put
/// them in and the person wants them offered. Days already past, and the
/// time of the invite it carries, are left out; three at most.
pub(crate) fn found_dates(
    store: &piuma_core::Store,
    message: &piuma_core::model::MessageSummary,
    blocks: &[piuma_core::reading::Block],
    // Wall clock, like the days found.
    invite_start: Option<i64>,
    utc_offset_minutes: i32,
) -> Result<Vec<FoundDateInfo>, EngineError> {
    if store.setting(FIND_DATES)?.as_deref() == Some("0")
        || default_calendar(store)?.is_none()
        || store.is_newsletter(message.account, &message.mailbox, message.uid)?
    {
        return Ok(Vec::new());
    }
    let offset = i64::from(utc_offset_minutes) * 60;
    let reference = (message.received_at + offset).div_euclid(86_400);
    let now = now_secs() + offset;
    let key = if message.reply.message_id.is_empty() {
        format!("{}/{}/{}", message.account.0, message.mailbox, message.uid)
    } else {
        message.reply.message_id.clone()
    };
    let mut out: Vec<FoundDateInfo> = Vec::new();
    for (i, block) in blocks.iter().enumerate() {
        let text = block.text();
        for f in dates::find(&text, reference) {
            let at = f.day * 86_400 + i64::from(f.minute) * 60;
            if at < now || invite_start == Some(at) || out.iter().any(|o| o.at == at) {
                continue;
            }
            let uid = format!("piuma-found-{:016x}-{at}", fnv(&key));
            let utf16 = |byte: usize| text[..byte].encode_utf16().count() as u32;
            out.push(FoundDateInfo {
                block: i as u32,
                start: utf16(f.start),
                end: utf16(f.end),
                at,
                added_to: store.found_date(&uid)?,
                uid,
            });
            if out.len() == 3 {
                return Ok(out);
            }
        }
    }
    Ok(out)
}

/// A short, stable fingerprint, so the same day in the same message is
/// always the same event.
fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Puts a day found in a message in the calendar that takes invites, for
/// an hour, and gives the calendar's name. `start` is in UTC.
pub async fn add_found_date(
    uid: String,
    summary: String,
    start: i64,
) -> Result<String, EngineError> {
    let (source, calendar) = {
        let store = store()?;
        let id = default_calendar(&store)?
            .ok_or_else(|| EngineError::new(ErrorKind::Other, "no calendar takes events"))?;
        let calendar = store
            .calendars()?
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| EngineError::new(ErrorKind::Other, "no such calendar"))?;
        let source = store
            .calendar_sources()?
            .into_iter()
            .find(|s| s.id == calendar.source && s.kind == "caldav")
            .ok_or_else(|| EngineError::new(ErrorKind::Other, "the calendar is read-only"))?;
        (source, calendar)
    };
    let ics = dates::event(&uid, &summary, start, start + FOUND_LENGTH, now_secs());
    let dav = dav(&source)?;
    dav.add(&calendar.url, &uid, &ics).await?;
    store()?.set_found_date(&uid, &calendar.name, now_secs())?;
    let _ = refresh_source(source.id).await;
    Ok(calendar.name)
}

pub(crate) async fn add_invite(
    ics: &str,
    me_email: &str,
    answer: invite::Answer,
) -> Option<String> {
    let (source, calendar) = {
        let store = store().ok()?;
        let id = default_calendar(&store).ok()??;
        let calendar = store.calendars().ok()?.into_iter().find(|c| c.id == id)?;
        let source = store
            .calendar_sources()
            .ok()?
            .into_iter()
            .find(|s| s.id == calendar.source && s.kind == "caldav")?;
        (source, calendar)
    };
    let event = invite::parse(ics)?;
    let kept = invite::for_calendar(ics, me_email, answer)?;
    let dav = dav(&source).ok()?;
    dav.add(&calendar.url, &event.uid, &kept).await.ok()?;
    let _ = refresh_source(source.id).await;
    Some(calendar.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tests in this module share the process-wide in-memory engine store.
    static ENGINE_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn a_calendar_left_out_as_untrusted_is_never_forgotten() {
        let row = |id, url: &str| CalendarRow {
            id,
            source: 1,
            url: url.into(),
            name: format!("Calendar {id}"),
            color: Some("#E0782F".into()),
            read_only: false,
            availability: true,
        };
        let remote = |url: &str| calendar::RemoteCalendar {
            url: url.into(),
            name: "Home".into(),
            color: None,
            read_only: false,
        };
        let kept = [
            row(1, "https://p01-caldav.example.com/1/home/"),
            row(2, "https://elsewhere.example.net/1/work/"),
            row(3, "https://p01-caldav.example.com/1/gone/"),
        ];
        let listing = calendar::Listing {
            calendars: vec![remote("https://p01-caldav.example.com/1/home/")],
            untrusted: vec![
                "https://elsewhere.example.net/1/work/".into(),
                "https://new.example.org/1/x/".into(),
            ],
        };
        let urls: Vec<String> = keep_untrusted(&listing, &kept)
            .into_iter()
            .map(|c| c.url)
            .collect();
        // Listed, and kept though untrusted; one gone from the server
        // goes; a new one on an untrusted server is not added.
        assert_eq!(
            urls,
            [
                "https://p01-caldav.example.com/1/home/",
                "https://elsewhere.example.net/1/work/",
            ]
        );
    }

    /// A CalDAV server on this computer whose home answers every request
    /// with `status` and lists no calendars.
    fn empty_home(status: u16) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/home/", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                // The whole request first (its body ends the propfind).
                let (mut request, mut chunk) = (Vec::new(), [0u8; 4096]);
                while !String::from_utf8_lossy(&request).contains("</d:propfind>") {
                    match stream.read(&mut chunk) {
                        Ok(n) if n > 0 => request.extend_from_slice(&chunk[..n]),
                        _ => break,
                    }
                }
                let body = r#"<d:multistatus xmlns:d="DAV:"/>"#;
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        base
    }

    #[test]
    fn a_source_is_up_to_date_only_once_its_list_was_read() {
        let _one = ENGINE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("PIUMA_TEST_MEMORY_KEYCHAIN", "1");
        super::super::engine::open_engine(":memory:".into()).unwrap();
        // Neither source has a calendar; reading it says when it was read
        // and what went wrong.
        let read = |status: u16| {
            let id = store()
                .unwrap()
                .add_calendar_source("caldav", "Empty", &empty_home(status), "alex", None)
                .unwrap();
            credentials::save_key(&credentials::calendar_key(id), "secret").unwrap();
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(refresh_source(id));
            let source = store()
                .unwrap()
                .calendar_sources()
                .unwrap()
                .into_iter()
                .find(|s| s.id == id)
                .unwrap();
            let info = source_info(id).unwrap();
            assert_eq!(info.server, "127.0.0.1");
            (result.is_ok(), source.synced.is_some(), info.problem)
        };
        assert_eq!(read(207), (true, true, None));
        assert_eq!(
            read(500),
            (false, false, Some(CalendarProblem::Unreachable))
        );
        assert_eq!(read(401), (false, false, Some(CalendarProblem::SignIn)));
    }

    #[test]
    fn why_a_source_was_not_read_is_kept_as_a_code() {
        let kept = |e: EngineError| problem_of(problem_code(&e));
        assert_eq!(
            kept(CalendarError::Untrusted("https://elsewhere.example.net/".into()).into()),
            CalendarProblem::Untrusted
        );
        assert_eq!(
            kept(CalendarError::Protocol("not XML".into()).into()),
            CalendarProblem::Other
        );
        assert_eq!(
            kept(EngineError::new(ErrorKind::Keychain, "locked")),
            CalendarProblem::SignIn
        );
        // Kept by a version before, in the error's own words.
        assert_eq!(problem_of("can't reach https://x/"), CalendarProblem::Other);
    }

    #[test]
    fn the_mail_server_of_an_account() {
        let jmap = AccountKind::Jmap {
            session_url: "https://api.example.com/jmap/session".into(),
            username: String::new(),
        };
        assert_eq!(mail_host(&jmap).as_deref(), Some("api.example.com"));
    }

    #[test]
    fn the_store_is_free_while_the_keychain_forgets_a_calendar() {
        let _one = ENGINE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("PIUMA_TEST_MEMORY_KEYCHAIN", "1");
        super::super::engine::open_engine(":memory:".into()).unwrap();
        let id = store()
            .unwrap()
            .add_calendar_source("caldav", "Gone", "https://dav.example.com/", "alex", None)
            .unwrap();
        let mut asked = None;
        disconnect(id, |key| {
            // Another call of the app, while the keychain takes its time.
            // It would never come back were the store still held.
            let sources = std::thread::spawn(|| store().unwrap().calendar_sources().unwrap());
            let started = std::time::Instant::now();
            while !sources.is_finished() {
                assert!(started.elapsed().as_secs() < 5, "the store is held");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(sources.join().unwrap().iter().all(|s| s.id != id));
            asked = Some(key.to_owned());
        })
        .unwrap();
        assert_eq!(asked, Some(credentials::calendar_key(id)));
    }

    #[test]
    fn busy_between_fetches_events_beyond_90_days_and_expands_ics_rrule() {
        let _one = ENGINE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        use std::io::{Read, Write};
        std::env::set_var("PIUMA_TEST_MEMORY_KEYCHAIN", "1");
        super::super::engine::open_engine(":memory:".into()).unwrap();

        // An .ics feed with a weekly recurring event created in 2024.
        let ics_body = "BEGIN:VCALENDAR\r\nX-WR-CALNAME:Google\r\n\
            BEGIN:VEVENT\r\nUID:weekly-sync@google.com\r\n\
            DTSTART:20240101T100000Z\r\nDTEND:20240101T110000Z\r\n\
            SUMMARY:Weekly sync\r\nRRULE:FREQ=WEEKLY\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let feed_url = format!("http://{}/cal.ics", listener.local_addr().unwrap());
        let body = ics_body.to_owned();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/calendar\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let src = rt.block_on(subscribe_calendar(feed_url)).unwrap();
        set_calendar_availability(src.calendars[0].id, true).unwrap();

        // Check a Monday ~200 days in the future (well beyond 90d, inside 365d).
        // 2024-01-01T00:00:00Z (Monday) = 1_704_067_200.
        let base_monday: i64 = 1_704_067_200;
        let now = now_secs();
        let weeks_ahead = ((now + 200 * 86_400) - base_monday) / (7 * 86_400) + 1;
        let future_start = base_monday + weeks_ahead * 7 * 86_400 + 10 * 3600;
        let busy = rt
            .block_on(busy_between(future_start - 3600, future_start + 7200))
            .unwrap();
        assert!(!busy.uncertain);
        assert!(
            busy.events
                .iter()
                .any(|b| b.summary == "Weekly sync" && b.start == future_start),
            "expected Weekly sync at {future_start}, got {busy:?}"
        );

        // Also check a Monday 500 days in the future (beyond FEED_AHEAD -> live fetch!).
        let far_weeks = ((now + 500 * 86_400) - base_monday) / (7 * 86_400) + 1;
        let far_start = base_monday + far_weeks * 7 * 86_400 + 10 * 3600;
        let far_busy = rt
            .block_on(busy_between(far_start - 3600, far_start + 7200))
            .unwrap();
        assert!(!far_busy.uncertain);
        assert!(
            far_busy
                .events
                .iter()
                .any(|b| b.summary == "Weekly sync" && b.start == far_start),
            "expected far-future Weekly sync at {far_start}, got {far_busy:?}"
        );
        disconnect_calendar(src.id).unwrap();
    }

    #[test]
    fn transient_far_future_fetch_failure_sets_uncertain_without_poisoning_source_error() {
        let _one = ENGINE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("PIUMA_TEST_MEMORY_KEYCHAIN", "1");
        super::super::engine::open_engine(":memory:".into()).unwrap();

        // Start a one-shot listener for initial subscribe, then close it so the far-future fetch fails.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let feed_url = format!("http://{}/once.ics", listener.local_addr().unwrap());
        let body = "BEGIN:VCALENDAR\r\nX-WR-CALNAME:Once\r\n\
            BEGIN:VEVENT\r\nUID:u1\r\nDTSTART:20261015T090000Z\r\nDTEND:20261015T100000Z\r\n\
            SUMMARY:One\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/calendar\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
            // Listener drops immediately: future requests fail with ConnectionRefused.
        });

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let src = rt.block_on(subscribe_calendar(feed_url)).unwrap();
        set_calendar_availability(src.calendars[0].id, true).unwrap();

        // Far-future query fails -> uncertain == true, AND source.problem stays None!
        let far = now_secs() + 500 * 86_400;
        let res = rt.block_on(busy_between(far, far + 3600)).unwrap();
        assert!(res.uncertain);
        assert_eq!(source_info(src.id).unwrap().problem, None);

        // Near-term cached query stays clean (not poisoned by the far-future failure!).
        let near = now_secs() + 3600;
        let near_res = rt.block_on(busy_between(near, near + 3600)).unwrap();
        assert!(!near_res.uncertain);

        // Uncertainty on a disabled calendar does NOT taint availability.
        set_calendar_availability(src.calendars[0].id, false).unwrap();
        store()
            .unwrap()
            .set_setting(&cal_uncertain_key(src.calendars[0].id), "1")
            .unwrap();
        let disabled_res = rt.block_on(busy_between(near, near + 3600)).unwrap();
        assert!(!disabled_res.uncertain);
        disconnect_calendar(src.id).unwrap();
    }

    #[test]
    fn dead_ics_feed_does_not_force_healthy_ics_feed_to_redownload() {
        let _one = ENGINE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        std::env::set_var("PIUMA_TEST_MEMORY_KEYCHAIN", "1");
        super::super::engine::open_engine(":memory:".into()).unwrap();

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = hits.clone();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let healthy_url = format!("http://{}/healthy.ics", listener.local_addr().unwrap());
        let body = "BEGIN:VCALENDAR\r\nX-WR-CALNAME:Healthy\r\n\
            BEGIN:VEVENT\r\nUID:h1\r\nDTSTART:20261015T090000Z\r\nDTEND:20261015T100000Z\r\n\
            SUMMARY:Ok\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                hits_bg.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/calendar\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let healthy = rt.block_on(subscribe_calendar(healthy_url)).unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Insert a dead pre-upgrade .ics source (no rrule_version setting).
        let dead_id = store()
            .unwrap()
            .add_calendar_source("ics", "Dead", "http://127.0.0.1:1/dead.ics", "", None)
            .unwrap();

        // Calling refresh_calendars() must NOT re-download the healthy feed.
        rt.block_on(refresh_calendars()).unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        disconnect_calendar(healthy.id).unwrap();
        disconnect_calendar(dead_id).unwrap();
    }
}
