//! Connected calendars, the time they keep busy, and the answers given to
//! invites.

use rusqlite::{params, OptionalExtension};

use super::{Result, Store};
use crate::model::AccountId;

/// A connected calendar account or feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarSource {
    pub id: i64,
    /// "caldav" or "ics".
    pub kind: String,
    pub name: String,
    /// The calendar home (CalDAV) or the feed's address (.ics).
    pub url: String,
    pub username: String,
    /// The email account it came with, when it shares its password.
    pub account: Option<AccountId>,
    pub synced: Option<i64>,
    /// How often a feed asks to be read again, in seconds, when it says.
    pub refresh: Option<i64>,
    /// The servers a CalDAV discovery trusted with the sign-in on this
    /// device, for `CalDav::trust_saved`; empty when not known.
    pub trust: String,
    /// Why the last read failed, and when; None after one that worked.
    /// What was read before stays.
    pub error: Option<String>,
    pub error_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarRow {
    pub id: i64,
    pub source: i64,
    pub url: String,
    pub name: String,
    pub color: Option<String>,
    pub read_only: bool,
    /// Its events count when telling whether you are free.
    pub availability: bool,
}

/// An event that makes you busy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Busy {
    pub uid: String,
    pub summary: String,
    pub start: i64,
    pub end: i64,
    pub all_day: bool,
    pub floating: bool,
    /// The calendar's name and color.
    pub calendar: String,
    pub color: Option<String>,
}

impl Store {
    /// How an invite was answered here, by its event's UID: the answer,
    /// and the invite's SEQUENCE then.
    pub fn invite_answer(&self, account: AccountId, event: &str) -> Result<Option<(String, u32)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT answer, sequence FROM invite_answer WHERE account = ?1 AND event = ?2",
                params![account.0, event],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    pub fn set_invite_answer(
        &self,
        account: AccountId,
        event: &str,
        answer: &str,
        sequence: u32,
        at: i64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO invite_answer (account, event, answer, sequence, at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![account.0, event, answer, sequence, at],
        )?;
        Ok(())
    }

