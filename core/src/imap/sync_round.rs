//! Bringing the local copy of one folder in line with the server, in rounds.

use std::collections::HashSet;
use std::sync::Mutex;

use async_imap::types::Fetch;
use futures::TryStreamExt;
use mail_parser::MessageParser;

use crate::groups;
use crate::model::{AccountId, Flags, ListInfo, MessageSummary};
use crate::newsletter;
use crate::notify::{self, Arrival};
use crate::store::{Attachment, MailboxState, Store};

use super::attachments::listed_files;
use super::changes::keeps_keywords;
use super::fetch_message::fetch_bodies;
use super::summary::{fetch_heads, flags, is_automated, labels_of, snooze_until, summary_with};
use super::uid_commands::uid_set;
use super::{lock, Connection, ImapError, Result, Selected, BATCH};

/// Whether `now` differs from what the last sync of the mailbox saw
/// (`synced`), or the mailbox was never synced on this connection.
pub(super) fn changed_since(synced: Option<&Selected>, now: &async_imap::types::Mailbox) -> bool {
    synced != Some(&Selected::of(now))
}

/// Old previews made again per folder and round.
const MEND_LOOK: u32 = 500;
/// Messages downloaded per folder before the watcher looks at the
/// others and at new mail again, so a big mailbox fills in rounds.
pub const ROUND: usize = 2000;
/// How many of the newest newsletters are kept whole, for offline reading.
pub(crate) const NEWSLETTER_BODIES: u32 = 20;
/// Bigger newsletters are fetched when opened.
pub(crate) const NEWSLETTER_BYTES: usize = 512 * 1024;
/// How many of the newest Inbox messages are kept whole, so they open
/// without a trip to the server.
pub(crate) const INBOX_BODIES: u32 = 30;
/// Bigger mail is fetched when opened.
pub(crate) const INBOX_BYTES: usize = 512 * 1024;
/// Messages looked at for the Vault per round, newest first.
pub(crate) const VAULT_LOOK: u32 = 1000;
/// Bodies fetched for the Vault per round trip.
pub(crate) const VAULT_BODIES: usize = 25;
/// Bigger mail makes its card when opened.
pub(crate) const VAULT_BYTES: usize = 512 * 1024;
/// Messages whose files are listed per round, newest first.
pub(crate) const FILES_LOOK: u32 = 2000;
/// Outlines asked for per round trip.
const FILES_BATCH: usize = 200;
/// Without CONDSTORE, the newest messages of a folder whose flags are
/// read again at every round...
///
/// The compromise, on servers without CONDSTORE only: a flag changed
/// elsewhere (read, starred, answered on another device or in webmail)
/// shows here at the next round for the newest 500 messages of a folder,
/// but for older ones only when the sweep below reaches them, after up to
/// `messages / FLAGS_SWEEP` rounds (a folder of 100,000 messages: about 50
/// rounds, a few hours of rounds every few minutes). Reading every
/// message's flags at every round instead costs a FETCH of the whole
/// folder each time, which on big folders is slow on the server and the
/// network and wears phones' batteries. Changes made here go to the server
/// at once either way, and servers with CONDSTORE (most) get every change
/// at the next round.
const FLAGS_NEWEST: u32 = 500;
/// ...and how many older ones each round adds, going down the folder and
/// starting again at the top: a big folder is looked at whole in a few
/// rounds, never all at once.
const FLAGS_SWEEP: u32 = 2000;

/// How much of a folder one sync round does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Round {
    /// New messages to download at most.
    pub limit: usize,
    /// Whether to refresh the flags of messages already here.
    pub flags: bool,
}

impl Round {
    /// Everything at once.
    pub const WHOLE: Round = Round {
        limit: usize::MAX,
        flags: true,
    };
}

/// What one sync changed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SyncReport {
    pub added: usize,
    /// What landed since the last sync, for notifications. Empty on the
    /// first download of a folder, which is history rather than news.
    pub arrived: Vec<Arrival>,
    pub removed: usize,
    pub flags_changed: usize,
    /// The server renumbered the folder, so the cache was rebuilt.
    pub reset: bool,
    /// Messages still to download after a round that stopped at its limit.
    pub more: usize,
    /// Inbox mail found to be newsletters once its list headers were read.
    pub filed: usize,
    /// Bodies fetched for the Vault's cards.
    pub carded: usize,
    /// Messages found to carry files, for the Attachments board.
    pub listed: usize,
}

