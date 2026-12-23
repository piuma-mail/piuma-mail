//! Calendar invites: the `text/calendar` part an invite carries (iCalendar,
//! RFC 5545, sent as iTIP, RFC 5546), read into what the invite card
//! shows, and the REPLY that answers it by email. There is no calendar
//! here: the answer goes to the organizer, whose calendar keeps it.

/// What the sender's calendar asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// An invite, or a change to one: it can be answered.
    Request,
    /// The event is off.
    Cancel,
    /// Someone answered an invite you sent.
    Reply,
    /// An event to look at, with nothing to answer.
    Publish,
}

/// An answer to an invite.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Accepted,
    Tentative,
    Declined,
}

impl Answer {
    /// The iCalendar PARTSTAT value.
    pub fn partstat(self) -> &'static str {
        match self {
            Answer::Accepted => "ACCEPTED",
            Answer::Tentative => "TENTATIVE",
            Answer::Declined => "DECLINED",
        }
    }

    pub fn from_partstat(value: &str) -> Option<Self> {
        match value.to_ascii_uppercase().as_str() {
            "ACCEPTED" => Some(Answer::Accepted),
            "TENTATIVE" => Some(Answer::Tentative),
            "DECLINED" => Some(Answer::Declined),
            _ => None,
        }
    }
}

/// Someone on the invite.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    pub email: String,
    /// What they answered, when the invite says.
    pub answer: Option<Answer>,
}

/// An event, as the invite describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invite {
    pub method: Method,
    pub uid: String,
    pub sequence: u32,
    pub summary: String,
    pub location: String,
    /// Unix seconds. With `floating` they are the wall-clock time where
    /// the person is, written as if it were UTC.
    pub start: i64,
    pub end: i64,
    pub all_day: bool,
    /// No time zone the invite names could be read: the times are local.
    pub floating: bool,
    /// It happens more than once (the card shows the first time).
    pub repeats: bool,
    /// Raw RRULE value when present (e.g. `FREQ=WEEKLY;BYDAY=MO`), for
    /// "Add to Google Calendar" template links.
    pub rrule: Option<String>,
    pub organizer: Option<Person>,
    pub attendees: Vec<Person>,
    /// TRANSP:TRANSPARENT: it is in the calendar but doesn't make the
    /// person busy.
    pub transparent: bool,
}

impl Invite {
    /// The attendee with this address, if any.
    pub fn attendee(&self, email: &str) -> Option<&Person> {
        self.attendees
            .iter()
            .find(|a| a.email.eq_ignore_ascii_case(email.trim()))
    }
}

/// One content line, unfolded: `NAME;PARAM=value:VALUE`.
#[derive(Debug, Clone)]
struct Line {
    name: String,
    params: Vec<(String, String)>,
    value: String,
    /// The line as written, unfolded, to copy into a reply.
    raw: String,
}

impl Line {
    fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn lines(ics: &str) -> Vec<Line> {
    let mut unfolded: Vec<String> = Vec::new();
    for l in ics.split('\n') {
        let l = l.strip_suffix('\r').unwrap_or(l);
        match (l.strip_prefix([' ', '\t']), unfolded.last_mut()) {
            (Some(more), Some(last)) => last.push_str(more),
            _ if l.trim().is_empty() => {}
            _ => unfolded.push(l.to_owned()),
        }
    }
    unfolded
        .into_iter()
        .filter_map(|raw| parse_line(&raw))
        .collect()
}

fn parse_line(raw: &str) -> Option<Line> {
    // Split on the first ':' and the ';' that are not inside quotes.
    let mut quoted = false;
    let mut cuts = Vec::new();
    let mut colon = None;
    for (i, c) in raw.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ';' if !quoted => cuts.push(i),
            ':' if !quoted => {
                colon = Some(i);
                break;
            }
            _ => {}
        }
    }
    let colon = colon?;
    let head = &raw[..colon];
    let mut parts = Vec::new();
    let mut start = 0;
    for &cut in &cuts {
        parts.push(&head[start..cut]);
        start = cut + 1;
    }
    parts.push(&head[start..]);
    let name = parts.first()?.trim().to_ascii_uppercase();
    let params = parts[1..]
        .iter()
        .filter_map(|p| {
            let (k, v) = p.split_once('=')?;
            Some((
                k.trim().to_ascii_uppercase(),
                v.trim().trim_matches('"').to_owned(),
            ))
        })
        .collect();
    Some(Line {
        name,
        params,
        value: raw[colon + 1..].to_owned(),
        raw: raw.to_owned(),
    })
}

/// A TEXT value with its escapes undone.
fn text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out.trim().to_owned()
}

fn address(value: &str) -> String {
    let v = value.trim();
    let v = v
        .get(..7)
        .filter(|p| p.eq_ignore_ascii_case("mailto:"))
        .map_or(v, |_| &v[7..]);
    v.trim().to_owned()
}

fn person(l: &Line) -> Person {
    Person {
        name: l.param("CN").map(text).unwrap_or_default(),
        email: address(&l.value),
        answer: l.param("PARTSTAT").and_then(Answer::from_partstat),
    }
}

/// Maximum STANDARD/DAYLIGHT observances kept per VTIMEZONE block (latest by DTSTART).
const MAX_OBSERVANCES: usize = 64;
/// Maximum VTIMEZONE blocks stored per iCalendar document.
const MAX_ZONES: usize = 128;

/// One way a zone keeps time, from when to when: its STANDARD or DAYLIGHT.
#[derive(Debug, Clone)]
struct Observance {
    /// Local wall-clock start of the first onset, as if UTC.
    start: i64,
    offset: i64,
    /// Yearly onsets: (month, week of the month or -1 for the last, weekday 0 = Sunday).
    rule: Option<(u32, i32, u32)>,
}

#[derive(Debug, Clone, Default)]
struct Zone {
    id: String,
    observances: Vec<Observance>,
    truncated: bool,
}

impl Zone {
    /// The offset in effect at a local wall-clock time (zero-allocation).
    fn offset_at(&self, local: i64) -> Option<i64> {
        let year = civil(local.div_euclid(86_400)).0;
        let mut best: Option<(i64, i64)> = None;
        let mut earliest: Option<(i64, i64)> = None;
        for o in &self.observances {
            if earliest.is_none_or(|(s, _)| o.start < s) {
                earliest = Some((o.start, o.offset));
            }
            match o.rule {
                None => {
                    if o.start <= local && best.is_none_or(|(b, _)| o.start > b) {
                        best = Some((o.start, o.offset));
                    }
                }
                Some(rule) => {
                    let time = o.start.rem_euclid(86_400);
                    for y in [year - 1, year] {
                        if let Some(at) = onset(y, rule, time) {
                            if at >= o.start && at <= local && best.is_none_or(|(b, _)| at > b) {
                                best = Some((at, o.offset));
                            }
                        }
                    }
                }
            }
        }
        best.or(earliest).map(|(_, off)| off)
    }
}

/// Days since 1970-01-01 of a date.
pub(crate) fn days(year: i32, month: u32, day: u32) -> i64 {
    let (y, m) = if month <= 2 {
        (year as i64 - 1, month as i64 + 9)
    } else {
        (year as i64, month as i64 - 3)
    };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The (year, month, day) of a day number.
pub(crate) fn civil(n: i64) -> (i32, u32, u32) {
    let z = n + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = (yoe + era * 400 + i64::from(month <= 2)) as i32;
    (year, month, day)
}

fn days_in(year: i32, month: u32) -> u32 {
    let next = if month == 12 {
        days(year + 1, 1, 1)
    } else {
        days(year, month + 1, 1)
    };
    (next - days(year, month, 1)) as u32
}

/// The onset in `year` of a yearly rule, at `time` seconds into the day.
fn onset(year: i32, (month, week, weekday): (u32, i32, u32), time: i64) -> Option<i64> {
    if !(1..=12).contains(&month) {
        return None;
    }
    // 1970-01-01 was a Thursday (4).
    let weekday_of = |d: i64| (d + 4).rem_euclid(7) as u32;
    let day = if week > 0 {
        let first = days(year, month, 1);
        let shift = (weekday + 7 - weekday_of(first)) % 7;
        first + shift as i64 + 7 * (week as i64 - 1)
    } else {
        let last = days(year, month, days_in(year, month));
        let shift = (weekday_of(last) + 7 - weekday) % 7;
        last - shift as i64 + 7 * (week as i64 + 1)
    };
    Some(day * 86_400 + time)
}

/// "-1SU", "2SU", "SU" in a BYDAY rule.
fn by_day(value: &str) -> Option<(i32, u32)> {
    let value = value.trim();
    let split = value.len().checked_sub(2)?;
    let (week, day) = value.split_at_checked(split)?;
    let weekday = ["SU", "MO", "TU", "WE", "TH", "FR", "SA"]
        .iter()
        .position(|d| d.eq_ignore_ascii_case(day))? as u32;
    let week = match week.trim_start_matches('+') {
        "" => 1,
        w => w.parse().ok()?,
    };
    Some((week, weekday))
}

fn rule(value: &str) -> Option<(u32, i32, u32)> {
    let mut month = None;
    let mut day = None;
    let mut yearly = false;
    for part in value.split(';') {
        let (k, v) = part.split_once('=')?;
        match k.to_ascii_uppercase().as_str() {
            "FREQ" => yearly = v.eq_ignore_ascii_case("YEARLY"),
            "BYMONTH" => month = v.parse().ok(),
            "BYDAY" => day = by_day(v),
            _ => {}
        }
    }
    let (week, weekday) = day?;
    yearly.then_some((month?, week, weekday))
}

/// "+0200", "-0530".
fn utc_offset(value: &str) -> Option<i64> {
    let v = value.trim();
    let sign = match v.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let digits = &v[1..];
    if digits.len() < 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h: i64 = digits[..2].parse().ok()?;
    let m: i64 = digits[2..4].parse().ok()?;
    let s: i64 = digits.get(4..6).and_then(|s| s.parse().ok()).unwrap_or(0);
    Some(sign * (h * 3600 + m * 60 + s))
}

/// A DATE or DATE-TIME as written: (wall-clock seconds as if UTC, is a
/// date, is UTC).
fn date_time(value: &str) -> Option<(i64, bool, bool)> {
    let v = value.trim();
    let num = |s: &str| -> Option<u32> {
        s.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| s.parse().ok())?
    };
    let year = num(v.get(0..4)?)? as i32;
    let month = num(v.get(4..6)?)?;
    let day = num(v.get(6..8)?)?;
    if !(1..=12).contains(&month) || day == 0 || day > days_in(year, month) {
        return None;
    }
    let date = days(year, month, day) * 86_400;
    if v.len() == 8 {
        return Some((date, true, false));
    }
    if v.as_bytes().get(8) != Some(&b'T') {
        return None;
    }
    let h = num(v.get(9..11)?)? as i64;
    let m = num(v.get(11..13)?)? as i64;
    let s = num(v.get(13..15)?)? as i64;
    let utc = v.get(15..).is_some_and(|z| z.eq_ignore_ascii_case("Z"));
    Some((date + h * 3600 + m * 60 + s, false, utc))
}

