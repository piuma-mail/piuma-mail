//! Address books and the contacts in them.

use std::collections::HashMap;

use rusqlite::{params, OptionalExtension};

use super::{Result, Store};
use crate::model::AccountId;

/// The photo of the contact with an address, the preferred one first.
pub(super) const CONTACT_PHOTO: &str =
    "SELECT c.photo FROM contact_email e JOIN contact_card c ON c.id = e.card
     WHERE e.email = lower(?1) AND c.photo IS NOT NULL
     ORDER BY e.pref DESC, e.card LIMIT 1";

/// An address book whose cards are kept on this device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressBook {
    pub id: i64,
    /// The email account whose sign-in it uses.
    pub account: Option<AccountId>,
    /// "carddav" today; "graph" and "jmap" later.
    pub kind: String,
    /// Where the server keeps its address books, to look for new ones.
    pub home: String,
    pub url: String,
    pub name: String,
    /// Empty when it signs in as its account does.
    pub username: String,
    pub state: crate::contacts::BookState,
    /// When it was last read in full, Unix seconds.
    pub synced: Option<i64>,
    /// Why the last sync failed, and when; the cards already here stay.
    pub error: Option<String>,
    pub error_at: Option<i64>,
    pub cards: u32,
    /// The servers its discovery trusted with the sign-in, for
    /// `CardDav::trust_saved`; empty when not known.
    pub trust: String,
}

impl Store {
    /// Keeps an address book (again, when it is there already: its name
    /// and home are updated, its cards kept). Gives its id.
    pub fn add_address_book(
        &self,
        account: Option<AccountId>,
        kind: &str,
        home: &str,
        url: &str,
        name: &str,
        username: &str,
    ) -> Result<i64> {
        Ok(self.conn.query_row(
            "INSERT INTO address_book (account, kind, home, url, name, username)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (ifnull(account, 0), url) DO UPDATE SET
                 kind = excluded.kind, home = excluded.home, name = excluded.name,
                 username = excluded.username
             RETURNING id",
            params![account.map(|a| a.0), kind, home, url, name, username],
            |r| r.get(0),
        )?)
    }

    /// The address books kept on this device, an account's only with
    /// `account`, in the order they were added.
    pub fn address_books(&self, account: Option<AccountId>) -> Result<Vec<AddressBook>> {
        let mut stmt = self.conn.prepare(
            "SELECT b.id, b.account, b.kind, b.home, b.url, b.name, b.username, b.sync_token,
                    b.ctag, b.synced, b.error, b.error_at,
                    (SELECT COUNT(*) FROM contact_card c WHERE c.book = b.id), b.trust
             FROM address_book b WHERE ?1 IS NULL OR b.account = ?1 ORDER BY b.id",
        )?;
        let rows = stmt.query_map(params![account.map(|a| a.0)], |r| {
            Ok(AddressBook {
                id: r.get(0)?,
                account: r.get::<_, Option<i64>>(1)?.map(AccountId),
                kind: r.get(2)?,
                home: r.get(3)?,
                url: r.get(4)?,
                name: r.get(5)?,
                username: r.get(6)?,
                state: crate::contacts::BookState {
                    sync_token: r.get(7)?,
                    ctag: r.get(8)?,
                },
                synced: r.get(9)?,
                error: r.get(10)?,
                error_at: r.get(11)?,
                cards: r.get(12)?,
                trust: r.get(13)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Forgets an address book and its cards on this device.
    pub fn delete_address_book(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM address_book WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Turns an account's contacts off: its address books and their cards
    /// go from this device. Nothing changes on the server.
    pub fn delete_address_books(&self, account: AccountId) -> Result<()> {
        self.conn.execute(
            "DELETE FROM address_book WHERE account = ?1",
            params![account.0],
        )?;
        Ok(())
    }

    /// What an address book holds on this device: each card's href and
    /// etag, to tell the server's changes.
    pub fn contact_etags(&self, book: i64) -> Result<HashMap<String, String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT href, etag FROM contact_card WHERE book = ?1")?;
        let rows = stmt.query_map(params![book], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Keeps what a sync of an address book read (see
    /// [`crate::contacts::ContactWrite`]): each batch in one transaction;
    /// the sync state, with the time, only when it is done.
    pub fn write_contacts(
        &self,
        book: i64,
        write: &crate::contacts::ContactWrite,
        now: i64,
    ) -> Result<()> {
        use crate::contacts::ContactWrite;
        if let ContactWrite::Planned(_) = write {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        match write {
            ContactWrite::Planned(_) => {}
            ContactWrite::Cards(cards) => {
                for c in cards.iter() {
                    let id: i64 = tx.query_row(
                        "INSERT INTO contact_card (book, href, etag, uid, name, org, photo)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                         ON CONFLICT (book, href) DO UPDATE SET
                             etag = excluded.etag, uid = excluded.uid, name = excluded.name,
                             org = excluded.org, photo = excluded.photo
                         RETURNING id",
                        params![
                            book,
                            c.href,
                            c.etag,
                            c.card.uid,
                            c.card.name,
                            c.card.org,
                            c.card.photo
                        ],
                        |r| r.get(0),
                    )?;
                    tx.execute("DELETE FROM contact_email WHERE card = ?1", params![id])?;
                    if c.card.group {
                        continue;
                    }
                    for e in &c.card.emails {
                        tx.execute(
                            "INSERT INTO contact_email (card, email, label, pref)
                             VALUES (?1, lower(?2), ?3, ?4)",
                            params![id, e.email, e.label, e.pref],
                        )?;
                    }
                }
            }
            ContactWrite::Removed(hrefs) => {
                for href in hrefs.iter() {
                    tx.execute(
                        "DELETE FROM contact_card WHERE book = ?1 AND href = ?2",
                        params![book, href],
                    )?;
                }
            }
            ContactWrite::Done(state) => {
                tx.execute(
                    "UPDATE address_book SET sync_token = ?2, ctag = ?3, synced = ?4,
                         error = NULL, error_at = NULL
                     WHERE id = ?1",
                    params![book, state.sync_token, state.ctag, now],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Keeps the servers an address book's discovery trusted
    /// (`carddav::Found::trust`).
    pub fn set_address_book_trust(&self, book: i64, trust: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE address_book SET trust = ?2 WHERE id = ?1",
            params![book, trust],
        )?;
        Ok(())
    }

    /// Why an address book can't be read now; the cards already here
    /// stay and are still suggested.
    pub fn set_address_book_error(&self, book: i64, error: &str, at: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE address_book SET error = ?2, error_at = ?3 WHERE id = ?1",
            params![book, error, at],
        )?;
        Ok(())
    }

    /// The photo of the contact with this address (a small PNG, see
    /// [`crate::contacts::thumbnail`]), for the "sender pictures" switch.
    pub fn contact_photo(&self, email: &str) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn
            .query_row(CONTACT_PHOTO, params![email.trim()], |r| r.get(0))
            .optional()?)
    }
}
