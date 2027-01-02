//! Keeping a folder in sync for as long as the app runs: IDLE, or polling
//! where there is none, and reconnecting after errors.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_imap::extensions::idle::IdleResponse;

use crate::model::AccountId;
use crate::store::Store;

use super::sync_round::{changed_since, Round, SyncReport, ROUND};
use super::{lock, Connection, ImapConfig, ImapError, Result, Timing};

/// Servers drop IDLE after 30 minutes; renew it before that.
pub const IDLE_RENEW: Duration = Duration::from_secs(25 * 60);
/// How often Sent, Archive and Drafts are brought up to date.
pub const FOLDERS_EVERY: Duration = Duration::from_secs(5 * 60);

/// Events the watcher reports to the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchEvent {
    Progress {
        account: AccountId,
        done: usize,
        total: usize,
    },
    Synced {
        account: AccountId,
        report: SyncReport,
    },
    /// The connection failed; the watcher retries on its own.
    Offline { account: AccountId, reason: String },
    /// Changes made on this device that the server kept refusing were
    /// given up: the messages are back as the server has them.
    Dropped { account: AccountId, changes: usize },
}

impl Connection {
    /// Selects `mailbox` again after commands on other folders, for IDLE
    /// to watch it. True when it changed since the last
    /// [`Self::sync_round`] of it: mail that came in meanwhile is told
    /// only in SELECT's own answer, and IDLE would never report it.
    pub async fn reselect(&mut self, mailbox: &str) -> Result<bool> {
        let condstore = self.condstore;
        let session = self.session()?;
        let selected = if condstore {
            session.select_condstore(mailbox).await?
        } else {
            session.select(mailbox).await?
        };
        Ok(changed_since(self.synced.get(mailbox), &selected))
    }

    /// Waits on the selected folder until the server reports a change or
    /// `timeout` passes. Returns true when something changed.
    pub async fn wait_for_change(&mut self, timeout: Duration) -> Result<bool> {
        // Changes that arrived during the last commands count too.
        let idle = self.idle;
        let session = self.session()?;
        let mut pending = false;
        while session.unsolicited_responses.try_recv().is_ok() {
            pending = true;
        }
        if pending {
            return Ok(true);
        }
        if !idle {
            tokio::time::sleep(timeout.min(Duration::from_secs(60))).await;
            session.run_command_and_check_ok("NOOP").await?;
            let mut changed = false;
            while session.unsolicited_responses.try_recv().is_ok() {
                changed = true;
            }
            return Ok(changed);
        }

        // IDLE takes the session by value and gives it back when done.
        let mut handle = self.session.take().expect("checked above").idle();
        let limits = self.limits.clone();
        let stall = self.timing.command_stall;
        let outcome = async {
            handle.init().await?;
            // Silence is what IDLE is: only our deadline below, and the
            // system's keepalive probes, end it.
            limits.set_stall(Duration::ZERO);
            let (wait, stop) = handle.wait_with_timeout(timeout);
            // async-imap starts its timeout over at every line, and servers
            // say "Still here" every few minutes: without a deadline of our
            // own, a server that never reports new mail keeps us waiting
            // for ever.
            tokio::pin!(wait);
            tokio::select! {
                response = &mut wait => response,
                () = tokio::time::sleep(timeout) => {
                    drop(stop);
                    wait.await
                }
            }
        }
        .await;
        limits.set_stall(stall);
        self.session = Some(handle.done().await?);
        Ok(matches!(outcome?, IdleResponse::NewData(_)))
    }
}

/// Keeps `mailbox` of one account in sync forever: sync, wait for a change
/// with IDLE (or poll), sync again. Reconnects with a growing pause after
/// errors (see [`crate::backoff`]). Wrong credentials, or a certificate
/// that isn't trusted, end the loop.
pub async fn watch(
    cfg: ImapConfig,
    store: Arc<Mutex<Store>>,
    account: AccountId,
    mailbox: String,
    events: impl Fn(WatchEvent),
) -> Result<()> {
    watch_timed(cfg, store, account, mailbox, events, Timing::default()).await
}

