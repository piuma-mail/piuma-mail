//! The IMAP commands async-imap doesn't check enough, and UID sets.
//!
//! In async-imap 0.12, the streaming commands (`uid_search`, `uid_fetch`,
//! `fetch`, `uid_store`, `uid_expunge`, `expunge`, `list`, `lsub`, `noop`)
//! stop on any tagged `Done` or clean EOF without checking that the server
//! answered `OK`, turning a transient `NO` or `* BYE` into an empty result.
//! Every helper here reads until the matching tagged `Done`, rejecting
//! `NO`/`BAD`, `* BYE`, and unexpected EOF.

use std::borrow::Cow;
use std::collections::HashSet;

use async_imap::imap_proto::{
    AttributeValue, MailboxDatum, MailboxListData, MessageSection, NameAttribute, Response,
    SectionPath, Status,
};
use async_imap::types::Flag;

use crate::store::Attachment;

use super::attachments::listed_files;
use super::summary::{html_part, HtmlPart};
use super::{ImapError, Result, Session};

/// Sends `command`, collects items via `on_response`, and fails unless the
/// server closes the command with a matching tagged `OK`.
async fn run_and_collect<T>(
    session: &mut Session,
    command: &str,
    mut on_response: impl FnMut(&Response<'_>) -> Option<T>,
) -> Result<Vec<T>> {
    let tag = session.run_command(command).await?;
    let mut items = Vec::new();
    loop {
        let response = session
            .read_response()
            .await
            .map_err(async_imap::error::Error::Io)?
            .ok_or(async_imap::error::Error::ConnectionLost)?;
        match response.parsed() {
            Response::Done {
                tag: done,
                status,
                outcome,
            } if *done == tag => {
                return match status {
                    Status::Ok => Ok(items),
                    Status::No => Err(async_imap::error::Error::No(format!(
                        "code: {:?}, info: {:?}",
                        outcome.code, outcome.information
                    ))
                    .into()),
                    Status::Bad => Err(async_imap::error::Error::Bad(format!(
                        "code: {:?}, info: {:?}",
                        outcome.code, outcome.information
                    ))
                    .into()),
                    _ => Err(async_imap::error::Error::Bad(format!(
                        "{status:?} {:?} {:?}",
                        outcome.code, outcome.information
                    ))
                    .into()),
                };
            }
            Response::Data {
                status: Status::Bye,
                ..
            } => return Err(async_imap::error::Error::ConnectionLost.into()),
            other => {
                if let Some(item) = on_response(other) {
                    items.push(item);
                }
            }
        }
    }
}

/// Sends `UID SEARCH` and reads its answer itself: async-imap's own
/// `uid_search` takes a refusal (`NO [BADCHARSET]`) for an empty answer.
/// The inner error is the server's refusal.
pub(super) async fn uid_search(
    session: &mut Session,
    criteria: &str,
) -> Result<std::result::Result<Vec<u32>, String>> {
    let tag = session
        .run_command(format!("UID SEARCH {criteria}"))
        .await?;
    let mut uids = Vec::new();
    loop {
        let response = session
            .read_response()
            .await
            .map_err(async_imap::error::Error::Io)?
            .ok_or(async_imap::error::Error::ConnectionLost)?;
        match response.parsed() {
            Response::MailboxData(MailboxDatum::Search(found)) => uids.extend_from_slice(found),
            Response::Done {
                tag: done,
                status,
                outcome,
            } if *done == tag => {
                return Ok(match status {
                    Status::Ok => Ok(uids),
                    _ => Err(format!(
                        "{status:?} {:?} {:?}",
                        outcome.code, outcome.information
                    )),
                });
            }
            Response::Data {
                status: Status::Bye,
                ..
            } => return Err(async_imap::error::Error::ConnectionLost.into()),
            // News about the folder meanwhile: the next sync reads it.
            _ => {}
        }
    }
}

/// `UID SEARCH` that fails on `NO`/`BAD`, `* BYE`, or unexpected EOF.
pub(super) async fn uid_search_ok(session: &mut Session, criteria: &str) -> Result<Vec<u32>> {
    let chunks = run_and_collect(session, &format!("UID SEARCH {criteria}"), |parsed| {
        if let Response::MailboxData(MailboxDatum::Search(found)) = parsed {
            Some(found.to_vec())
        } else {
            None
        }
    })
    .await?;
    Ok(chunks.into_iter().flatten().collect())
}

/// A mailbox returned by `LIST` or `LSUB`.
#[derive(Debug)]
pub(super) struct MailboxName {
    name: String,
    delimiter: Option<String>,
    attributes: Vec<NameAttribute<'static>>,
}

fn own_name_attr(attr: &NameAttribute<'_>) -> NameAttribute<'static> {
    match attr {
        NameAttribute::NoInferiors => NameAttribute::NoInferiors,
        NameAttribute::NoSelect => NameAttribute::NoSelect,
        NameAttribute::Marked => NameAttribute::Marked,
        NameAttribute::Unmarked => NameAttribute::Unmarked,
        NameAttribute::All => NameAttribute::All,
        NameAttribute::Archive => NameAttribute::Archive,
        NameAttribute::Drafts => NameAttribute::Drafts,
        NameAttribute::Flagged => NameAttribute::Flagged,
        NameAttribute::Junk => NameAttribute::Junk,
        NameAttribute::Sent => NameAttribute::Sent,
        NameAttribute::Trash => NameAttribute::Trash,
        NameAttribute::Extension(s) => NameAttribute::Extension(Cow::Owned(s.to_string())),
        other => NameAttribute::Extension(Cow::Owned(format!("{other:?}"))),
    }
}

impl MailboxName {
    fn from_response(parsed: &Response<'_>) -> Option<Self> {
        let Response::MailboxData(MailboxDatum::List(MailboxListData {
            name_attributes,
            delimiter,
            name,
        })) = parsed
        else {
            return None;
        };
        Some(MailboxName {
            name: name.to_string(),
            delimiter: delimiter.as_deref().map(str::to_owned),
            attributes: name_attributes.iter().map(own_name_attr).collect(),
        })
    }

    pub(super) fn name(&self) -> &str {
        &self.name
    }

    pub(super) fn delimiter(&self) -> Option<&str> {
        self.delimiter.as_deref()
    }

    pub(super) fn attributes(&self) -> &[NameAttribute<'static>] {
        &self.attributes
    }
}

fn quote_imap(value: &str) -> Result<String> {
    if value.contains(['\r', '\n']) {
        return Err(
            async_imap::error::Error::Bad("control character in mailbox name".into()).into(),
        );
    }
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        if matches!(ch, '"' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    Ok(out)
}

/// `LIST "" *` that fails on `NO`/`BAD`, `* BYE`, or unexpected EOF.
pub(super) async fn list_checked(session: &mut Session) -> Result<Vec<MailboxName>> {
    run_and_collect(session, "LIST \"\" *", MailboxName::from_response).await
}

/// `LSUB "" <pattern>` that fails on `NO`/`BAD`, `* BYE`, or unexpected EOF.
pub(super) async fn lsub_checked(session: &mut Session, pattern: &str) -> Result<Vec<MailboxName>> {
    let quoted = quote_imap(pattern)?;
    run_and_collect(
        session,
        &format!("LSUB \"\" {quoted}"),
        MailboxName::from_response,
    )
    .await
}

/// Whether an error is a server refusal (`NO`/`BAD`) rather than a lost
/// connection or I/O error.
pub(super) fn is_server_refusal(err: &ImapError) -> bool {
    matches!(
        err,
        ImapError::Protocol(async_imap::error::Error::No(_) | async_imap::error::Error::Bad(_))
    )
}

/// A message entry returned by `FETCH` or `UID FETCH`.
#[derive(Debug)]
pub(super) struct Fetched {
    pub(super) uid: Option<u32>,
    pub(super) size: Option<u32>,
    flags: Vec<Flag<'static>>,
    header: Option<Vec<u8>>,
    body: Option<Vec<u8>>,
    text: Option<Vec<u8>>,
    sections: Vec<(Vec<u32>, Vec<u8>)>,
    internal_date: Option<i64>,
    listed_files: Option<Vec<Attachment>>,
    html_part: Option<HtmlPart>,
}

impl Fetched {
    fn from_response(parsed: &Response<'_>) -> Option<Self> {
        let Response::Fetch(_, attrs) = parsed else {
            return None;
        };
        let mut uid = None;
        let mut size = None;
        let mut flags = Vec::new();
        let mut header = None;
        let mut body = None;
        let mut text = None;
        let mut sections = Vec::new();
        let mut internal_date = None;
        let mut files = None;
        let mut html = None;
        for attr in attrs {
            match attr {
                AttributeValue::Uid(id) => uid = Some(*id),
                AttributeValue::Rfc822Size(sz) => size = Some(*sz),
                AttributeValue::Flags(raw) => {
                    flags.extend(raw.iter().map(|s| Flag::from(s.to_string())));
                }
                AttributeValue::BodySection {
                    section: Some(SectionPath::Full(MessageSection::Header)),
                    data: Some(hdr),
                    ..
                }
                | AttributeValue::Rfc822Header(Some(hdr)) => {
                    if header.is_none() {
                        header = Some(hdr.to_vec());
                    }
                }
                AttributeValue::BodySection {
                    section: None,
                    data: Some(raw),
                    ..
                }
                | AttributeValue::Rfc822(Some(raw)) => {
                    if body.is_none() {
                        body = Some(raw.to_vec());
                    }
                }
                AttributeValue::BodySection {
                    section: Some(SectionPath::Full(MessageSection::Text)),
                    data: Some(raw),
                    ..
                }
                | AttributeValue::Rfc822Text(Some(raw)) => {
                    if text.is_none() {
                        text = Some(raw.to_vec());
                    }
                }
                AttributeValue::BodySection {
                    section: Some(SectionPath::Part(path, None)),
                    data: Some(data),
                    ..
                } => {
                    sections.push((path.clone(), data.to_vec()));
                }
                AttributeValue::InternalDate(dt) => {
                    if internal_date.is_none() {
                        internal_date = parse_internal_date(dt.as_ref());
                    }
                }
                AttributeValue::BodyStructure(bs) => {
                    if files.is_none() {
                        files = Some(listed_files(bs));
                    }
                    if html.is_none() {
                        html = html_part(bs, &mut Vec::new());
                    }
                }
                _ => {}
            }
        }
        Some(Fetched {
            uid,
            size,
            flags,
            header,
            body,
            text,
            sections,
            internal_date,
            listed_files: files,
            html_part: html,
        })
    }

    pub(super) fn flags(&self) -> impl Iterator<Item = Flag<'_>> {
        self.flags.iter().cloned()
    }

    pub(super) fn header(&self) -> Option<&[u8]> {
        self.header.as_deref()
    }

    pub(super) fn body(&self) -> Option<&[u8]> {
        self.body.as_deref()
    }

    pub(super) fn text(&self) -> Option<&[u8]> {
        self.text.as_deref()
    }

    pub(super) fn section(&self, path: &SectionPath) -> Option<&[u8]> {
        let SectionPath::Part(wanted, None) = path else {
            return None;
        };
        self.sections
            .iter()
            .find(|(p, _)| p == wanted)
            .map(|(_, data)| data.as_slice())
    }

    pub(super) fn listed_files(&self) -> Option<Vec<Attachment>> {
        self.listed_files.clone()
    }

    pub(super) fn html_part(&self) -> Option<HtmlPart> {
        self.html_part.clone()
    }

    pub(super) fn internal_date_timestamp(&self) -> Option<i64> {
        self.internal_date
    }
}

/// Parses an RFC 3501 `INTERNALDATE` (`DD-Mon-YYYY HH:MM:SS +ZZZZ`) into
/// Unix seconds.
fn parse_internal_date(raw: &str) -> Option<i64> {
    let mut parts = raw.split_whitespace();
    let date = parts.next()?;
    let time = parts.next()?;
    let zone = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let mut dp = date.split('-');
    let day: u32 = dp.next()?.parse().ok()?;
    let month: u32 = match dp.next()?.to_ascii_lowercase().as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let year: i32 = dp.next()?.parse().ok()?;
    if dp.next().is_some() {
        return None;
    }
    let days = crate::invite::days(year, month, day);
    if crate::invite::civil(days) != (year, month, day) {
        return None;
    }
    let mut tp = time.split(':');
    let hour: i64 = tp.next()?.parse().ok()?;
    let min: i64 = tp.next()?.parse().ok()?;
    let sec: i64 = tp.next()?.parse().ok()?;
    if tp.next().is_some()
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
    {
        return None;
    }
    let zb = zone.as_bytes();
    if zb.len() != 5 {
        return None;
    }
    let sign: i64 = match zb[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let zh: i64 = zone[1..3].parse().ok()?;
    let zm: i64 = zone[3..5].parse().ok()?;
    if !(0..=23).contains(&zh) || !(0..=59).contains(&zm) {
        return None;
    }
    let offset = sign * (zh * 3600 + zm * 60);
    Some(days * 86_400 + hour * 3600 + min * 60 + sec - offset)
}

/// `UID FETCH` that fails on `NO`/`BAD`, `* BYE`, or unexpected EOF.
pub(super) async fn uid_fetch_checked(
    session: &mut Session,
    set: &str,
    query: &str,
) -> Result<Vec<Fetched>> {
    run_and_collect(
        session,
        &format!("UID FETCH {set} {query}"),
        Fetched::from_response,
    )
    .await
}

/// `FETCH` that fails on `NO`/`BAD`, `* BYE`, or unexpected EOF.
pub(super) async fn fetch_checked(
    session: &mut Session,
    set: &str,
    query: &str,
) -> Result<Vec<Fetched>> {
    run_and_collect(
        session,
        &format!("FETCH {set} {query}"),
        Fetched::from_response,
    )
    .await
}

/// Deletes `uids` of the selected folder for good: `\Deleted`, then
/// `UID EXPUNGE`. Without UIDPLUS only a plain EXPUNGE is there, which
/// would also remove what another app marked `\Deleted` and meant to
/// keep a while: those lose the mark for the moment and get it back.
pub(super) async fn expunge_only(session: &mut Session, uids: &[u32], uidplus: bool) -> Result<()> {
    if uids.is_empty() {
        return Ok(());
    }
    let set = uid_set(uids);
    store_checked(session, &set, "+FLAGS.SILENT (\\Deleted)").await?;
    if uidplus {
        session
            .run_command_and_check_ok(format!("UID EXPUNGE {set}"))
            .await?;
        return Ok(());
    }
    let ours: HashSet<u32> = uids.iter().copied().collect();
    let mut others: Vec<u32> = uid_search_ok(session, "DELETED")
        .await?
        .into_iter()
        .filter(|u| !ours.contains(u))
        .collect();
    others.sort_unstable();
    if !others.is_empty() {
        store_checked(session, &uid_set(&others), "-FLAGS.SILENT (\\Deleted)").await?;
    }
    let expunged = session.run_command_and_check_ok("EXPUNGE").await;
    if !others.is_empty() {
        store_checked(session, &uid_set(&others), "+FLAGS.SILENT (\\Deleted)").await?;
    }
    expunged?;
    Ok(())
}

/// `UID STORE` that fails when the server answers NO: async-imap's own
/// `uid_store` stream ends on the tagged answer whatever it says.
pub(super) async fn store_checked(session: &mut Session, set: &str, op: &str) -> Result<()> {
    session
        .run_command_and_check_ok(format!("UID STORE {set} {op}"))
        .await?;
    Ok(())
}

/// "1:3,7,9:10" for [1, 2, 3, 7, 9, 10].
pub(super) fn uid_set(uids: &[u32]) -> String {
    let mut sorted = uids.to_vec();
    sorted.sort_unstable();
    let mut out = String::new();
    let mut i = 0;
    while i < sorted.len() {
        let start = sorted[i];
        let mut end = start;
        while i + 1 < sorted.len() && sorted[i + 1] == end + 1 {
            i += 1;
            end = sorted[i];
        }
        if !out.is_empty() {
            out.push(',');
        }
        if start == end {
            out.push_str(&start.to_string());
        } else {
            out.push_str(&format!("{start}:{end}"));
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::parse_internal_date;

    #[test]
    fn parses_rfc3501_internal_dates() {
        let ts = parse_internal_date("03-Nov-2026 10:00:00 +0000").unwrap();
        assert_eq!(
            crate::mbox::imap_date_time(ts),
            "03-Nov-2026 10:00:00 +0000"
        );
        assert_eq!(parse_internal_date(" 3-Nov-2026 11:00:00 +0100"), Some(ts));
        assert_eq!(parse_internal_date("03-Nov-2026 04:30:00 -0530"), Some(ts));
        assert_eq!(parse_internal_date("30-Feb-2026 10:00:00 +0000"), None);
    }
}