/// "PT1H30M", "P1D", "P1W".
fn duration(value: &str) -> Option<i64> {
    let v = value.trim();
    let (sign, v) = match v.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, v.trim_start_matches('+')),
    };
    let v = v.strip_prefix(['P', 'p'])?;
    let mut total = 0;
    let mut n = String::new();
    for c in v.chars() {
        match c.to_ascii_uppercase() {
            'T' => {}
            d if d.is_ascii_digit() => n.push(d),
            unit => {
                let k: i64 = n.parse().ok()?;
                n.clear();
                total += k * match unit {
                    'W' => 7 * 86_400,
                    'D' => 86_400,
                    'H' => 3600,
                    'M' => 60,
                    'S' => 1,
                    _ => return None,
                };
            }
        }
    }
    Some(sign * total)
}

/// Reads the first event of an iCalendar text. None when there is none.
pub fn parse(ics: &str) -> Option<Invite> {
    let all = lines(ics);
    let zones = zones(&all);
    event_lines(&all)
        .first()
        .and_then(|e| event(&all, &zones, e))
}

/// Every event in a calendar along with whether any referenced `VTIMEZONE`
/// had its observances truncated by [`MAX_OBSERVANCES`].
pub(crate) fn events_with_uncertainty(ics: &str) -> (Vec<Invite>, bool) {
    let all = lines(ics);
    let zones = zones(&all);
    let raw_events = event_lines(&all);
    let mut uncertain = false;
    let mut out = Vec::new();
    for ev in &raw_events {
        if ev
            .iter()
            .find(|l| l.name == "DTSTART")
            .and_then(|l| l.param("TZID"))
            .and_then(|id| zones.iter().find(|z| z.id == id))
            .is_some_and(|z| z.truncated)
        {
            uncertain = true;
        }
        if let Some(item) = event(&all, &zones, ev) {
            out.push(item);
        }
    }
    (out, uncertain)
}

/// Every event in a calendar, as a CalDAV server or an .ics feed gives
/// them; those that can't be read are left out. Does not expand `RRULE`s;
/// use [`events_in`] when checking availability across a time window.
pub fn events(ics: &str) -> Vec<Invite> {
    events_with_uncertainty(ics).0
}

/// Lightweight calendar occurrence used for availability checks and calendar
/// feed storage (avoids cloning organizer/attendees/location per recurrence).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occurrence {
    pub uid: String,
    pub summary: String,
    pub start: i64,
    pub end: i64,
    pub all_day: bool,
    pub floating: bool,
    pub transparent: bool,
}

impl From<&Invite> for Occurrence {
    fn from(i: &Invite) -> Self {
        Self {
            uid: i.uid.clone(),
            summary: i.summary.clone(),
            start: i.start,
            end: i.end,
            all_day: i.all_day,
            floating: i.floating,
            transparent: i.transparent,
        }
    }
}

/// Result of expanding a calendar over a time window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExpandedCalendar {
    pub occurrences: Vec<Occurrence>,
    /// True when any event had an unsupported/malformed recurrence rule or
    /// hit expansion safety budgets so availability must not claim "Free".
    pub uncertain: bool,
}

/// Shared CPU and memory budget across a calendar feed or CalDAV response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExpandBudget {
    pub remaining_steps: usize,
    pub remaining_occurrences: usize,
}

impl Default for ExpandBudget {
    fn default() -> Self {
        Self {
            remaining_steps: MAX_CALENDAR_STEPS,
            remaining_occurrences: MAX_CALENDAR_OCCURRENCES,
        }
    }
}

/// Every non-cancelled event occurrence in a calendar overlapping
/// `[from, to)` (Unix seconds), expanding `RRULE`, `RDATE`, `EXDATE`, and
/// `RECURRENCE-ID` overrides into lightweight [`Occurrence`] values within
/// strict per-event and calendar-wide CPU/memory budgets.
pub fn expand_in(ics: &str, from: i64, to: i64) -> ExpandedCalendar {
    expand_in_with_budget(ics, from, to, &mut ExpandBudget::default())
}

/// Like [`expand_in`], deducting work steps and emitted occurrences from a
/// caller-owned [`ExpandBudget`] shared across multiple resources (such as a
/// CalDAV `REPORT` containing many `calendar-data` items).
pub fn expand_in_with_budget(
    ics: &str,
    from: i64,
    to: i64,
    budget: &mut ExpandBudget,
) -> ExpandedCalendar {
    if to <= from {
        return ExpandedCalendar::default();
    }
    let all = lines(ics);
    let zones = zones(&all);
    let raw_events = event_lines(&all);

    let calendar_cancelled = all
        .iter()
        .find(|l| l.name == "METHOD")
        .is_some_and(|l| l.value.trim().eq_ignore_ascii_case("CANCEL"));
    if calendar_cancelled {
        return ExpandedCalendar::default();
    }

    // Collect RECURRENCE-ID overrides so master events skip overridden instances.
    let mut overrides: std::collections::HashMap<String, std::collections::HashSet<i64>> =
        std::collections::HashMap::new();
    for ev in &raw_events {
        let Some(uid) = ev.iter().find(|l| l.name == "UID").map(|l| l.value.trim()) else {
            continue;
        };
        if let Some(rec_line) = ev.iter().find(|l| l.name == "RECURRENCE-ID") {
            if let Some((start, is_date, _)) = resolve_line_time(rec_line, &zones) {
                let key = if is_date {
                    start.div_euclid(86_400) * 86_400
                } else {
                    start
                };
                overrides.entry(uid.to_owned()).or_default().insert(key);
            }
        }
    }

    let mut out = Vec::new();
    let mut uncertain = false;

    for ev in &raw_events {
        if budget.remaining_occurrences == 0 || budget.remaining_steps == 0 {
            uncertain = true;
            break;
        }
        let Some(base) = light_event(&zones, ev) else {
            continue;
        };
        if ev
            .iter()
            .find(|l| l.name == "DTSTART")
            .and_then(|l| l.param("TZID"))
            .and_then(|id| zones.iter().find(|z| z.id == id))
            .is_some_and(|z| z.truncated)
        {
            uncertain = true;
        }
        let has_recurrence_id = ev.iter().any(|l| l.name == "RECURRENCE-ID");
        let has_rrule = ev.iter().any(|l| l.name == "RRULE");
        let has_rdate = ev.iter().any(|l| l.name == "RDATE");
        if has_recurrence_id || (!has_rrule && !has_rdate) {
            if overlaps(base.start, base.end, from, to) {
                budget.remaining_occurrences = budget.remaining_occurrences.saturating_sub(1);
                out.push(base);
            }
            continue;
        }
        let excluded = overrides.get(&base.uid);
        let (expanded, used_steps, ev_uncertain) = expand_occurrence(
            &base,
            ev,
            &zones,
            excluded,
            from,
            to,
            budget.remaining_occurrences.min(MAX_EVENT_OCCURRENCES),
            budget.remaining_steps.min(MAX_EVENT_STEPS),
        );
        budget.remaining_steps = budget.remaining_steps.saturating_sub(used_steps);
        budget.remaining_occurrences = budget.remaining_occurrences.saturating_sub(expanded.len());
        uncertain |= ev_uncertain;
        out.extend(expanded);
    }
    ExpandedCalendar {
        occurrences: out,
        uncertain,
    }
}

/// Convenience wrapper returning expanded [`Occurrence`]s as lightweight
/// [`Invite`]s (preserving compatibility for callers expecting `Vec<Invite>`).
pub fn events_in(ics: &str, from: i64, to: i64) -> Vec<Invite> {
    expand_in(ics, from, to)
        .occurrences
        .into_iter()
        .map(|o| Invite {
            method: Method::Publish,
            uid: o.uid,
            sequence: 0,
            summary: o.summary,
            location: String::new(),
            start: o.start,
            end: o.end,
            all_day: o.all_day,
            floating: o.floating,
            repeats: false,
            rrule: None,
            organizer: None,
            attendees: Vec::new(),
            transparent: o.transparent,
        })
        .collect()
}

/// Parses only the fields needed for availability expansion without
/// allocating organizer, attendees, or location.
fn light_event(zones: &[Zone], ev: &[Line]) -> Option<Occurrence> {
    let get = |name: &str| ev.iter().find(|l| l.name == name);
    if get("STATUS").is_some_and(|l| l.value.trim().eq_ignore_ascii_case("CANCELLED")) {
        return None;
    }
    let uid = get("UID").map(|l| l.value.trim().to_owned())?;
    let dtstart = get("DTSTART")?;
    let (start, all_day, start_floating) = resolve_line_time(dtstart, zones)?;
    let all_day = all_day || dtstart.param("VALUE") == Some("DATE");
    let end = match get("DTEND").and_then(|l| resolve_line_time(l, zones)) {
        Some((end, _, _)) => end,
        None => match get("DURATION").and_then(|l| duration(&l.value)) {
            Some(d) => start + d,
            None if all_day => start + 86_400,
            None => start,
        },
    };
    Some(Occurrence {
        uid,
        summary: get("SUMMARY").map(|l| text(&l.value)).unwrap_or_default(),
        start,
        end: end.max(start),
        all_day,
        floating: start_floating || all_day,
        transparent: get("TRANSP")
            .is_some_and(|l| l.value.trim().eq_ignore_ascii_case("TRANSPARENT")),
    })
}

fn overlaps(start: i64, end: i64, from: i64, to: i64) -> bool {
    if end > start {
        start < to && end > from
    } else {
        start >= from && start < to
    }
}

fn resolve_line_time(l: &Line, zones: &[Zone]) -> Option<(i64, bool, bool)> {
    resolve_value_time(&l.value, l.param("TZID"), zones)
}