impl SyncReport {
    pub fn changed(&self) -> bool {
        self.added + self.removed + self.flags_changed + self.filed + self.carded + self.listed > 0
            || self.reset
    }
}

impl Connection {
    /// Brings the local copy of `mailbox` in line with the server.
    /// `progress` is called after each downloaded batch with
    /// (downloaded so far, total to download).
    pub async fn sync_mailbox(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        progress: impl FnMut(usize, usize),
    ) -> Result<SyncReport> {
        self.sync_round(store, account, mailbox, Round::WHOLE, progress)
            .await
    }

    /// One round of [`Self::sync_mailbox`]: downloads at most
    /// `round.limit` new messages, newest first, and says in
    /// [`SyncReport::more`] how many are left for the next rounds.
    pub async fn sync_round(
        &mut self,
        store: &Mutex<Store>,
        account: AccountId,
        mailbox: &str,
        round: Round,
        mut progress: impl FnMut(usize, usize),
    ) -> Result<SyncReport> {
        let mut report = SyncReport::default();
        let condstore = self.condstore;
        let session = self.session()?;
        let selected = if condstore {
            session.select_condstore(mailbox).await?
        } else {
            session.select(mailbox).await?
        };
        let uid_validity = selected.uid_validity.ok_or(ImapError::NoUidValidity)?;
        if !keeps_keywords(&selected) {
            lock(store).set_labels_local(account)?;
        }
        self.synced
            .insert(mailbox.to_owned(), Selected::of(&selected));
        let session = self.session()?;

        let (prior, local, unchanged, found) = {
            let store = lock(store);
            let mut prior = store.mailbox_state(account, mailbox)?;
            if prior.is_some_and(|p| p.uid_validity != uid_validity) {
                store.clear_mailbox(account, mailbox)?;
                report.reset = true;
                prior = None;
            }
            // A folder as the last complete sync left it lists nothing:
            // no UID SEARCH ALL, no set of every uid here.
            let unchanged = prior.is_some()
                && store.mailbox_unchanged(
                    account,
                    mailbox,
                    uid_validity,
                    selected.uid_next,
                    selected.exists,
                )?;
            let local: HashSet<u32> = if unchanged {
                HashSet::new()
            } else {
                store.uids(account, mailbox)?.into_iter().collect()
            };
            (
                prior,
                local,
                unchanged,
                store.server_found_uids(account, mailbox)?,
            )
        };

        // 1. Forget what the server no longer has.
        let server = if unchanged {
            HashSet::new()
        } else {
            session.uid_search("ALL").await?
        };
        let gone: Vec<u32> = local.difference(&server).copied().collect();
        if !gone.is_empty() {
            lock(store).remove_messages(account, mailbox, &gone)?;
            report.removed = gone.len();
        }

        // 2. Download what is new, newest first so the inbox fills from the top.
        let mut missing: Vec<u32> = server.difference(&local).copied().collect();
        missing.sort_unstable_by(|a, b| b.cmp(a));
        let total = missing.len();
        report.more = total.saturating_sub(round.limit);
        missing.truncate(round.limit);
        // News is what came after the newest message we had: older ones
        // still arriving are history being filled in. What a server search
        // brought doesn't count: mail past it would never be announced.
        let newest = local.difference(&found).max().copied();
        let news = |uid: u32| prior.is_some() && newest.is_none_or(|n| uid > n);
        for (i, batch) in missing.chunks(BATCH).enumerate() {
            let (fetches, html) = fetch_heads(session, account, mailbox, batch).await?;
            let summaries: Vec<MessageSummary> = fetches
                .iter()
                .filter_map(|f| summary_with(f, account, mailbox, &html))
                .collect();
            {
                let mut store = lock(store);
                // Messages stored under no UIDVALIDITY could not be
                // checked before acting on them: a first download that
                // stops halfway keeps it already (no modseq yet, so the
                // next round looks at every flag).
                if prior.is_none() && i == 0 {
                    store.set_mailbox_state(
                        account,
                        mailbox,
                        MailboxState {
                            uid_validity,
                            highest_modseq: None,
                        },
                    )?;
                }
                store.upsert_messages(&summaries)?;
            }
            let times: Vec<(u32, Option<i64>)> = fetches
                .iter()
                .filter_map(|f| Some((f.uid?, snooze_until(f))))
                .filter(|(_, t)| t.is_some())
                .collect();
            lock(store).set_snooze_times(account, mailbox, &times)?;
            lock(store).set_server_labels(account, mailbox, &labels_of(&fetches))?;
            report.added += summaries.len();
            for (f, s) in fetches
                .iter()
                .filter_map(|f| Some((f, summary_with(f, account, mailbox, &html)?)))
                .filter(|(_, s)| news(s.uid))
            {
                report.arrived.push(Arrival {
                    summary: s,
                    automated: is_automated(f),
                });
            }
            progress(report.added, total);
        }

        // 2b. What a server search brought is synced mail once the sync
        // has come down to it (it goes newest first): it then shows in
        // the folder's list like the rest.
        if !found.is_empty() {
            let lowest = local
                .difference(&found)
                .chain(missing.iter())
                .min()
                .copied();
            let from = if report.more == 0 { Some(0) } else { lowest };
            if let Some(from) = from {
                lock(store).adopt_server_found(account, mailbox, from)?;
            }
        }

        // 3. Refresh flags of what we already had.
        // Rounds that only fill in history skip it, and keep the old
        // modseq so the round that does look misses no change.
        let kept = unchanged || local.intersection(&server).next().is_some();
        let mut flags_below = lock(store).flags_below(account, mailbox)?;
        if round.flags && kept {
            let flags_query = match prior.and_then(|p| p.highest_modseq) {
                Some(modseq) if condstore => Some((
                    "1:*".to_owned(),
                    format!("(UID FLAGS) (CHANGEDSINCE {modseq})"),
                )),
                // Without CONDSTORE: the newest messages, and the next
                // slice of the older ones, instead of every message's
                // flags at every round.
                _ => {
                    let (window, below) = {
                        let store = lock(store);
                        let mut window = store.uids_below(account, mailbox, None, FLAGS_NEWEST)?;
                        let start = flags_below.or(window.last().copied());
                        let older = match start {
                            Some(start) => {
                                store.uids_below(account, mailbox, Some(start), FLAGS_SWEEP)?
                            }
                            None => Vec::new(),
                        };
                        // A slice shorter than asked reached the bottom:
                        // the next round starts again at the top.
                        let below = (older.len() as u32 == FLAGS_SWEEP)
                            .then(|| older.last().copied())
                            .flatten();
                        window.extend(older);
                        (window, below)
                    };
                    flags_below = below;
                    (!window.is_empty()).then(|| (uid_set(&window), "(UID FLAGS)".to_owned()))
                }
            };
            if let Some((set, q)) = flags_query {
                let fetches: Vec<Fetch> = session.uid_fetch(set, q).await?.try_collect().await?;
                let changes: Vec<(u32, Flags)> = fetches
                    .iter()
                    .filter_map(|f| Some((f.uid?, flags(f))))
                    .collect();
                report.flags_changed = lock(store).update_flags(account, mailbox, &changes)?;
                let times: Vec<(u32, Option<i64>)> = fetches
                    .iter()
                    .filter_map(|f| Some((f.uid?, snooze_until(f))))
                    .collect();
                lock(store).set_snooze_times(account, mailbox, &times)?;
                lock(store).set_server_labels(account, mailbox, &labels_of(&fetches))?;
            }
        }

        // 4. Inbox mail cached before the list headers were read: read them
        // now, so newsletters move to their own list.
        if mailbox == "INBOX" {
            let unchecked = lock(store).unchecked_lists(account, mailbox, round.limit as u32)?;
            for batch in unchecked.chunks(BATCH) {
                let fetches: Vec<Fetch> = session
                    .uid_fetch(
                        uid_set(batch),
                        format!(
                            "(UID BODY.PEEK[HEADER.FIELDS (FROM SUBJECT {} {} {} {})])",
                            notify::HEADER_FIELDS,
                            crate::automation::HEADER_FIELDS,
                            newsletter::HEADER_FIELDS,
                            groups::HEADER_FIELDS
                        ),
                    )
                    .await?
                    .try_collect()
                    .await?;
                let mut recipients = Vec::new();
                let mut lists: Vec<(u32, ListInfo)> = fetches
                    .iter()
                    .filter_map(|f| {
                        let uid = f.uid?;
                        // One that trips the readers gets no list details,
                        // and isn't asked again.
                        let (to, list) = crate::guard::shielded(
                            "list headers",
                            || None,
                            || {
                                let m = MessageParser::default().parse_headers(f.header()?)?;
                                Some((groups::recipients(&m), newsletter::list_info(&m)))
                            },
                        )?;
                        recipients.push((uid, to));
                        Some((uid, list))
                    })
                    .collect();
                lock(store).set_recipients(account, mailbox, &recipients)?;
                // What the server no longer answers for is not asked again.
                for uid in batch {
                    if !lists.iter().any(|(u, _)| u == uid) {
                        lists.push((*uid, ListInfo::default()));
                    }
                }
                report.filed += lists.iter().filter(|(_, l)| l.newsletter).count();
                lock(store).set_list_info(account, mailbox, &lists)?;
            }

            // 5. The newest newsletters whole, to read them offline and
            // know how long they take.
            let wanted: Vec<u32> = lock(store)
                .newsletters_without_body(account, NEWSLETTER_BODIES)?
                .into_iter()
                .filter(|(m, _)| m == mailbox)
                .map(|(_, uid)| uid)
                .collect();
            fetch_bodies(session, store, account, mailbox, &wanted, NEWSLETTER_BYTES).await?;
        }

        // 6. Mail whose subject sounds like a parcel, a bill or a trip,
        // whole, for the Vault's cards.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or_default();
        let wanted = lock(store).vault_unchecked(account, mailbox, now, VAULT_LOOK)?;
        for batch in wanted.chunks(VAULT_BODIES) {
            let fetched =
                fetch_bodies(session, store, account, mailbox, batch, VAULT_BYTES).await?;
            let skipped: Vec<u32> = batch
                .iter()
                .filter(|u| !fetched.contains(u))
                .copied()
                .collect();
            lock(store).skip_vault(account, mailbox, &skipped)?;
            report.carded += fetched.len();
        }

        // 7. What files each message carries, from the server's outline
        // of it, for the Attachments board.
        let unlisted = lock(store).files_unchecked(account, mailbox, FILES_LOOK)?;
        for batch in unlisted.chunks(FILES_BATCH) {
            let fetches: Vec<Fetch> = session
                .uid_fetch(uid_set(batch), "(UID BODYSTRUCTURE)")
                .await?
                .try_collect()
                .await?;
            let listed: Vec<(u32, Vec<Attachment>)> = fetches
                .iter()
                .filter_map(|f| Some((f.uid?, listed_files(f.bodystructure()?))))
                .collect();
            report.listed += listed.iter().filter(|(_, files)| !files.is_empty()).count();
            lock(store).set_listed_files(account, mailbox, &listed)?;
            // What the server had no outline for has no files to list.
            let none: Vec<(u32, Vec<Attachment>)> = batch
                .iter()
                .filter(|u| !listed.iter().any(|(l, _)| l == *u))
                .map(|u| (*u, Vec::new()))
                .collect();
            lock(store).set_listed_files(account, mailbox, &none)?;
        }

        // 7b. The newest Inbox mail whole, so opening it shows the text
        // at once instead of "Loading…". After 7, so its files keep the
        // server's outline.
        if mailbox == "INBOX" {
            let wanted = lock(store).inbox_without_body(account, mailbox, INBOX_BODIES)?;
            fetch_bodies(session, store, account, mailbox, &wanted, INBOX_BYTES).await?;
        }

        // 8. Previews made before they followed the reader (blocks run
        // together, raw HTML): made again from the start of the message.
        let stale = lock(store).previews_to_mend(account, mailbox, MEND_LOOK)?;
        for batch in stale.chunks(BATCH) {
            let (fetches, html) = fetch_heads(session, account, mailbox, batch).await?;
            let mut mended: Vec<(u32, String)> = fetches
                .iter()
                .filter_map(|f| summary_with(f, account, mailbox, &html))
                .map(|s| (s.uid, s.preview))
                .collect();
            // What the server no longer answers for is not asked again.
            for uid in batch {
                if !mended.iter().any(|(u, _)| u == uid) {
                    mended.push((*uid, String::new()));
                }
            }
            lock(store).mend_previews(account, mailbox, &mended)?;
        }

        lock(store).set_mailbox_state(
            account,
            mailbox,
            MailboxState {
                uid_validity,
                highest_modseq: match prior {
                    Some(p) if !round.flags => p.highest_modseq,
                    _ => selected.highest_modseq,
                },
            },
        )?;
        // What the folder looked like when this round began, kept only
        // when the round left nothing to download: the next round can then
        // tell an unchanged folder without listing it.
        let complete = report.more == 0;
        lock(store).set_mailbox_scan(
            account,
            mailbox,
            selected
                .uid_next
                .filter(|_| complete)
                .map(|next| (uid_validity, next, selected.exists)),
            flags_below,
        )?;
        Ok(report)
    }
}
