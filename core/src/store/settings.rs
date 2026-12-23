//! Settings, and the count of what was kept private.

use rusqlite::{params, OptionalExtension};

use super::senders::refile_inbox;
use super::{Result, Store};
use crate::model::AccountId;

/// What was stopped: trackers in all (pixels among them), links cleaned,
/// and links flagged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PrivacyCounts {
    pub trackers: u32,
    pub links: u32,
    pub pixels: u32,
    pub suspicious: u32,
}

impl Store {
    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM setting WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO setting (key, value) VALUES (?1, ?2)",
            params![key, value],
        )?;
        Ok(())
    }

    /// Turns a feature of Settings › Features on or off.
    pub fn set_feature(&self, key: &str, on: bool) -> Result<()> {
        self.set_setting(key, if on { "true" } else { crate::features::OFF })?;
        if key == crate::features::NEWSLETTERS {
            refile_inbox(&self.conn)?;
        }
        Ok(())
    }

    pub fn remove_setting(&self, key: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM setting WHERE key = ?1", params![key])?;
        Ok(())
    }

    /// Notes what was stopped in a message, once.
    pub fn log_privacy(
        &self,
        account: AccountId,
        mailbox: &str,
        uid: u32,
        now: i64,
        counts: PrivacyCounts,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO privacy_log
             (account, mailbox, uid, read_at, trackers, links, pixels, suspicious)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                account.0,
                mailbox,
                uid,
                now,
                counts.trackers,
                counts.links,
                counts.pixels,
                counts.suspicious
            ],
        )?;
        Ok(())
    }

    /// What was stopped in messages first read since `since`.
    pub fn privacy_totals(&self, since: i64) -> Result<PrivacyCounts> {
        Ok(self.conn.query_row(
            "SELECT COALESCE(SUM(trackers), 0), COALESCE(SUM(links), 0),
                    COALESCE(SUM(pixels), 0), COALESCE(SUM(suspicious), 0)
             FROM privacy_log WHERE read_at >= ?1",
            params![since],
            |r| {
                Ok(PrivacyCounts {
                    trackers: r.get(0)?,
                    links: r.get(1)?,
                    pixels: r.get(2)?,
                    suspicious: r.get(3)?,
                })
            },
        )?)
    }
}
