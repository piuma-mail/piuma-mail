//! The UID commands async-imap doesn't check enough, and UID sets.

use std::collections::HashSet;

use futures::TryStreamExt;

use super::{Result, Session};

/// Sends `UID SEARCH` and reads its answer itself: async-imap's own
/// `uid_search` takes a refusal (`NO [BADCHARSET]`) for an empty answer.
/// The inner error is the server's refusal.
pub(super) async fn uid_search(
    session: &mut Session,
    criteria: &str,
) -> Result<std::result::Result<Vec<u32>, String>> {
    use async_imap::imap_proto::{MailboxDatum, Response, Status};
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
        let _: Vec<_> = session.uid_expunge(&set).await?.try_collect().await?;
        return Ok(());
    }
    let ours: HashSet<u32> = uids.iter().copied().collect();
    let mut others: Vec<u32> = session
        .uid_search("DELETED")
        .await?
        .into_iter()
        .filter(|u| !ours.contains(u))
        .collect();
    others.sort_unstable();
    if !others.is_empty() {
        store_checked(session, &uid_set(&others), "-FLAGS.SILENT (\\Deleted)").await?;
    }
    let expunged: std::result::Result<Vec<_>, _> = session.expunge().await?.try_collect().await;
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