fn resolve_value_time(
    value: &str,
    tzid: Option<&str>,
    zones: &[Zone],
) -> Option<(i64, bool, bool)> {
    let (local, date, utc) = date_time(value)?;
    if date || utc {
        return Some((local, date, !utc && !date));
    }
    let zone = tzid.and_then(|id| zones.iter().find(|z| z.id == id));
    match zone.and_then(|z| z.offset_at(local)) {
        Some(offset) => Some((local - offset, false, false)),
        None => Some((local, false, true)),
    }
}

/// Hard safety bounds for recurrence expansion against pathological `.ics` inputs.
const MAX_EVENT_STEPS: usize = 10_000;
const MAX_EVENT_OCCURRENCES: usize = 1_000;
const MAX_CALENDAR_STEPS: usize = 50_000;
const MAX_CALENDAR_OCCURRENCES: usize = 12_000;
const MAX_BY_ITEMS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Freq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ByDaySpec {
    ord: Option<i32>,
    weekday: u32,
}

#[derive(Debug, Clone)]
struct RRuleSpec {
    freq: Freq,
    interval: i64,
    count: Option<usize>,
    until: Option<(i64, bool, bool)>,
    by_day: Vec<ByDaySpec>,
    by_month_day: Vec<i32>,
    by_month: Vec<u32>,
    by_set_pos: Vec<i32>,
    wkst: u32,
}

#[derive(Debug, Clone)]
enum RRuleParse {
    Valid(RRuleSpec),
    Unsupported,
}

fn parse_weekday(day: &str) -> Option<u32> {
    ["SU", "MO", "TU", "WE", "TH", "FR", "SA"]
        .iter()
        .position(|d| d.eq_ignore_ascii_case(day.trim()))
        .map(|i| i as u32)
}

fn parse_by_day_spec(value: &str) -> Option<ByDaySpec> {
    let value = value.trim();
    let split = value.len().checked_sub(2)?;
    let (ord_str, day_str) = value.split_at_checked(split)?;
    let weekday = parse_weekday(day_str)?;
    let ord = match ord_str.trim_start_matches('+') {
        "" => None,
        s => {
            let n: i32 = s.parse().ok()?;
            if n == 0 || n.abs() > 53 {
                return None;
            }
            Some(n)
        }
    };
    Some(ByDaySpec { ord, weekday })
}

fn parse_rrule(value: &str) -> RRuleParse {
    let mut freq = None;
    let mut interval: i64 = 1;
    let mut count = None;
    let mut until = None;
    let mut by_day = Vec::new();
    let mut by_month_day = Vec::new();
    let mut by_month = Vec::new();
    let mut by_set_pos = Vec::new();
    let mut wkst = 1; // Monday default per RFC 5545.

    for part in value.trim().split(';') {
        if part.is_empty() {
            continue;
        }
        let Some((k, v)) = part.split_once('=') else {
            return RRuleParse::Unsupported;
        };
        let key = k.trim().to_ascii_uppercase();
        let val = v.trim();
        match key.as_str() {
            "FREQ" => {
                freq = match val.to_ascii_uppercase().as_str() {
                    "DAILY" => Some(Freq::Daily),
                    "WEEKLY" => Some(Freq::Weekly),
                    "MONTHLY" => Some(Freq::Monthly),
                    "YEARLY" => Some(Freq::Yearly),
                    _ => return RRuleParse::Unsupported,
                };
            }
            "INTERVAL" => {
                let Ok(n) = val.parse::<i64>() else {
                    return RRuleParse::Unsupported;
                };
                if !(1..=10_000).contains(&n) {
                    return RRuleParse::Unsupported;
                }
                interval = n;
            }
            "COUNT" => {
                let Ok(n) = val.parse::<usize>() else {
                    return RRuleParse::Unsupported;
                };
                if n == 0 {
                    return RRuleParse::Unsupported;
                }
                count = Some(n);
            }
            "UNTIL" => {
                let Some(dt) = date_time(val) else {
                    return RRuleParse::Unsupported;
                };
                until = Some(dt);
            }
            "BYDAY" => {
                let mut parsed_any = false;
                for item in val.split(',') {
                    let Some(spec) = parse_by_day_spec(item) else {
                        return RRuleParse::Unsupported;
                    };
                    parsed_any = true;
                    if !by_day.contains(&spec) {
                        if by_day.len() < MAX_BY_ITEMS {
                            by_day.push(spec);
                        } else {
                            return RRuleParse::Unsupported;
                        }
                    }
                }
                if !parsed_any {
                    return RRuleParse::Unsupported;
                }
            }
            "BYMONTHDAY" => {
                let mut parsed_any = false;
                for item in val.split(',') {
                    let Ok(d) = item.trim().parse::<i32>() else {
                        return RRuleParse::Unsupported;
                    };
                    if !(-31..=31).contains(&d) || d == 0 {
                        return RRuleParse::Unsupported;
                    }
                    parsed_any = true;
                    if !by_month_day.contains(&d) && by_month_day.len() < MAX_BY_ITEMS {
                        by_month_day.push(d);
                    }
                }
                if !parsed_any {
                    return RRuleParse::Unsupported;
                }
            }
            "BYMONTH" => {
                let mut parsed_any = false;
                for item in val.split(',') {
                    let Ok(m) = item.trim().parse::<u32>() else {
                        return RRuleParse::Unsupported;
                    };
                    if !(1..=12).contains(&m) {
                        return RRuleParse::Unsupported;
                    }
                    parsed_any = true;
                    if !by_month.contains(&m) {
                        by_month.push(m);
                    }
                }
                if !parsed_any {
                    return RRuleParse::Unsupported;
                }
            }
            "BYSETPOS" => {
                let mut parsed_any = false;
                for item in val.split(',') {
                    let Ok(p) = item.trim().parse::<i32>() else {
                        return RRuleParse::Unsupported;
                    };
                    if !(-366..=366).contains(&p) || p == 0 {
                        return RRuleParse::Unsupported;
                    }
                    parsed_any = true;
                    if !by_set_pos.contains(&p) {
                        if by_set_pos.len() < MAX_BY_ITEMS {
                            by_set_pos.push(p);
                        } else {
                            return RRuleParse::Unsupported;
                        }
                    }
                }
                if !parsed_any {
                    return RRuleParse::Unsupported;
                }
            }
            "WKST" => {
                let Some(w) = parse_weekday(val) else {
                    return RRuleParse::Unsupported;
                };
                wkst = w;
            }
            // Unsupported recurrence modifiers (BYWEEKNO, BYYEARDAY, BYHOUR, etc.):
            // flag uncertainty rather than silently mis-expanding.
            "BYWEEKNO" | "BYYEARDAY" | "BYHOUR" | "BYMINUTE" | "BYSECOND" => {
                return RRuleParse::Unsupported;
            }
            _ => {}
        }
    }

    let Some(freq) = freq else {
        return RRuleParse::Unsupported;
    };
    by_day.sort_unstable();
    by_day.dedup();
    by_month_day.sort_unstable();
    by_month_day.dedup();
    by_month.sort_unstable();
    by_month.dedup();
    by_set_pos.sort_unstable();
    by_set_pos.dedup();
    RRuleParse::Valid(RRuleSpec {
        freq,
        interval,
        count,
        until,
        by_day,
        by_month_day,
        by_month,
        by_set_pos,
        wkst,
    })
}