/// [`watch`] with other deadlines and waits, for tests.
#[doc(hidden)]
pub async fn watch_timed(
    cfg: ImapConfig,
    store: Arc<Mutex<Store>>,
    account: AccountId,
    mailbox: String,
    events: impl Fn(WatchEvent),
    timing: Timing,
) -> Result<()> {
    let mut backoff = crate::backoff::Backoff::new(timing.retry_first);
    // Whether the server answered this time: then the waits may grow past
    // the minute meant for a server that can't be reached.
    let mut answered;
    // Whether this connection synced before it failed: see the pause below.
    let mut synced;
    loop {
        answered = false;
        synced = false;
        let session = async {
            let mut conn = Connection::open_timed(&cfg, timing).await?;
            answered = true;
            let mut folders_synced: Option<std::time::Instant> = None;
            // A big mailbox comes down in rounds, the inbox first: each
            // round also takes the newest mail, and only the first one
            // after a quiet spell refreshes flags. `filled` counts what
            // earlier rounds of this download brought, for the progress.
            let (mut inbox_more, mut folders_more, mut filled) = (0, 0, 0);
            // A download that was under way before this connection (the
            // app restarted, the network came back) goes on counting
            // from what is already here, so the total stays put.
            let had = lock(&store).uids(account, &mailbox)?.len();
            let mut first = true;
            let dropped = |changes: usize| {
                if changes > 0 {
                    events(WatchEvent::Dropped { account, changes });
                }
            };
            loop {
                dropped(crate::pending::send(&mut conn, &store, account).await?);
                let flags = inbox_more == 0;
                let mut report = conn
                    .sync_round(
                        &store,
                        account,
                        &mailbox,
                        Round {
                            limit: ROUND,
                            flags,
                        },
                        |done, total| {
                            let base = if first && total > ROUND { had } else { filled };
                            events(WatchEvent::Progress {
                                account,
                                done: base + done,
                                total: base + total,
                            })
                        },
                    )
                    .await?;
                if crate::blocked::after_sync(&store, account, &mut report)? {
                    dropped(crate::pending::send(&mut conn, &store, account).await?);
                }
                inbox_more = report.more;
                let base = if first && inbox_more > 0 { had } else { filled };
                first = false;
                filled = if inbox_more > 0 {
                    base + report.added
                } else {
                    0
                };
                events(WatchEvent::Synced { account, report });
                synced = true;
                if inbox_more > 0 {
                    events(WatchEvent::Progress {
                        account,
                        done: filled,
                        total: filled + inbox_more,
                    });
                }
                // The other folders change mostly through this app, so a
                // look every few minutes keeps them close enough.
                if folders_more > 0 || folders_synced.is_none_or(|t| t.elapsed() >= FOLDERS_EVERY) {
                    let round = Round {
                        limit: ROUND,
                        flags: folders_more == 0,
                    };
                    folders_more = conn.sync_folders_round(&store, account, round).await?;
                    folders_synced = Some(std::time::Instant::now());
                    // IDLE watches the selected folder. Mail that came in
                    // during the other folders' round is synced first.
                    if conn.reselect(&mailbox).await? {
                        continue;
                    }
                }
                // A whole round went through: the next failure is a new
                // one, with a short wait.
                backoff.reset();
                if inbox_more + folders_more > 0 {
                    continue;
                }
                let started = std::time::Instant::now();
                // Snoozed mail comes back, mail sent later goes, and a
                // change the server refused is tried again, on time, mail
                // or no mail.
                let wake = lock(&store)
                    .next_due(account, crate::pending::now())?
                    .map(|at| Duration::from_secs((at - crate::pending::now()).max(1) as u64));
                let wait = IDLE_RENEW
                    .min(FOLDERS_EVERY)
                    .min(wake.unwrap_or(IDLE_RENEW));
                while !conn.wait_for_change(wait).await? {
                    if started.elapsed() >= FOLDERS_EVERY.min(wait) {
                        break;
                    }
                }
            }
        };
        // A new network: start over on it right away, quietly.
        let result: Result<()> = tokio::select! {
            result = session => result,
            () = crate::network::wait() => {
                backoff.reset();
                continue;
            }
        };
        let pause = match result {
            Err(ImapError::Auth) => return Err(ImapError::Auth),
            // A certificate other than the one trusted is never retried
            // quietly: the person has to look at it.
            Err(e @ ImapError::Certificate(_)) => return Err(e),
            // A connection that worked and then dropped (the app back from
            // the background, a router that forgot it) says nothing yet:
            // only the next try, failing too, means offline. Otherwise
            // "You're offline" shows for the seconds it takes to reconnect.
            // The waits still grow as for any failure: a server that fails
            // the same way after every inbox sync (a folder it refuses) is
            // not logged into every minute.
            Err(e) if synced => backoff.fail(retry_cap(answered, &e)),
            Err(e) => {
                events(WatchEvent::Offline {
                    account,
                    reason: e.to_string(),
                });
                backoff.fail(retry_cap(answered, &e))
            }
            Ok(()) => backoff.fail(crate::backoff::OFFLINE_MOST),
        };
        tokio::select! {
            () = tokio::time::sleep(pause) => {}
            () = crate::network::wait() => backoff.reset(),
        }
    }
}

/// How long the waits may grow after `e`: short while the server can't be
/// reached, long once it answered and still failed (it would only fail
/// again, and a server asked too often throttles or bans the account).
fn retry_cap(answered: bool, e: &ImapError) -> Duration {
    // Busy at the login is the server asking for room.
    if matches!(e, ImapError::Throttled(_)) || (answered && !e.is_offline()) {
        crate::backoff::ANSWERED_MOST
    } else {
        crate::backoff::OFFLINE_MOST
    }
}