    pub fn add_calendar_source(
        &self,
        kind: &str,
        name: &str,
        url: &str,
        username: &str,
        account: Option<AccountId>,
    ) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO calendar_source (kind, name, url, username, account)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![kind, name, url, username, account.map(|a| a.0)],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn calendar_sources(&self) -> Result<Vec<CalendarSource>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, name, url, username, account, synced, every,
                    (SELECT trust FROM calendar_trust t WHERE t.source = id),
                    (SELECT error FROM calendar_error e WHERE e.source = id),
                    (SELECT at FROM calendar_error e WHERE e.source = id)
             FROM calendar_source LEFT JOIN calendar_refresh ON source = id
             ORDER BY id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(CalendarSource {
                id: r.get(0)?,
                kind: r.get(1)?,
                name: r.get(2)?,
                url: r.get(3)?,
                username: r.get(4)?,
                account: r.get::<_, Option<i64>>(5)?.map(AccountId),
                synced: r.get(6)?,
                refresh: r.get(7)?,
                trust: r.get::<_, Option<String>>(8)?.unwrap_or_default(),
                error: r.get(9)?,
                error_at: r.get(10)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete_calendar_source(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM calendar_source WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Keeps a source's calendars as the server lists them now: new ones
    /// are added, gone ones forgotten, the availability switch kept.
    pub fn set_calendars(
        &mut self,
        source: i64,
        calendars: &[crate::calendar::RemoteCalendar],
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        for c in calendars {
            tx.execute(
                "INSERT INTO calendar (source, url, name, color, read_only) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (source, url) DO UPDATE SET
                     name = excluded.name, color = excluded.color, read_only = excluded.read_only",
                params![source, c.url, c.name, c.color, c.read_only],
            )?;
        }
        let keep: Vec<&str> = calendars.iter().map(|c| c.url.as_str()).collect();
        let ids: Vec<(i64, String)> = {
            let mut stmt = tx.prepare("SELECT id, url FROM calendar WHERE source = ?1")?;
            let rows = stmt.query_map(params![source], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for (id, url) in ids {
            if !keep.contains(&url.as_str()) {
                tx.execute("DELETE FROM calendar WHERE id = ?1", params![id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Every connected calendar, by source, in the order they came.
    pub fn calendars(&self) -> Result<Vec<CalendarRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, source, url, name, color, read_only, availability FROM calendar ORDER BY source, id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(CalendarRow {
                id: r.get(0)?,
                source: r.get(1)?,
                url: r.get(2)?,
                name: r.get(3)?,
                color: r.get(4)?,
                read_only: r.get(5)?,
                availability: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_calendar_availability(&self, id: i64, on: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE calendar SET availability = ?2 WHERE id = ?1",
            params![id, on],
        )?;
        Ok(())
    }

    /// Replaces what a calendar holds; events marked free are not kept.
    pub fn set_calendar_events(
        &mut self,
        calendar: i64,
        events: &[crate::invite::Invite],
    ) -> Result<()> {
        let occ: Vec<crate::invite::Occurrence> =
            events.iter().map(crate::invite::Occurrence::from).collect();
        self.set_calendar_occurrences(calendar, &occ)
    }

    /// Replaces what a calendar holds from lightweight expanded occurrences;
    /// events marked free (transparent) are not kept.
    pub fn set_calendar_occurrences(
        &mut self,
        calendar: i64,
        events: &[crate::invite::Occurrence],
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM calendar_event WHERE calendar = ?1",
            params![calendar],
        )?;
        for e in events.iter().filter(|e| !e.transparent) {
            tx.execute(
                "INSERT INTO calendar_event (calendar, uid, start, end, all_day, floating, summary)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![calendar, e.uid, e.start, e.end, e.all_day, e.floating, e.summary],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn set_calendar_synced(&self, source: i64, at: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE calendar_source SET synced = ?2 WHERE id = ?1",
            params![source, at],
        )?;
        Ok(())
    }

    /// Keeps the servers a CalDAV source's discovery trusted
    /// (`calendar::Found::trust`), on this device.
    pub fn set_calendar_trust(&self, source: i64, trust: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO calendar_trust (source, trust) VALUES (?1, ?2)
             ON CONFLICT (source) DO UPDATE SET trust = excluded.trust",
            params![source, trust],
        )?;
        Ok(())
    }

    /// Keeps why a source could not be read (at `at`, Unix seconds), on
    /// this device; None, after a read that worked, forgets it. Nothing
    /// read before is touched.
    pub fn set_calendar_error(&self, source: i64, error: Option<&str>, at: i64) -> Result<()> {
        match error {
            Some(error) => self.conn.execute(
                "INSERT INTO calendar_error (source, error, at) VALUES (?1, ?2, ?3)
                 ON CONFLICT (source) DO UPDATE SET error = excluded.error, at = excluded.at",
                params![source, error, at],
            )?,
            None => self.conn.execute(
                "DELETE FROM calendar_error WHERE source = ?1",
                params![source],
            )?,
        };
        Ok(())
    }

    /// Keeps how often a feed asks to be read again; None forgets it.
    pub fn set_calendar_refresh(&self, source: i64, every: Option<i64>) -> Result<()> {
        match every {
            Some(every) => self.conn.execute(
                "INSERT INTO calendar_refresh (source, every) VALUES (?1, ?2)
                 ON CONFLICT (source) DO UPDATE SET every = excluded.every",
                params![source, every],
            )?,
            None => self.conn.execute(
                "DELETE FROM calendar_refresh WHERE source = ?1",
                params![source],
            )?,
        };
        Ok(())
    }

    /// The calendar a day found in a message went to, by its event uid.
    pub fn found_date(&self, uid: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT calendar FROM found_date WHERE uid = ?1",
                params![uid],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn set_found_date(&self, uid: &str, calendar: &str, at: i64) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO found_date (uid, calendar, added) VALUES (?1, ?2, ?3)",
            params![uid, calendar, at],
        )?;
        Ok(())
    }

    /// Events of the calendars that count for availability, overlapping
    /// a span. Floating and all-day times are wall-clock times, so the
    /// span is widened by a day each side and the caller narrows it.
    pub fn busy(&self, from: i64, to: i64) -> Result<Vec<Busy>> {
        let mut stmt = self.conn.prepare(
            "SELECT e.uid, e.summary, e.start, e.end, e.all_day, e.floating, c.name, c.color
             FROM calendar_event e JOIN calendar c ON c.id = e.calendar
             WHERE c.availability = 1 AND e.start < ?2 + 86400 AND e.end > ?1 - 86400
             ORDER BY e.start",
        )?;
        let rows = stmt.query_map(params![from, to], |r| {
            Ok(Busy {
                uid: r.get(0)?,
                summary: r.get(1)?,
                start: r.get(2)?,
                end: r.get(3)?,
                all_day: r.get(4)?,
                floating: r.get(5)?,
                calendar: r.get(6)?,
                color: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