/// Applies RFC 5545 `BYSETPOS` indices (1-based positive or negative from end)
/// to a sorted, deduplicated slice of candidate days for one recurrence period.
fn apply_bysetpos(candidates: Vec<i64>, by_set_pos: &[i32]) -> Vec<i64> {
    if by_set_pos.is_empty() || candidates.is_empty() {
        return candidates;
    }
    let len = candidates.len();
    let mut out = Vec::with_capacity(by_set_pos.len());
    for &pos in by_set_pos {
        let idx = if pos > 0 {
            (pos as usize).checked_sub(1)
        } else {
            len.checked_sub(pos.unsigned_abs() as usize)
        };
        if let Some(i) = idx {
            if let Some(&d) = candidates.get(i) {
                out.push(d);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

fn weekday_of(day: i64) -> u32 {
    (day + 4).rem_euclid(7) as u32
}

/// Resolves matching day numbers inside `(year, month)` for BYMONTHDAY / BYDAY.
fn month_candidate_days(
    year: i32,
    month: u32,
    default_dom: u32,
    by_month_day: &[i32],
    by_day: &[ByDaySpec],
) -> Vec<i64> {
    let dim = days_in(year, month);
    let mut out = Vec::new();
    if !by_month_day.is_empty() {
        for &md in by_month_day {
            let dom = if md > 0 {
                md as u32
            } else {
                let target = dim as i32 + 1 + md;
                if target < 1 {
                    continue;
                }
                target as u32
            };
            if dom >= 1 && dom <= dim {
                let d = days(year, month, dom);
                if by_day.is_empty() || by_day.iter().any(|bd| bd.weekday == weekday_of(d)) {
                    out.push(d);
                }
            }
        }
    } else if !by_day.is_empty() {
        let first = days(year, month, 1);
        for bd in by_day {
            let mut matching = Vec::new();
            for offset in 0..dim {
                let d = first + offset as i64;
                if weekday_of(d) == bd.weekday {
                    matching.push(d);
                }
            }
            match bd.ord {
                None => out.extend(matching),
                Some(n) if n > 0 => {
                    if let Some(&d) = matching.get((n - 1) as usize) {
                        out.push(d);
                    }
                }
                Some(n) => {
                    let from_end = n.unsigned_abs() as usize;
                    if from_end <= matching.len() {
                        out.push(matching[matching.len() - from_end]);
                    }
                }
            }
        }
    } else if default_dom <= dim {
        out.push(days(year, month, default_dom));
    }
    out.sort_unstable();
    out.dedup();
    out
}

#[allow(clippy::too_many_arguments)]
fn expand_occurrence(
    base: &Occurrence,
    ev: &[Line],
    zones: &[Zone],
    overridden: Option<&std::collections::HashSet<i64>>,
    from: i64,
    to: i64,
    max_occ: usize,
    max_steps: usize,
) -> (Vec<Occurrence>, usize, bool) {
    let Some(dtstart_line) = ev.iter().find(|l| l.name == "DTSTART") else {
        return (Vec::new(), 0, false);
    };
    let Some((dtstart_local, is_date, is_utc)) = date_time(&dtstart_line.value) else {
        return (Vec::new(), 0, false);
    };
    let tzid = dtstart_line.param("TZID");
    let zone = if is_date || is_utc {
        None
    } else {
        tzid.and_then(|id| zones.iter().find(|z| z.id == id))
    };
    let to_utc = |local: i64| -> i64 {
        if is_date || is_utc {
            local
        } else if let Some(z) = zone {
            local - z.offset_at(local).unwrap_or(0)
        } else {
            local
        }
    };

    // Preserve wall-clock duration across DST when DTEND shares DTSTART's zone.
    let utc_duration = (base.end - base.start).max(0);
    let local_duration = ev
        .iter()
        .find(|l| l.name == "DTEND")
        .filter(|l| l.param("TZID") == tzid)
        .and_then(|l| date_time(&l.value))
        .map(|(end_local, _, _)| (end_local - dtstart_local).max(0));

    // Collect EXDATEs (both exact UTC/local starts and date-level keys for all-day).
    let mut exdates = std::collections::HashSet::new();
    for l in ev.iter().filter(|l| l.name == "EXDATE") {
        let param_tz = l.param("TZID");
        for part in l.value.split(',') {
            if let Some((t, d, _)) = resolve_value_time(part, param_tz, zones) {
                exdates.insert(t);
                if d || base.all_day {
                    exdates.insert(t.div_euclid(86_400) * 86_400);
                }
            }
        }
    }
    let is_excluded = |occ_start: i64| -> bool {
        let day_key = occ_start.div_euclid(86_400) * 86_400;
        let in_ex = exdates.contains(&occ_start) || (base.all_day && exdates.contains(&day_key));
        let in_ov = overridden.is_some_and(|set| {
            set.contains(&occ_start) || (base.all_day && set.contains(&day_key))
        });
        in_ex || in_ov
    };

    let start_day = dtstart_local.div_euclid(86_400);
    let tod = dtstart_local.rem_euclid(86_400);
    let (start_year, start_month, start_dom) = civil(start_day);

    // Pad the search window by 1 day on each side (plus event duration on the left)
    // to safely cover time zones, DST shifts, and multi-day events starting before `from`.
    let window_start_day = (from - 86_400 - utc_duration.max(86_400)).div_euclid(86_400);
    let window_end_day = (to + 86_400).div_euclid(86_400);

    let mut starts: Vec<(i64, i64)> = Vec::new();
    let mut seen_starts = std::collections::HashSet::new();
    let mut steps: usize = 0;
    let mut uncertain = zone.is_some_and(|z| z.truncated);
    // Charge 1 work step per observance scanned (or 1 for UTC/floating) so
    // pathological VTIMEZONEs with dozens of observances + long spans finish
    // in single-digit milliseconds.
    let zone_step_cost: usize = zone.map_or(1, |z| z.observances.len().max(1));

    let make_end = |occ_local: i64, occ_start: i64| -> i64 {
        match local_duration {
            Some(ld) if zone.is_some() => to_utc(occ_local + ld).max(occ_start),
            _ => occ_start + utc_duration,
        }
    };

    if let Some(rule_line) = ev.iter().find(|l| l.name == "RRULE") {
        match parse_rrule(&rule_line.value) {
            RRuleParse::Unsupported => {
                // Keep DTSTART so the initial occurrence isn't lost, and flag
                // uncertainty so availability never falsely says "Free".
                uncertain = true;
                if !is_excluded(base.start)
                    && overlaps(base.start, base.end, from, to)
                    && seen_starts.insert(base.start)
                    && starts.len() < max_occ
                {
                    starts.push((base.start, base.end));
                }
            }
            RRuleParse::Valid(rule) => {
                let until_utc = rule.until.map(|(u_local, u_date, u_utc)| {
                    if u_date {
                        // DATE UNTIL is inclusive through the end of that day.
                        to_utc(u_local + 86_399)
                    } else if u_utc {
                        u_local
                    } else {
                        to_utc(u_local)
                    }
                });

                let mut count_seen: usize = 0;
                let mut stopped = false;
                let mut dtstart_handled = false;

                let mut visit_day = |d: i64,
                                     steps_used: &mut usize,
                                     uncertain_flag: &mut bool|
                 -> bool {
                    if d < start_day {
                        return true;
                    }
                    // RFC 5545 §3.8.5.3: DTSTART is always the first instance
                    // of the recurrence set (unless excluded by EXDATE) even
                    // when it does not match the RRULE pattern.
                    if !dtstart_handled {
                        dtstart_handled = true;
                        if d > start_day {
                            *steps_used = steps_used.saturating_add(zone_step_cost);
                            if *steps_used > max_steps {
                                *uncertain_flag = true;
                                return false;
                            }
                            count_seen += 1;
                            if !is_excluded(base.start)
                                && overlaps(base.start, base.end, from, to)
                                && seen_starts.insert(base.start)
                            {
                                if starts.len() >= max_occ {
                                    *uncertain_flag = true;
                                    return false;
                                }
                                starts.push((base.start, base.end));
                            }
                            if rule.count.is_some_and(|c| count_seen >= c) {
                                return false;
                            }
                        }
                    }
                    *steps_used = steps_used.saturating_add(zone_step_cost);
                    if *steps_used > max_steps {
                        *uncertain_flag = true;
                        return false;
                    }
                    let occ_local = d * 86_400 + tod;
                    let occ_start = to_utc(occ_local);
                    if until_utc.is_some_and(|u| occ_start > u) {
                        return false;
                    }
                    count_seen += 1;
                    if rule.count.is_some_and(|c| count_seen > c) {
                        return false;
                    }
                    if d > window_end_day {
                        return false;
                    }
                    if !is_excluded(occ_start) {
                        let occ_end = make_end(occ_local, occ_start);
                        if overlaps(occ_start, occ_end, from, to) && seen_starts.insert(occ_start) {
                            if starts.len() >= max_occ {
                                *uncertain_flag = true;
                                return false;
                            }
                            starts.push((occ_start, occ_end));
                        }
                    }
                    true
                };

                match rule.freq {
                    Freq::Daily => {
                        let mut day = start_day;
                        if rule.count.is_none() && window_start_day > start_day {
                            let jump = (window_start_day - start_day) / rule.interval;
                            day = start_day + jump * rule.interval;
                        }
                        while !stopped && day <= window_end_day {
                            if steps >= max_steps {
                                uncertain = true;
                                break;
                            }
                            steps += 1;
                            let (y, m, dom) = civil(day);
                            let month_ok = rule.by_month.is_empty() || rule.by_month.contains(&m);
                            let dom_ok = rule.by_month_day.is_empty() || {
                                let dim = days_in(y, m) as i32;
                                rule.by_month_day.iter().any(|&md| {
                                    let target = if md > 0 { md } else { dim + 1 + md };
                                    target == dom as i32
                                })
                            };
                            let wd_ok = rule.by_day.is_empty()
                                || rule.by_day.iter().any(|bd| bd.weekday == weekday_of(day));
                            if month_ok && dom_ok && wd_ok {
                                let days_out = apply_bysetpos(vec![day], &rule.by_set_pos);
                                for d in days_out {
                                    if !visit_day(d, &mut steps, &mut uncertain) {
                                        stopped = true;
                                        break;
                                    }
                                }
                            }
                            day += rule.interval;
                        }
                    }
                    Freq::Weekly => {
                        let start_wd = weekday_of(start_day);
                        let week_offset = (start_wd + 7 - rule.wkst) % 7;
                        let base_week = start_day - week_offset as i64;
                        let mut week = base_week;
                        let step = 7 * rule.interval;
                        if rule.count.is_none() && window_start_day > base_week + 7 {
                            let jump = (window_start_day - base_week) / step;
                            week = base_week + jump * step;
                        }
                        while !stopped && week <= window_end_day {
                            if steps >= max_steps {
                                uncertain = true;
                                break;
                            }
                            steps += 1;
                            let mut candidates: Vec<i64> = if rule.by_day.is_empty() {
                                vec![week + week_offset as i64]
                            } else {
                                (0..7)
                                    .map(|i| week + i)
                                    .filter(|&d| {
                                        rule.by_day.iter().any(|bd| bd.weekday == weekday_of(d))
                                    })
                                    .collect()
                            };
                            candidates.retain(|&d| {
                                let (y, m, dom) = civil(d);
                                if !rule.by_month.is_empty() && !rule.by_month.contains(&m) {
                                    return false;
                                }
                                if !rule.by_month_day.is_empty() {
                                    let dim = days_in(y, m) as i32;
                                    let ok = rule.by_month_day.iter().any(|&md| {
                                        let target = if md > 0 { md } else { dim + 1 + md };
                                        target == dom as i32
                                    });
                                    if !ok {
                                        return false;
                                    }
                                }
                                true
                            });
                            for d in apply_bysetpos(candidates, &rule.by_set_pos) {
                                if !visit_day(d, &mut steps, &mut uncertain) {
                                    stopped = true;
                                    break;
                                }
                            }
                            week += step;
                        }
                    }
                    Freq::Monthly => {
                        let start_ym = start_year as i64 * 12 + (start_month as i64 - 1);
                        let mut ym = start_ym;
                        if rule.count.is_none() && window_start_day > start_day {
                            let (wy, wm, _) = civil(window_start_day);
                            let win_ym = wy as i64 * 12 + (wm as i64 - 1);
                            if win_ym > start_ym {
                                let jump = (win_ym - start_ym) / rule.interval;
                                ym = start_ym + jump * rule.interval;
                            }
                        }
                        let (end_y, end_m, _) = civil(window_end_day);
                        let end_ym = end_y as i64 * 12 + (end_m as i64 - 1);
                        while !stopped && ym <= end_ym {
                            if steps >= max_steps {
                                uncertain = true;
                                break;
                            }
                            steps += 1;
                            let y = ym.div_euclid(12) as i32;
                            let m = (ym.rem_euclid(12) + 1) as u32;
                            if rule.by_month.is_empty() || rule.by_month.contains(&m) {
                                let candidates = month_candidate_days(
                                    y,
                                    m,
                                    start_dom,
                                    &rule.by_month_day,
                                    &rule.by_day,
                                );
                                for d in apply_bysetpos(candidates, &rule.by_set_pos) {
                                    if !visit_day(d, &mut steps, &mut uncertain) {
                                        stopped = true;
                                        break;
                                    }
                                }
                            }
                            ym += rule.interval;
                        }
                    }
                    Freq::Yearly => {
                        let mut y = start_year as i64;
                        let (end_y, _, _) = civil(window_end_day);
                        if rule.count.is_none() && window_start_day > start_day {
                            let (wy, _, _) = civil(window_start_day);
                            if wy as i64 > y {
                                let jump = (wy as i64 - y) / rule.interval;
                                y += jump * rule.interval;
                            }
                        }
                        while !stopped && y <= end_y as i64 && y <= 9999 {
                            if steps >= max_steps {
                                uncertain = true;
                                break;
                            }
                            steps += 1;
                            let yi = y as i32;
                            let yearly_byday = rule.by_month.is_empty()
                                && rule.by_month_day.is_empty()
                                && !rule.by_day.is_empty();
                            let candidates: Vec<i64> = if yearly_byday {
                                let first = days(yi, 1, 1);
                                let last = days(yi, 12, 31);
                                let first_wd = weekday_of(first);
                                let mut ys = Vec::new();
                                for bd in &rule.by_day {
                                    let shift = (bd.weekday + 7 - first_wd) % 7;
                                    let first_hit = first + shift as i64;
                                    match bd.ord {
                                        None => {
                                            let mut d = first_hit;
                                            while d <= last {
                                                ys.push(d);
                                                d += 7;
                                            }
                                        }
                                        Some(n) if n > 0 => {
                                            let d = first_hit + 7 * (n as i64 - 1);
                                            if d <= last {
                                                ys.push(d);
                                            }
                                        }
                                        Some(n) => {
                                            let count = (last - first_hit) / 7 + 1;
                                            let from_end = n.unsigned_abs() as i64;
                                            if from_end <= count {
                                                ys.push(first_hit + 7 * (count - from_end));
                                            }
                                        }
                                    }
                                }
                                ys.sort_unstable();
                                ys.dedup();
                                ys
                            } else {
                                let months: Vec<u32> = if !rule.by_month.is_empty() {
                                    rule.by_month.clone()
                                } else {
                                    vec![start_month]
                                };
                                let mut ys = Vec::new();
                                for m in months {
                                    ys.extend(month_candidate_days(
                                        yi,
                                        m,
                                        start_dom,
                                        &rule.by_month_day,
                                        &rule.by_day,
                                    ));
                                }
                                ys.sort_unstable();
                                ys.dedup();
                                ys
                            };
                            for d in apply_bysetpos(candidates, &rule.by_set_pos) {
                                if !visit_day(d, &mut steps, &mut uncertain) {
                                    stopped = true;
                                    break;
                                }
                            }
                            y += rule.interval;
                        }
                    }
                }
                if !dtstart_handled
                    && !is_excluded(base.start)
                    && overlaps(base.start, base.end, from, to)
                    && seen_starts.insert(base.start)
                {
                    if starts.len() < max_occ {
                        starts.push((base.start, base.end));
                    } else {
                        uncertain = true;
                    }
                }
            }
        }
    } else if !is_excluded(base.start) && overlaps(base.start, base.end, from, to) {
        // No RRULE (only RDATE): include DTSTART itself if not excluded.
        if seen_starts.insert(base.start) && starts.len() < max_occ {
            starts.push((base.start, base.end));
        }
    }

    // Add any RDATEs (unless excluded or overridden).
    for l in ev.iter().filter(|l| l.name == "RDATE") {
        let param_tz = l.param("TZID");
        for part in l.value.split(',') {
            if let Some((occ_start, _, _)) = resolve_value_time(part, param_tz, zones) {
                if !is_excluded(occ_start) {
                    let occ_end = occ_start + utc_duration;
                    if overlaps(occ_start, occ_end, from, to) && seen_starts.insert(occ_start) {
                        if starts.len() >= max_occ {
                            uncertain = true;
                            break;
                        }
                        starts.push((occ_start, occ_end));
                    }
                }
            }
        }
    }

    starts.sort_unstable_by_key(|&(s, _)| s);
    let out = starts
        .into_iter()
        .map(|(start, end)| Occurrence {
            uid: base.uid.clone(),
            summary: base.summary.clone(),
            start,
            end,
            all_day: base.all_day,
            floating: base.floating,
            transparent: base.transparent,
        })
        .collect();
    (out, steps, uncertain)
}

/// How often an .ics feed asks to be read again, in seconds: its
/// REFRESH-INTERVAL (RFC 7986), or the older X-PUBLISHED-TTL.
pub fn refresh_interval(ics: &str) -> Option<i64> {
    let head: Vec<Line> = lines(ics)
        .into_iter()
        .take_while(|l| !(l.name == "BEGIN" && l.value.trim().eq_ignore_ascii_case("VEVENT")))
        .collect();
    ["REFRESH-INTERVAL", "X-PUBLISHED-TTL"]
        .iter()
        .find_map(|name| head.iter().find(|l| l.name == *name))
        .and_then(|l| duration(&l.value))
        .filter(|s| *s > 0)
}

/// The calendar's name an .ics feed gives itself (X-WR-CALNAME).
pub fn calendar_name(ics: &str) -> Option<String> {
    lines(ics)
        .into_iter()
        .take_while(|l| !(l.name == "BEGIN" && l.value.trim().eq_ignore_ascii_case("VEVENT")))
        .find(|l| l.name == "X-WR-CALNAME")
        .map(|l| text(&l.value))
        .filter(|n| !n.trim().is_empty())
}

fn event(all: &[Line], zones: &[Zone], event: &[Line]) -> Option<Invite> {
    let method = all
        .iter()
        .find(|l| l.name == "METHOD")
        .map(|l| l.value.trim().to_ascii_uppercase());
    let get = |name: &str| event.iter().find(|l| l.name == name);
    let uid = get("UID").map(|l| l.value.trim().to_owned())?;
    let cancelled = get("STATUS").is_some_and(|l| l.value.trim().eq_ignore_ascii_case("CANCELLED"));
    let method = match method.as_deref() {
        Some("CANCEL") => Method::Cancel,
        _ if cancelled => Method::Cancel,
        Some("REPLY") => Method::Reply,
        Some("REQUEST") => Method::Request,
        _ => Method::Publish,
    };
    let when = |l: &Line| -> Option<(i64, bool, bool)> {
        let (local, date, utc) = date_time(&l.value)?;
        if date || utc {
            return Some((local, date, !utc && !date));
        }
        let zone = l
            .param("TZID")
            .and_then(|id| zones.iter().find(|z| z.id == id));
        match zone.and_then(|z| z.offset_at(local)) {
            Some(offset) => Some((local - offset, false, false)),
            None => Some((local, false, true)),
        }
    };
    let (start, all_day, start_floating) = get("DTSTART").and_then(when)?;
    let all_day = all_day || get("DTSTART").and_then(|l| l.param("VALUE")) == Some("DATE");
    let end = match get("DTEND").and_then(when) {
        Some((end, _, _)) => end,
        None => match get("DURATION").and_then(|l| duration(&l.value)) {
            Some(d) => start + d,
            None if all_day => start + 86_400,
            None => start,
        },
    };
    Some(Invite {
        method,
        uid,
        sequence: get("SEQUENCE")
            .and_then(|l| l.value.trim().parse().ok())
            .unwrap_or(0),
        summary: get("SUMMARY").map(|l| text(&l.value)).unwrap_or_default(),
        location: get("LOCATION").map(|l| text(&l.value)).unwrap_or_default(),
        start,
        end: end.max(start),
        all_day,
        floating: start_floating || all_day,
        repeats: get("RRULE").is_some() || get("RDATE").is_some(),
        rrule: get("RRULE")
            .map(|l| l.value.trim().to_owned())
            .filter(|s| !s.is_empty()),
        organizer: get("ORGANIZER").map(person),
        attendees: event
            .iter()
            .filter(|l| l.name == "ATTENDEE")
            .map(person)
            .collect(),
        transparent: get("TRANSP")
            .is_some_and(|l| l.value.trim().eq_ignore_ascii_case("TRANSPARENT")),
    })
}

/// The lines inside each VEVENT, without nested components.
fn event_lines(all: &[Line]) -> Vec<Vec<Line>> {
    let mut events = Vec::new();
    let mut current: Option<Vec<Line>> = None;
    let mut depth = 0;
    for l in all {
        let begin = l.name == "BEGIN";
        let end = l.name == "END";
        let vevent = l.value.trim().eq_ignore_ascii_case("VEVENT");
        match &mut current {
            None if begin && vevent => {
                current = Some(Vec::new());
                depth = 0;
            }
            None => {}
            Some(_) if end && depth == 0 => events.extend(current.take()),
            Some(_) if begin => depth += 1,
            Some(_) if end => depth -= 1,
            Some(out) if depth == 0 => out.push(l.clone()),
            Some(_) => {}
        }
    }
    events.extend(current);
    events
}

/// A STANDARD or DAYLIGHT block being read: its onset, its offset, and the
/// yearly rule (month, weekday position, weekday) that moves it.
type ZonePart = (Option<i64>, Option<i64>, Option<(u32, i32, u32)>);

fn zones(all: &[Line]) -> Vec<Zone> {
    let mut zones = Vec::new();
    let mut zone: Option<Zone> = None;
    let mut part: Option<ZonePart> = None;
    for l in all {
        let value = l.value.trim();
        match (l.name.as_str(), value.to_ascii_uppercase().as_str()) {
            ("BEGIN", "VTIMEZONE") => zone = Some(Zone::default()),
            ("END", "VTIMEZONE") => {
                if let Some(z) = zone.take() {
                    if zones.len() < MAX_ZONES {
                        zones.push(z);
                    }
                }
            }
            ("BEGIN", "STANDARD" | "DAYLIGHT") if zone.is_some() => part = Some((None, None, None)),
            ("END", "STANDARD" | "DAYLIGHT") => {
                if let (Some(z), Some((Some(start), Some(offset), rule))) = (&mut zone, part.take())
                {
                    let obs = Observance {
                        start,
                        offset,
                        rule,
                    };
                    if z.observances.len() < MAX_OBSERVANCES {
                        z.observances.push(obs);
                    } else {
                        // Keep the 64 latest observances by DTSTART so old-to-new
                        // VTIMEZONE blocks (e.g. 1980-2037) preserve current DST rules.
                        z.truncated = true;
                        if let Some((min_idx, min_obs)) = z
                            .observances
                            .iter()
                            .enumerate()
                            .min_by_key(|(_, o)| o.start)
                        {
                            if obs.start > min_obs.start {
                                z.observances[min_idx] = obs;
                            }
                        }
                    }
                }
            }
            ("TZID", _) if part.is_none() => {
                if let Some(z) = &mut zone {
                    z.id = value.to_owned();
                }
            }
            ("DTSTART", _) => {
                if let Some(p) = &mut part {
                    p.0 = date_time(value).map(|(at, _, _)| at);
                }
            }
            ("TZOFFSETTO", _) => {
                if let Some(p) = &mut part {
                    p.1 = utc_offset(value);
                }
            }
            ("RRULE", _) => {
                if let Some(p) = &mut part {
                    p.2 = rule(value);
                }
            }
            _ => {}
        }
    }
    zones
}

/// Octets a folded line may hold: RFC 5545 allows 75, and two fewer keep
/// every line, with its CRLF, short enough to travel as plain 7bit or 8bit.
const FOLD: usize = 73;

/// Folds a content line at [`FOLD`] octets, never inside a character.
pub(crate) fn fold(line: &str) -> String {
    let mut out = String::with_capacity(line.len() + line.len() / 70 * 3);
    let mut used = 0;
    for c in line.chars() {
        let n = c.len_utf8();
        if used + n > FOLD {
            out.push_str("\r\n ");
            used = 1;
        }
        out.push(c);
        used += n;
    }
    out.push_str("\r\n");
    out
}

/// Unix seconds as an iCalendar UTC time.
pub(crate) fn stamp(unix: i64) -> String {
    let (y, m, d) = civil(unix.div_euclid(86_400));
    let s = unix.rem_euclid(86_400);
    format!(
        "{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z",
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

/// The REPLY that answers an invite as `me`, to send to its organizer.
/// None when the text holds no event to answer.
pub fn reply(ics: &str, me_name: &str, me_email: &str, answer: Answer, now: i64) -> Option<String> {
    let all = lines(ics);
    let event = event_lines(&all).into_iter().next()?;
    let invite = parse(ics)?;
    invite.organizer.as_ref()?;
    let copied = [
        "UID",
        "SEQUENCE",
        "RECURRENCE-ID",
        "DTSTART",
        "DTEND",
        "DURATION",
        "SUMMARY",
        "ORGANIZER",
    ];
    // The address the invite was sent to, which may be an alias.
    let email = invite
        .attendee(me_email)
        .map(|a| a.email.clone())
        .unwrap_or_else(|| me_email.trim().to_owned());
    let mut out = String::new();
    for l in [
        "BEGIN:VCALENDAR",
        "PRODID:-//Piuma Mail//EN",
        "VERSION:2.0",
        "METHOD:REPLY",
    ] {
        out.push_str(&fold(l));
    }
    // The zones the copied times name.
    let mut inside = false;
    for l in &all {
        let begin = l.name == "BEGIN" && l.value.trim().eq_ignore_ascii_case("VTIMEZONE");
        if begin {
            inside = true;
        }
        if inside {
            out.push_str(&fold(&l.raw));
        }
        if l.name == "END" && l.value.trim().eq_ignore_ascii_case("VTIMEZONE") {
            inside = false;
        }
    }
    out.push_str(&fold("BEGIN:VEVENT"));
    for name in copied {
        if let Some(l) = event.iter().find(|l| l.name == name) {
            out.push_str(&fold(&l.raw));
        }
    }
    out.push_str(&fold(&format!("DTSTAMP:{}", stamp(now))));
    let name = me_name.trim();
    let cn = if name.is_empty() {
        String::new()
    } else {
        format!(";CN=\"{}\"", name.replace('"', "'"))
    };
    out.push_str(&fold(&format!(
        "ATTENDEE;PARTSTAT={}{cn}:mailto:{email}",
        answer.partstat()
    )));
    out.push_str(&fold("END:VEVENT"));
    out.push_str(&fold("END:VCALENDAR"));
    Some(out)
}

/// The invite as an event to keep in your own calendar: without its
/// METHOD, with your answer on your attendee line.
pub fn for_calendar(ics: &str, me_email: &str, answer: Answer) -> Option<String> {
    let invite = parse(ics)?;
    let email = invite
        .attendee(me_email)
        .map(|a| a.email.clone())
        .unwrap_or_else(|| me_email.trim().to_owned());
    let mut out = String::new();
    for l in lines(ics) {
        if l.name == "METHOD" {
            continue;
        }
        if l.name == "ATTENDEE" && address(&l.value).eq_ignore_ascii_case(&email) {
            let mut line = String::from("ATTENDEE");
            for (k, v) in &l.params {
                if k.eq_ignore_ascii_case("PARTSTAT") || k.eq_ignore_ascii_case("RSVP") {
                    continue;
                }
                if v.contains([':', ';', ',']) {
                    line.push_str(&format!(";{k}=\"{}\"", v.replace('"', "'")));
                } else {
                    line.push_str(&format!(";{k}={v}"));
                }
            }
            line.push_str(&format!(
                ";PARTSTAT={}:{}",
                answer.partstat(),
                l.value.trim()
            ));
            out.push_str(&fold(&line));
        } else {
            out.push_str(&fold(&l.raw));
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_weekday_rule_cut_inside_a_character_is_ignored() {
        // Two bytes from the end falls inside "€".
        assert_eq!(by_day("1\u{20ac}"), None);
        assert_eq!(by_day("\u{e9}"), None);
        assert_eq!(by_day("-1SU"), Some((-1, 0)));
        assert_eq!(by_day("2mo"), Some((2, 1)));
    }

    const GOOGLE: &str = "BEGIN:VCALENDAR\r\n\
PRODID:-//Google Inc//Google Calendar 70.9054//EN\r\n\
VERSION:2.0\r\n\
METHOD:REQUEST\r\n\
BEGIN:VTIMEZONE\r\n\
TZID:Europe/Rome\r\n\
BEGIN:DAYLIGHT\r\n\
TZOFFSETFROM:+0100\r\n\
TZOFFSETTO:+0200\r\n\
DTSTART:19700329T020000\r\n\
RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\r\n\
END:DAYLIGHT\r\n\
BEGIN:STANDARD\r\n\
TZOFFSETFROM:+0200\r\n\
TZOFFSETTO:+0100\r\n\
DTSTART:19701025T030000\r\n\
RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r\n\
END:STANDARD\r\n\
END:VTIMEZONE\r\n\
BEGIN:VEVENT\r\n\
DTSTART;TZID=Europe/Rome:20261023T150000\r\n\
DTEND;TZID=Europe/Rome:20261023T160000\r\n\
DTSTAMP:20261020T081200Z\r\n\
ORGANIZER;CN=Giulia Ferri:mailto:giulia@studioferri.it\r\n\
UID:casa-neri-42@google.com\r\n\
ATTENDEE;CUTYPE=INDIVIDUAL;ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;CN=\"Neri, Matteo\";X-NUM-GUESTS=0:mailto:matteo@studio.it\r\n\
ATTENDEE;PARTSTAT=ACCEPTED;CN=Luca Conti:mailto:luca@studio.it\r\n\
SEQUENCE:2\r\n\
SUMMARY:Casa Neri project review\r\n\
LOCATION:Studio Ferri\\, via Solferino 12\r\n\
DESCRIPTION:Let's go over the boards together before sending them to the cl\r\n\
 ient.\r\n\
BEGIN:VALARM\r\n\
ACTION:DISPLAY\r\n\
TRIGGER:-P0DT0H30M0S\r\n\
END:VALARM\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

    fn at(y: i32, mo: u32, d: u32, h: i64, mi: i64) -> i64 {
        days(y, mo, d) * 86_400 + h * 3600 + mi * 60
    }

    #[test]
    fn an_invite_is_read_in_its_own_time_zone() {
        let i = parse(GOOGLE).unwrap();
        assert_eq!(i.method, Method::Request);
        assert_eq!(i.uid, "casa-neri-42@google.com");
        assert_eq!(i.sequence, 2);
        assert_eq!(i.summary, "Casa Neri project review");
        assert_eq!(i.location, "Studio Ferri, via Solferino 12");
        // 15:00 in Rome in October (still summer time) is 13:00 UTC.
        assert_eq!(i.start, at(2026, 10, 23, 13, 0));
        assert_eq!(i.end, at(2026, 10, 23, 14, 0));
        assert!(!i.all_day && !i.floating && !i.repeats);
        let org = i.organizer.as_ref().unwrap();
        assert_eq!(
            (org.name.as_str(), org.email.as_str()),
            ("Giulia Ferri", "giulia@studioferri.it")
        );
        assert_eq!(i.attendees.len(), 2);
        let me = i.attendee("Matteo@Studio.it").unwrap();
        assert_eq!((me.name.as_str(), me.answer), ("Neri, Matteo", None));
        assert_eq!(i.attendees[1].answer, Some(Answer::Accepted));
    }

    #[test]
    fn winter_time_after_the_last_sunday_of_october() {
        let ics = GOOGLE.replace("20261023T150000", "20261026T150000");
        // October 25, 2026 is the last Sunday: from then on Rome is +01:00.
        assert_eq!(parse(&ics).unwrap().start, at(2026, 10, 26, 14, 0));
        let ics = GOOGLE.replace("20261023T150000", "20260328T150000");
        assert_eq!(parse(&ics).unwrap().start, at(2026, 3, 28, 14, 0));
        let ics = GOOGLE.replace("20261023T150000", "20260330T150000");
        assert_eq!(parse(&ics).unwrap().start, at(2026, 3, 30, 13, 0));
    }

    #[test]
    fn utc_dates_durations_and_cancels() {
        let ics = "BEGIN:VCALENDAR\nMETHOD:CANCEL\nBEGIN:VEVENT\nUID:a\n\
DTSTART:20261101T090000Z\nDURATION:PT1H30M\nSUMMARY:Standup\nRRULE:FREQ=DAILY\nEND:VEVENT\nEND:VCALENDAR\n";
        let i = parse(ics).unwrap();
        assert_eq!(i.method, Method::Cancel);
        assert_eq!(i.start, at(2026, 11, 1, 9, 0));
        assert_eq!(i.end, at(2026, 11, 1, 10, 30));
        assert!(i.repeats && !i.floating);

        let day = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:b\nDTSTART;VALUE=DATE:20261224\n\
SUMMARY:Holidays\nEND:VEVENT\nEND:VCALENDAR\n";
        let i = parse(day).unwrap();
        assert_eq!(i.method, Method::Publish);
        assert!(i.all_day && i.floating);
        assert_eq!(i.end - i.start, 86_400);

        let unknown = "BEGIN:VCALENDAR\nMETHOD:REQUEST\nBEGIN:VEVENT\nUID:c\n\
DTSTART;TZID=W. Europe Standard Time:20261023T150000\nEND:VEVENT\nEND:VCALENDAR\n";
        let i = parse(unknown).unwrap();
        assert!(i.floating);
        assert_eq!(i.start, at(2026, 10, 23, 15, 0));
        assert!(parse("BEGIN:VCALENDAR\nEND:VCALENDAR\n").is_none());
    }

    #[test]
    fn the_reply_answers_as_the_address_invited() {
        let now = at(2026, 10, 20, 9, 0);
        let r = reply(
            GOOGLE,
            "Matteo Neri",
            "matteo@STUDIO.it",
            Answer::Accepted,
            now,
        )
        .unwrap();
        assert!(r.contains("METHOD:REPLY\r\n"));
        assert!(r.contains("UID:casa-neri-42@google.com\r\n"));
        assert!(r.contains("SEQUENCE:2\r\n"));
        assert!(r.contains("DTSTART;TZID=Europe/Rome:20261023T150000\r\n"));
        assert!(r.contains("ORGANIZER;CN=Giulia Ferri:mailto:giulia@studioferri.it\r\n"));
        assert!(
            r.contains("ATTENDEE;PARTSTAT=ACCEPTED;CN=\"Matteo Neri\":mailto:matteo@studio.it\r\n")
        );
        assert!(r.contains("DTSTAMP:20261020T090000Z\r\n"));
        assert!(r.contains("BEGIN:VTIMEZONE\r\nTZID:Europe/Rome\r\n"));
        assert!(!r.contains("VALARM") && !r.contains("luca@"));
        assert!(r.lines().all(|l| l.len() <= FOLD));
        // Nothing to answer without an organizer.
        let none = GOOGLE.replace(
            "ORGANIZER;CN=Giulia Ferri:mailto:giulia@studioferri.it\r\n",
            "",
        );
        assert!(reply(&none, "", "m@x.it", Answer::Declined, now).is_none());
    }

    #[test]
    fn long_lines_fold_between_characters() {
        let line = format!("SUMMARY:{}", "è".repeat(60));
        let folded = fold(&line);
        assert!(folded.split("\r\n").all(|l| l.len() <= FOLD));
        let back: String = folded.split("\r\n ").collect::<Vec<_>>().join("");
        assert_eq!(back.trim_end(), line);
    }

    #[test]
    fn a_feed_says_how_often_to_read_it_again() {
        let head = |h: &str| {
            format!(
                "BEGIN:VCALENDAR\r\n{h}BEGIN:VEVENT\r\nUID:a\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
            )
        };
        assert_eq!(
            refresh_interval(&head("REFRESH-INTERVAL;VALUE=DURATION:P1D\r\n")),
            Some(86_400)
        );
        assert_eq!(
            refresh_interval(&head("X-PUBLISHED-TTL:PT6H\r\n")),
            Some(6 * 3600)
        );
        assert_eq!(refresh_interval(&head("")), None);
        assert_eq!(refresh_interval(&head("X-PUBLISHED-TTL:PT0S\r\n")), None);
    }

    #[test]
    fn a_calendar_holds_many_events_and_an_accepted_invite_loses_its_method() {
        let feed = "BEGIN:VCALENDAR\r\nX-WR-CALNAME:Italian holidays\r\n\
            BEGIN:VEVENT\r\nUID:a\r\nDTSTART;VALUE=DATE:20261101\r\nSUMMARY:All Saints\r\nTRANSP:TRANSPARENT\r\nEND:VEVENT\r\n\
            BEGIN:VEVENT\r\nUID:b\r\nDTSTART:20261208T090000Z\r\nDTEND:20261208T100000Z\r\nSUMMARY:Call\r\n\
            BEGIN:VALARM\r\nTRIGGER:-PT5M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let all = events(feed);
        assert_eq!(all.len(), 2);
        assert!(all[0].all_day && all[0].transparent);
        assert_eq!(all[1].summary, "Call");
        assert!(!all[1].transparent);
        assert_eq!(calendar_name(feed).as_deref(), Some("Italian holidays"));

        let invite = "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:x\r\n\
            DTSTART:20261023T130000Z\r\nORGANIZER:mailto:giulia@example.org\r\n\
            ATTENDEE;CN=Teo;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:Teo@Example.org\r\n\
            END:VEVENT\r\nEND:VCALENDAR\r\n";
        let kept = for_calendar(invite, "teo@example.org", Answer::Accepted).unwrap();
        assert!(!kept.contains("METHOD"));
        assert!(kept.contains("ATTENDEE;CN=Teo;PARTSTAT=ACCEPTED:mailto:Teo@Example.org\r\n"));
        assert!(kept.contains("UID:x\r\n"));
    }

    #[test]
    fn expands_daily_weekly_monthly_and_yearly_rrules_with_exdate_and_rdate() {
        // Weekly standup created years ago (fast-forward path, no COUNT):
        // Mon/Wed/Fri every 2 weeks starting 2024-01-01, with one EXDATE and one RDATE.
        let ics = "BEGIN:VCALENDAR\r\n\
            BEGIN:VEVENT\r\n\
            UID:standup@google.com\r\n\
            DTSTART:20240101T090000Z\r\n\
            DTEND:20240101T093000Z\r\n\
            SUMMARY:Team standup\r\n\
            RRULE:FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,WE,FR\r\n\
            EXDATE:20261014T090000Z\r\n\
            RDATE:20261015T090000Z\r\n\
            END:VEVENT\r\n\
            END:VCALENDAR\r\n";
        // Week of 2026-10-12 (Monday): 2024-01-01 -> 2026-10-12 is 1015 days = 145 weeks (odd!),
        // so the even-interval week is 2026-10-19 (146 weeks).
        // Let's check 2026-10-12..2026-10-25!
        let from = at(2026, 10, 12, 0, 0);
        let to = at(2026, 10, 25, 0, 0);
        let got = events_in(ics, from, to);
        let starts: Vec<i64> = got.iter().map(|e| e.start).collect();
        // RDATE on Thu Oct 15 + Mon Oct 19, Wed Oct 21, Fri Oct 23.
        assert_eq!(
            starts,
            vec![
                at(2026, 10, 15, 9, 0),
                at(2026, 10, 19, 9, 0),
                at(2026, 10, 21, 9, 0),
                at(2026, 10, 23, 9, 0),
            ]
        );

        // EXDATE suppresses an actual occurrence on Wed Oct 21.
        let ics_ex = ics.replace("EXDATE:20261014T090000Z", "EXDATE:20261021T090000Z");
        let starts_ex: Vec<i64> = events_in(&ics_ex, from, to)
            .iter()
            .map(|e| e.start)
            .collect();
        assert_eq!(
            starts_ex,
            vec![
                at(2026, 10, 15, 9, 0),
                at(2026, 10, 19, 9, 0),
                at(2026, 10, 23, 9, 0),
            ]
        );

        // Monthly by ordinal BYDAY (-1FR = last Friday) + COUNT, and BYMONTHDAY (-1 = last day).
        let monthly = "BEGIN:VCALENDAR\r\n\
            BEGIN:VEVENT\r\nUID:m1\r\nDTSTART:20260130T140000Z\r\nDTEND:20260130T150000Z\r\n\
            SUMMARY:Retro\r\nRRULE:FREQ=MONTHLY;BYDAY=-1FR;COUNT=3\r\nEND:VEVENT\r\n\
            BEGIN:VEVENT\r\nUID:m2\r\nDTSTART:20260131T100000Z\r\nDTEND:20260131T110000Z\r\n\
            SUMMARY:Month end\r\nRRULE:FREQ=MONTHLY;BYMONTHDAY=-1;UNTIL=20260331T235959Z\r\nEND:VEVENT\r\n\
            END:VCALENDAR\r\n";
        let got = events_in(monthly, at(2026, 1, 1, 0, 0), at(2026, 5, 1, 0, 0));
        let m1: Vec<i64> = got
            .iter()
            .filter(|e| e.uid == "m1")
            .map(|e| e.start)
            .collect();
        let m2: Vec<i64> = got
            .iter()
            .filter(|e| e.uid == "m2")
            .map(|e| e.start)
            .collect();
        // Last Fridays of Jan, Feb, Mar 2026: Jan 30, Feb 27, Mar 27.
        assert_eq!(
            m1,
            vec![
                at(2026, 1, 30, 14, 0),
                at(2026, 2, 27, 14, 0),
                at(2026, 3, 27, 14, 0),
            ]
        );
        // Last days of Jan, Feb, Mar 2026: Jan 31, Feb 28, Mar 31.
        assert_eq!(
            m2,
            vec![
                at(2026, 1, 31, 10, 0),
                at(2026, 2, 28, 10, 0),
                at(2026, 3, 31, 10, 0),
            ]
        );

        // Yearly + Daily + RECURRENCE-ID override (moved) and cancellation.
        let yearly = "BEGIN:VCALENDAR\r\n\
            BEGIN:VEVENT\r\nUID:y1\r\nDTSTART:20251015T080000Z\r\nDTEND:20251015T090000Z\r\n\
            SUMMARY:Annual\r\nRRULE:FREQ=YEARLY\r\nEND:VEVENT\r\n\
            BEGIN:VEVENT\r\nUID:d1\r\nDTSTART:20261010T100000Z\r\nDTEND:20261010T110000Z\r\n\
            SUMMARY:Daily\r\nRRULE:FREQ=DAILY;COUNT=3\r\nEND:VEVENT\r\n\
            BEGIN:VEVENT\r\nUID:d1\r\nRECURRENCE-ID:20261011T100000Z\r\n\
            DTSTART:20261011T150000Z\r\nDTEND:20261011T160000Z\r\nSUMMARY:Daily moved\r\nEND:VEVENT\r\n\
            BEGIN:VEVENT\r\nUID:d1\r\nRECURRENCE-ID:20261012T100000Z\r\n\
            DTSTART:20261012T100000Z\r\nDTEND:20261012T110000Z\r\nSTATUS:CANCELLED\r\nEND:VEVENT\r\n\
            END:VCALENDAR\r\n";
        let got = events_in(yearly, at(2026, 10, 1, 0, 0), at(2026, 11, 1, 0, 0));
        let y1: Vec<i64> = got
            .iter()
            .filter(|e| e.uid == "y1")
            .map(|e| e.start)
            .collect();
        let d1: Vec<(i64, &str)> = got
            .iter()
            .filter(|e| e.uid == "d1")
            .map(|e| (e.start, e.summary.as_str()))
            .collect();
        assert_eq!(y1, vec![at(2026, 10, 15, 8, 0)]);
        assert_eq!(
            d1,
            vec![
                (at(2026, 10, 10, 10, 0), "Daily"),
                (at(2026, 10, 11, 15, 0), "Daily moved"),
            ]
        );
    }

    #[test]
    fn rrule_expansion_preserves_local_time_across_dst_and_bounds_occurrences() {
        // Weekly 15:00 Europe/Rome across the Oct 25, 2026 DST switch:
        // Oct 23 (CEST +0200) -> 13:00 UTC; Oct 30 (CET +0100) -> 14:00 UTC.
        let ics = GOOGLE.replace(
            "SUMMARY:Casa Neri project review\r\n",
            "SUMMARY:Casa Neri project review\r\nRRULE:FREQ=WEEKLY\r\n",
        );
        let got = events_in(&ics, at(2026, 10, 20, 0, 0), at(2026, 11, 1, 0, 0));
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].start, at(2026, 10, 23, 13, 0));
        assert_eq!(got[0].end, at(2026, 10, 23, 14, 0));
        assert_eq!(got[1].start, at(2026, 10, 30, 14, 0));
        assert_eq!(got[1].end, at(2026, 10, 30, 15, 0));

        // Pathological 100-year daily window is safely capped and marked uncertain.
        let huge = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:big\r\n\
            DTSTART:20260101T090000Z\r\nDTEND:20260101T100000Z\r\n\
            RRULE:FREQ=DAILY\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let capped = expand_in(huge, at(2026, 1, 1, 0, 0), at(2036, 1, 1, 0, 0));
        assert_eq!(capped.occurrences.len(), MAX_EVENT_OCCURRENCES);
        assert!(capped.uncertain);
    }

    #[test]
    fn bysetpos_and_malformed_or_unsupported_rrules_behave_safely() {
        // BYSETPOS=-1: last weekday (Mon-Fri) of each month.
        // Jan 2026 -> Fri Jan 30; Feb 2026 -> Fri Feb 27; Mar 2026 -> Tue Mar 31.
        let last_weekday = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:lw\r\n\
            DTSTART:20260130T160000Z\r\nDTEND:20260130T170000Z\r\nSUMMARY:Close\r\n\
            RRULE:FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1;COUNT=3\r\n\
            END:VEVENT\r\nEND:VCALENDAR\r\n";
        let res = expand_in(last_weekday, at(2026, 1, 1, 0, 0), at(2026, 5, 1, 0, 0));
        assert!(!res.uncertain);
        let starts: Vec<i64> = res.occurrences.iter().map(|o| o.start).collect();
        assert_eq!(
            starts,
            vec![
                at(2026, 1, 30, 16, 0),
                at(2026, 2, 27, 16, 0),
                at(2026, 3, 31, 16, 0),
            ]
        );

        // BYSETPOS=1: first Thursday of each month (Jan 1, Feb 5, Mar 5 2026).
        let first_thu = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:ft\r\n\
            DTSTART:20260101T100000Z\r\nDTEND:20260101T110000Z\r\nSUMMARY:Board\r\n\
            RRULE:FREQ=MONTHLY;BYDAY=TH;BYSETPOS=1;COUNT=3\r\n\
            END:VEVENT\r\nEND:VCALENDAR\r\n";
        let res = expand_in(first_thu, at(2026, 1, 1, 0, 0), at(2026, 5, 1, 0, 0));
        assert!(!res.uncertain);
        let starts: Vec<i64> = res.occurrences.iter().map(|o| o.start).collect();
        assert_eq!(
            starts,
            vec![
                at(2026, 1, 1, 10, 0),
                at(2026, 2, 5, 10, 0),
                at(2026, 3, 5, 10, 0),
            ]
        );

        // Malformed / unsupported RRULEs keep DTSTART and set uncertain = true (never repeat forever, never drop DTSTART).
        for bad_rule in [
            "FREQ=DAILY;INTERVAL=0",
            "FREQ=HOURLY;INTERVAL=2",
            "FREQ=WEEKLY;UNTIL=not-a-date",
            "FREQ=DAILY;COUNT=0",
        ] {
            let ics = format!(
                "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:bad\r\n\
                 DTSTART:20261015T090000Z\r\nDTEND:20261015T100000Z\r\nSUMMARY:Bad\r\n\
                 RRULE:{bad_rule}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
            );
            let res = expand_in(&ics, at(2026, 10, 1, 0, 0), at(2026, 11, 1, 0, 0));
            assert!(res.uncertain, "expected uncertain for {bad_rule}");
            assert_eq!(
                res.occurrences.len(),
                1,
                "expected DTSTART kept for {bad_rule}"
            );
            assert_eq!(res.occurrences[0].start, at(2026, 10, 15, 9, 0));
        }
    }

    #[test]
    fn malicious_duplicate_byday_and_large_feed_finish_fast_within_budget() {
        // 1,000 duplicate MO entries in BYDAY must deduplicate and finish in milliseconds.
        let dup_mo = vec!["MO"; 1000].join(",");
        let malicious = format!(
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:dos\r\n\
             DTSTART:20260105T090000Z\r\nDTEND:20260105T100000Z\r\nSUMMARY:DoS\r\n\
             RRULE:FREQ=MONTHLY;BYDAY={dup_mo}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        let t0 = std::time::Instant::now();
        let res = expand_in(&malicious, at(2026, 1, 1, 0, 0), at(2027, 1, 1, 0, 0));
        assert!(
            t0.elapsed() < std::time::Duration::from_millis(500),
            "expansion took too long: {:?}",
            t0.elapsed()
        );
        assert!(!res.uncertain);
        // ~52 Mondays in 2026.
        assert!((50..=54).contains(&res.occurrences.len()));

        // Calendar-wide occurrence cap across many daily events (40 * 365 > 12,000).
        let mut many = String::from("BEGIN:VCALENDAR\r\n");
        for i in 0..40 {
            many.push_str(&format!(
                "BEGIN:VEVENT\r\nUID:e{i}\r\nDTSTART:20260101T090000Z\r\n\
                 DTEND:20260101T100000Z\r\nSUMMARY:Daily {i}\r\n\
                 RRULE:FREQ=DAILY\r\nEND:VEVENT\r\n"
            ));
        }
        many.push_str("END:VCALENDAR\r\n");
        let res = expand_in(&many, at(2026, 1, 1, 0, 0), at(2027, 1, 1, 0, 0));
        assert!(res.occurrences.len() <= MAX_CALENDAR_OCCURRENCES);
        assert!(res.uncertain);
    }

    #[test]
    fn vtimezone_with_116_historical_observances_keeps_latest_transitions() {
        // 58 years (1980..=2037) * 2 transitions/year = 116 observances in
        // chronological order (like older ICU/Outlook VTIMEZONE exports).
        let mut ics = String::from("BEGIN:VCALENDAR\r\nBEGIN:VTIMEZONE\r\nTZID:Europe/Berlin\r\n");
        for year in 1980..=2037 {
            ics.push_str(&format!(
                "BEGIN:DAYLIGHT\r\nDTSTART:{year:04}0329T020000\r\n\
                 TZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200\r\nEND:DAYLIGHT\r\n\
                 BEGIN:STANDARD\r\nDTSTART:{year:04}1025T030000\r\n\
                 TZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100\r\nEND:STANDARD\r\n"
            ));
        }
        ics.push_str(
            "END:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:berlin-summer\r\n\
             DTSTART;TZID=Europe/Berlin:20260701T100000\r\n\
             DTEND;TZID=Europe/Berlin:20260701T110000\r\n\
             SUMMARY:Summer sync\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        );
        // 2026-07-01T10:00:00 CEST (+02:00) == 2026-07-01T08:00:00Z == 1782892800.
        let parsed = parse(&ics).expect("invite parses");
        assert_eq!(parsed.start, 1_782_892_800);
        assert_eq!(parsed.end, 1_782_896_400);
        let (evs, truncated) = events_with_uncertainty(&ics);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].start, 1_782_892_800);
        assert!(truncated);
    }

    #[test]
    fn malicious_vtimezone_observances_and_year_0001_yearly_rrule_finish_fast() {
        let mut ics = String::from("BEGIN:VCALENDAR\r\nBEGIN:VTIMEZONE\r\nTZID:Evil/Zone\r\n");
        for i in 0..200 {
            let year = 1900 + i;
            ics.push_str(&format!(
                "BEGIN:STANDARD\r\nDTSTART:{year:04}1025T030000\r\n\
                 TZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100\r\n\
                 RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r\nEND:STANDARD\r\n"
            ));
        }
        ics.push_str(
            "END:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:year1\r\n\
             DTSTART;TZID=Evil/Zone:00010101T090000\r\n\
             DTEND;TZID=Evil/Zone:00010101T100000\r\nSUMMARY:Ancient\r\n\
             RRULE:FREQ=YEARLY;COUNT=99999999;BYDAY=MO,TU,WE,TH,FR,SA,SU\r\n\
             END:VEVENT\r\nEND:VCALENDAR\r\n",
        );
        let t0 = std::time::Instant::now();
        let res = expand_in(&ics, at(2026, 1, 1, 0, 0), at(2027, 1, 1, 0, 0));
        assert!(
            t0.elapsed() < std::time::Duration::from_millis(250),
            "pathological VTIMEZONE + year-0001 RRULE took too long: {:?}",
            t0.elapsed()
        );
        assert!(res.uncertain);
    }

    #[test]
    fn dtstart_is_included_even_when_not_matching_rrule_unless_exdate() {
        // DTSTART is Wednesday 2026-10-28, while RRULE is Mondays with COUNT=3:
        // RFC 5545 §3.8.5.3 requires {Wed Oct 28, Mon Nov 2, Mon Nov 9}.
        let ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:mismatched\r\n\
            DTSTART:20261028T100000Z\r\nDTEND:20261028T110000Z\r\nSUMMARY:Sync\r\n\
            RRULE:FREQ=WEEKLY;BYDAY=MO;COUNT=3\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let res = expand_in(ics, at(2026, 10, 1, 0, 0), at(2026, 12, 1, 0, 0));
        assert!(!res.uncertain);
        let starts: Vec<i64> = res.occurrences.iter().map(|o| o.start).collect();
        assert_eq!(
            starts,
            vec![
                at(2026, 10, 28, 10, 0),
                at(2026, 11, 2, 10, 0),
                at(2026, 11, 9, 10, 0),
            ]
        );

        // If DTSTART is excluded via EXDATE, it is omitted.
        let with_exdate = ics.replace("END:VEVENT", "EXDATE:20261028T100000Z\r\nEND:VEVENT");
        let res = expand_in(&with_exdate, at(2026, 10, 1, 0, 0), at(2026, 12, 1, 0, 0));
        let starts: Vec<i64> = res.occurrences.iter().map(|o| o.start).collect();
        assert_eq!(starts, vec![at(2026, 11, 2, 10, 0), at(2026, 11, 9, 10, 0)]);
    }
}
