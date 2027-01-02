//! The outbox, and drafts waiting on this device to be saved on the
//! server.

use rusqlite::{params, OptionalExtension};

use super::folders::list;
use super::{Result, Store};
use crate::drafts::DraftCopy;
use crate::model::AccountId;
use crate::outbox::{Outgoing, Waiting};
use crate::smtp::{Draft, OutgoingFile, Ready};

/// A draft saved on this device while its server could not be reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingDraft {
    pub id: i64,
    pub account: AccountId,
    /// The message as built, ready to append.
    pub raw: Vec<u8>,
    pub message_id: String,
    /// The copy on the server it replaces, not always in [Self::account]:
    /// the sender may have changed since.
    pub earlier: Option<DraftCopy>,
    /// The signature picked by hand, as the draft setting keeps it.
    pub signature: Option<String>,
    /// Goes up with every edit; the store sets it.
    pub version: i64,
}

/// How long an upload of a waiting draft may take before another one
/// takes its place: whoever began it died.
pub const STALE_UPLOAD: i64 = 10 * 60;

/// Drafts whose place on the server is remembered after they went up.
const PLACES_KEPT: i64 = 200;

impl Store {
    /// Keeps a message to send once the server can be reached. Returns
    /// its id in the outbox.
    pub fn queue_outgoing(&self, out: &Outgoing, queued_at: i64) -> Result<i64> {
        let tx = self.conn.unchecked_transaction()?;
        let id = insert_outgoing(&tx, out, queued_at)?;
        tx.commit()?;
        Ok(id)
    }

    /// Hands a message written in compose to the outbox, in one go: it is
    /// in the outbox, the draft `waiting` on this device it was written in
    /// is gone (its server copy is erased once the message is sent, as
    /// [Outgoing::saved]), and the reminder for `remind_at` is set; or, on
    /// any error, nothing changed and the draft is where it was. Returns
    /// its id in the outbox.
    pub fn queue_message(
        &self,
        out: &Outgoing,
        waiting: Option<i64>,
        remind_at: Option<i64>,
        queued_at: i64,
    ) -> Result<i64> {
        self.all_or_nothing(|s| {
            let id = match waiting {
                Some(w) => {
                    let out = Outgoing {
                        saved: s.settle_waiting_draft(w)?,
                        ..out.clone()
                    };
                    insert_outgoing(&s.conn, &out, queued_at)?
                }
                None => insert_outgoing(&s.conn, out, queued_at)?,
            };
            if remind_at.is_some() && !out.ready.message_id.is_empty() {
                s.set_reply_reminder(out.account, &out.ready.message_id, remind_at)?;
            }
            Ok(id)
        })
    }

    /// Puts the read receipt for a kept message in the outbox and answers
    /// it as sent, in one go: taken back out with the message should the
    /// person delete it there. None, and nothing queued, when the message
    /// was answered already (a second tap, or another window): a receipt
    /// never goes twice.
    pub fn queue_receipt(
        &self,
        out: &Outgoing,
        queued_at: i64,
        mailbox: &str,
        uid: u32,
    ) -> Result<Option<i64>> {
        let tx = self.conn.unchecked_transaction()?;
        let answer: Option<i64> = tx
            .query_row(
                "SELECT receipt FROM message_asks
                  WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
                params![out.account.0, mailbox, uid],
                |r| r.get(0),
            )
            .optional()?;
        if answer != Some(crate::mdn::Answer::Unanswered.code()) {
            return Ok(None);
        }
        let id = insert_outgoing(&tx, out, queued_at)?;
        tx.execute(
            "UPDATE message_asks SET receipt = ?4, receipt_id = ?5
              WHERE account = ?1 AND mailbox = ?2 AND uid = ?3",
            params![
                out.account.0,
                mailbox,
                uid,
                crate::mdn::Answer::Sent.code(),
                out.ready.message_id
            ],
        )?;
        tx.commit()?;
        Ok(Some(id))
    }

    /// The outbox, oldest first: one account's, or every account's.
    pub fn outbox(&self, account: Option<AccountId>) -> Result<Vec<Waiting>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, account, to_list, subject, body, queued_at, error, send_at, state, undo,
                    redirect
               FROM outbox
              WHERE (?1 IS NULL OR account = ?1) AND state NOT IN ('unfiled', 'filing')
              ORDER BY id",
        )?;
        let rows = stmt.query_map(params![account.map(|a| a.0)], |r| {
            Ok(Waiting {
                id: r.get(0)?,
                account: AccountId(r.get(1)?),
                to: list(&r.get::<_, String>(2)?),
                subject: r.get(3)?,
                body: r.get(4)?,
                queued_at: r.get(5)?,
                error: r.get(6)?,
                send_at: r.get(7)?,
                state: crate::outbox::State::from_column(&r.get::<_, String>(8)?),
                undo: r.get(9)?,
                redirect: r.get(10)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// A message in the outbox, whole, with its files and signature.
    pub fn outgoing(&self, id: i64) -> Result<Option<Outgoing>> {
        let row = self
            .conn
            .query_row(
                "SELECT account, from_name, from_email, to_list, cc_list, bcc_list, subject,
                        body, in_reply_to, refs, signature, message_id, mail_from,
                        recipients, raw, saved_mailbox, saved_uid, send_at, marks, undo,
                        plain_text, read_receipt, high_priority, redirect,
                        saved_account, saved_validity
                   FROM outbox WHERE id = ?1",
                params![id],
                |r| {
                    // Without its account (queued by an older version, or
                    // the account is gone) the copy can't be told apart.
                    let saved = copy_of(r.get(24)?, r.get(15)?, r.get(16)?, r.get(25)?);
                    Ok((
                        AccountId(r.get(0)?),
                        Draft {
                            from_name: r.get(1)?,
                            from_email: r.get(2)?,
                            to: list(&r.get::<_, String>(3)?),
                            cc: list(&r.get::<_, String>(4)?),
                            bcc: list(&r.get::<_, String>(5)?),
                            subject: r.get(6)?,
                            body: r.get(7)?,
                            in_reply_to: r.get(8)?,
                            references: list(&r.get::<_, String>(9)?),
                            marks: crate::rich::decode(&r.get::<_, String>(18)?),
                            plain_text: r.get(20)?,
                            read_receipt: r.get(21)?,
                            high_priority: r.get(22)?,
                            ..Draft::default()
                        },
                        r.get::<_, Option<i64>>(10)?,
                        Ready {
                            message_id: r.get(11)?,
                            from: r.get(12)?,
                            recipients: list(&r.get::<_, String>(13)?),
                            raw: r.get(14)?,
                        },
                        saved,
                        r.get::<_, Option<i64>>(17)?,
                        r.get::<_, bool>(19)?,
                        r.get::<_, bool>(23)?,
                    ))
                },
            )
            .optional()?;
        let Some((account, mut draft, signature, ready, saved, send_at, undo, redirect)) = row
        else {
            return Ok(None);
        };
        let mut stmt = self.conn.prepare(
            "SELECT name, mime, data FROM outbox_file WHERE outbox = ?1 ORDER BY position",
        )?;
        draft.files = stmt
            .query_map(params![id], |r| {
                Ok(OutgoingFile {
                    name: r.get(0)?,
                    mime: r.get(1)?,
                    data: r.get(2)?,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        let mut stmt = self.conn.prepare(
            "SELECT cid, name, mime, data FROM outbox_image WHERE outbox = ?1 ORDER BY position",
        )?;
        draft.images = stmt
            .query_map(params![id], |r| {
                Ok(crate::compose_image::InlineImage {
                    cid: r.get(0)?,
                    name: r.get(1)?,
                    mime: r.get(2)?,
                    data: r.get(3)?,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        if let Some(sid) = signature {
            draft.signature = self.signature(sid)?;
        }
        draft.date = send_at;
        Ok(Some(Outgoing {
            account,
            draft,
            ready,
            saved,
            send_at,
            undo,
            redirect,
        }))
    }

    /// The copy of a draft at (`mailbox`, `uid`) of `account`, as this
    /// device knows it now.
    pub fn draft_copy(&self, account: AccountId, mailbox: &str, uid: u32) -> Result<DraftCopy> {
        Ok(DraftCopy {
            account,
            mailbox: mailbox.to_owned(),
            uid,
            uid_validity: self
                .mailbox_state(account, mailbox)?
                .map(|s| s.uid_validity),
        })
    }

    /// Whether `copy` still names the message it was noted for: its
    /// account is here and its folder was not renumbered since. When that
    /// can't be told, it does not.
    pub fn draft_copy_holds(&self, copy: &DraftCopy) -> Result<bool> {
        let now = self
            .mailbox_state(copy.account, &copy.mailbox)?
            .map(|s| s.uid_validity);
        Ok(now.is_some() && now == copy.uid_validity)
    }

    /// Keeps a draft on this device until its server can be reached, in
    /// place of the waiting draft `replace` when given (whose server copy
    /// it then keeps replacing, whichever account it now goes from).
    /// Returns its id. An upload of what was there before no longer
    /// counts (see [Self::finish_waiting_draft]).
    pub fn keep_waiting_draft(
        &self,
        draft: &WaitingDraft,
        replace: Option<i64>,
        now: i64,
    ) -> Result<i64> {
        if let Some(id) = replace {
            if self.edit_waiting_draft(id, draft, None, now)?.is_some() {
                return Ok(id);
            }
        }
        let earlier = draft.earlier.as_ref();
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("INSERT INTO draft_place DEFAULT VALUES", [])?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO draft_waiting (id, account, raw, message_id, earlier_account,
                                        earlier_mailbox, earlier_uid, earlier_validity,
                                        signature, saved_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                id,
                draft.account.0,
                draft.raw,
                draft.message_id,
                earlier.map(|c| c.account.0),
                earlier.map(|c| c.mailbox.as_str()),
                earlier.map(|c| c.uid),
                earlier.and_then(|c| c.uid_validity),
                draft.signature,
                now
            ],
        )?;
        // Places of drafts long gone up; none still waiting.
        tx.execute(
            "DELETE FROM draft_place
              WHERE id <= ?1 AND id NOT IN (SELECT id FROM draft_waiting)",
            params![id - PLACES_KEPT],
        )?;
        tx.commit()?;
        Ok(id)
    }

    /// Writes `draft` over the waiting draft `id` and claims it for the
    /// upload `me` at once, so no other upload takes it in between.
    /// Returns it as it is now, or None when it no longer waits.
    pub fn take_waiting_draft(
        &self,
        id: i64,
        draft: &WaitingDraft,
        me: &str,
        now: i64,
    ) -> Result<Option<WaitingDraft>> {
        self.edit_waiting_draft(id, draft, Some(me), now)
    }

    fn edit_waiting_draft(
        &self,
        id: i64,
        draft: &WaitingDraft,
        claim: Option<&str>,
        now: i64,
    ) -> Result<Option<WaitingDraft>> {
        let changed = self.conn.execute(
            "UPDATE draft_waiting
                SET account = ?2, raw = ?3, message_id = ?4, signature = ?5, saved_at = ?6,
                    version = version + 1, claim = ?7,
                    claimed_at = CASE WHEN ?7 IS NULL THEN NULL ELSE ?6 END
              WHERE id = ?1",
            params![
                id,
                draft.account.0,
                draft.raw,
                draft.message_id,
                draft.signature,
                now,
                claim
            ],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.waiting_draft(id)
    }

    /// One draft waiting on this device, whole.
    pub fn waiting_draft(&self, id: i64) -> Result<Option<WaitingDraft>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, account, raw, message_id, earlier_account, earlier_mailbox, earlier_uid,
                        signature, earlier_validity, version
                   FROM draft_waiting WHERE id = ?1",
                params![id],
                |r| {
                    Ok(WaitingDraft {
                        id: r.get(0)?,
                        account: AccountId(r.get(1)?),
                        raw: r.get(2)?,
                        message_id: r.get(3)?,
                        earlier: copy_of(r.get(4)?, r.get(5)?, r.get(6)?, r.get(8)?),
                        signature: r.get(7)?,
                        version: r.get(9)?,
                    })
                },
            )
            .optional()?)
    }

    /// The numbers of an account's drafts waiting on this device, oldest
    /// first. Each holds its whole message, files included: they are read
    /// one at a time ([`Self::waiting_draft`]), never all together.
    pub fn waiting_draft_ids(&self, account: AccountId) -> Result<Vec<i64>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id FROM draft_waiting WHERE account = ?1 ORDER BY id")?;
        let rows = stmt.query_map(params![account.0], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Claims a waiting draft for the upload `me`, as it was read: false
    /// when it was edited, deleted or moved to another account since, or
    /// another upload has it.
    pub fn claim_waiting_draft(&self, draft: &WaitingDraft, me: &str, now: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE draft_waiting SET claim = ?4, claimed_at = ?5
              WHERE id = ?1 AND version = ?2 AND account = ?3
                AND (claim IS NULL OR claimed_at < ?6)",
            params![
                draft.id,
                draft.version,
                draft.account.0,
                me,
                now,
                now - STALE_UPLOAD
            ],
        )? == 1)
    }

    /// Lets go of the claim `me` holds on a waiting draft, if any.
    pub fn release_waiting_draft(&self, id: i64, me: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE draft_waiting SET claim = NULL, claimed_at = NULL
              WHERE id = ?1 AND claim = ?2",
            params![id, me],
        )?;
        Ok(())
    }

    /// The upload `me` put `draft` in `mailbox` on the server: it no
    /// longer waits here, and where it went is remembered. False, with
    /// nothing changed, when it was edited, deleted or sent meanwhile: what
    /// was uploaded is not what it is now.
    pub fn finish_waiting_draft(
        &self,
        draft: &WaitingDraft,
        me: &str,
        mailbox: &str,
    ) -> Result<bool> {
        let tx = self.conn.unchecked_transaction()?;
        let gone = tx.execute(
            "DELETE FROM draft_waiting WHERE id = ?1 AND version = ?2 AND claim = ?3",
            params![draft.id, draft.version, me],
        )?;
        if gone == 0 {
            return Ok(false);
        }
        tx.execute(
            "INSERT OR REPLACE INTO draft_place (id, account, mailbox, message_id)
             VALUES (?1, ?2, ?3, ?4)",
            params![draft.id, draft.account.0, mailbox, draft.message_id],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Whether the draft that waited here as `id` was saved on its server.
    pub fn waiting_draft_went_up(&self, id: i64) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM draft_place WHERE id = ?1 AND mailbox IS NOT NULL)",
            params![id],
            |r| r.get(0),
        )?)
    }

    /// The server copy of the draft that waited here as `id`, once it went
    /// up and its folder was looked at; None before.
    pub fn uploaded_draft(&self, id: i64) -> Result<Option<DraftCopy>> {
        let place: Option<(i64, String, String)> = self
            .conn
            .query_row(
                "SELECT account, mailbox, message_id FROM draft_place
                  WHERE id = ?1 AND account IS NOT NULL AND mailbox IS NOT NULL
                    AND message_id <> ''",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((account, mailbox, message_id)) = place else {
            return Ok(None);
        };
        let account = AccountId(account);
        match self.uid_of(account, &mailbox, &message_id)? {
            Some(uid) => Ok(Some(self.draft_copy(account, &mailbox, uid)?)),
            None => Ok(None),
        }
    }

    /// Forgets the draft waiting on this device as `id` and gives the
    /// server copy it leaves behind: the one it was to replace, or, when
    /// it went up meanwhile, itself. Several writes: call it within
    /// [Self::all_or_nothing].
    pub fn settle_waiting_draft(&self, id: i64) -> Result<Option<DraftCopy>> {
        match self.waiting_draft(id)? {
            Some(d) => {
                self.drop_waiting_draft(id)?;
                Ok(d.earlier)
            }
            None => self.uploaded_draft(id),
        }
    }

    /// Forgets a draft that waited on this device.
    pub fn drop_waiting_draft(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM draft_waiting WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Deletes a message from the outbox, whatever its state. Only for a
    /// row nobody can be sending; the app takes rows with [Self::take_outgoing].
    pub fn drop_outgoing(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM outbox WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Where a message of the outbox stands (its `state`), or None when it
    /// is not there.
    pub fn outgoing_state(&self, id: i64) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT state FROM outbox WHERE id = ?1", params![id], |r| {
                r.get(0)
            })
            .optional()?)
    }

    /// Takes a message out of the outbox, to edit or delete it: only one
    /// nobody is sending, and not yet sent. None when it can't be taken;
    /// [Self::outgoing_state] then says why.
    pub fn take_outgoing(&self, id: i64) -> Result<Option<Outgoing>> {
        let Some(out) = self.outgoing(id)? else {
            return Ok(None);
        };
        // An unknown row may be taken: the person was told it may have
        // gone, and decides. Only the engine never resends one on its own
        // while its sender could still finish (see [Self::settle_unknown]).
        let taken = self.conn.execute(
            "DELETE FROM outbox WHERE id = ?1 AND state IN ('queued', 'refused', 'unknown')",
            params![id],
        )?;
        if taken == 1 {
            // A read receipt taken out of the outbox was not sent: its
            // message counts as declined, and offers none again.
            self.conn.execute(
                "UPDATE message_asks SET receipt = ?2, receipt_id = NULL WHERE receipt_id = ?1",
                params![out.ready.message_id, crate::mdn::Answer::Declined.code()],
            )?;
        }
        Ok((taken == 1).then_some(out))
    }

    /// Claims a waiting message whose time has come, for sender `me`:
    /// true when this call won it. Two senders, in one process or two,
    /// can't both win.
    pub fn claim_outgoing(&self, id: i64, me: &str, now: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE outbox SET state = 'sending', claim = ?2, claimed_at = ?3
              WHERE id = ?1 AND state = 'queued' AND (send_at IS NULL OR send_at <= ?3)",
            params![id, me, now],
        )? == 1)
    }

    /// Claims a sent message whose copy for Sent is still to file.
    pub fn claim_unfiled(&self, id: i64, me: &str, now: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE outbox SET state = 'filing', claim = ?2, claimed_at = ?3
              WHERE id = ?1 AND state = 'unfiled'",
            params![id, me, now],
        )? == 1)
    }

    /// An account's waiting messages whose time has come, oldest first.
    pub fn due_outgoing(&self, account: AccountId, now: i64) -> Result<Vec<i64>> {
        self.outgoing_ids(
            "account = ?1 AND state = 'queued' AND (send_at IS NULL OR send_at <= ?2)",
            params![account.0, now],
        )
    }

    /// An account's sent messages whose copy for Sent is still to file.
    pub fn unfiled_outgoing(&self, account: AccountId) -> Result<Vec<i64>> {
        self.outgoing_ids("account = ?1 AND state = 'unfiled'", params![account.0])
    }

    /// An account's messages that may have gone.
    pub fn unknown_outgoing(&self, account: AccountId) -> Result<Vec<i64>> {
        self.outgoing_ids("account = ?1 AND state = 'unknown'", params![account.0])
    }

    fn outgoing_ids(&self, filter: &str, values: impl rusqlite::Params) -> Result<Vec<i64>> {
        let mut stmt = self
            .conn
            .prepare(&format!("SELECT id FROM outbox WHERE {filter} ORDER BY id"))?;
        let ids = stmt.query_map(values, |r| r.get(0))?;
        Ok(ids.collect::<std::result::Result<_, _>>()?)
    }

    /// Claims of other senders not renewed since `before` (a sender
    /// renews its claim while it works, see `outbox::HEARTBEAT`) belong to
    /// a sender that died or stalled: a message being sent may have gone,
    /// so it becomes unknown, keeping who claimed it and when, and is
    /// never queued again while that sender could still finish (see
    /// [Self::settle_unknown]); a Sent copy being filed goes back to
    /// unfiled.
    pub fn expire_claims(&self, account: AccountId, me: &str, before: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE outbox SET state = 'unknown'
              WHERE account = ?1 AND state = 'sending'
                AND (claim IS NULL OR claim <> ?2) AND claimed_at < ?3",
            params![account.0, me, before],
        )?;
        self.conn.execute(
            "UPDATE outbox SET state = 'unfiled', claim = NULL
              WHERE account = ?1 AND state = 'filing'
                AND (claim IS NULL OR claim <> ?2) AND claimed_at < ?3",
            params![account.0, me, before],
        )?;
        Ok(())
    }

    /// Renews the claim `me` holds on a message it is working on.
    pub fn touch_claim(&self, id: i64, me: &str, now: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE outbox SET claimed_at = ?3 WHERE id = ?1 AND claim = ?2",
            params![id, me, now],
        )?;
        Ok(())
    }

    /// Why a message of the outbox was refused, or why it may have gone.
    pub fn outgoing_error(&self, id: i64) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT error FROM outbox WHERE id = ?1", params![id], |r| {
                r.get(0)
            })
            .optional()?
            .flatten())
    }

    /// Who claims a message of the outbox, and when they last said so.
    pub fn outgoing_claim(&self, id: i64) -> Result<Option<(String, i64)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT claim, claimed_at FROM outbox WHERE id = ?1 AND claim IS NOT NULL",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// The server took the message `me` claimed: it leaves the outbox,
    /// or, when its copy is not in Sent yet, stays out of sight to be filed.
    /// Should the row no longer be ours (taken from a sender silent for
    /// long, then queued again), it went all the same: it must not go
    /// again, so a waiting or refused row of it is settled too; one
    /// another sender has claimed meanwhile can't be stopped any more.
    pub fn sent_outgoing(&self, id: i64, me: &str, filed: bool) -> Result<()> {
        let ours = if filed {
            self.conn.execute(
                "DELETE FROM outbox WHERE id = ?1 AND claim = ?2",
                params![id, me],
            )?
        } else {
            self.conn.execute(
                "UPDATE outbox SET state = 'unfiled', claim = NULL, error = NULL
                  WHERE id = ?1 AND claim = ?2",
                params![id, me],
            )?
        };
        if ours > 0 {
            return Ok(());
        }
        let settled = if filed {
            self.conn.execute(
                "DELETE FROM outbox WHERE id = ?1 AND state IN ('queued', 'unknown', 'refused')",
                params![id],
            )?
        } else {
            self.conn.execute(
                "UPDATE outbox SET state = 'unfiled', claim = NULL, error = NULL
                  WHERE id = ?1 AND state IN ('queued', 'unknown', 'refused')",
                params![id],
            )?
        };
        if settled == 0 && self.outgoing_state(id)?.is_some() {
            crate::feedback::log(
                crate::feedback::Level::Warn,
                "outbox",
                "a message went while another sender held it",
            );
        }
        Ok(())
    }

    /// Puts back a message `me` claimed but could not send now (offline, a
    /// 4xx, a refused password): it waits again.
    pub fn release_outgoing(&self, id: i64, me: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE outbox SET state = 'queued', claim = NULL WHERE id = ?1 AND claim = ?2",
            params![id, me],
        )?;
        Ok(())
    }

    /// Keeps why the server refused a message `me` claimed; it stays until
    /// the person opens or deletes it.
    pub fn refused_outgoing(&self, id: i64, me: &str, reason: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE outbox SET state = 'refused', error = ?3, claim = NULL
              WHERE id = ?1 AND claim = ?2",
            params![id, me, reason],
        )?;
        Ok(())
    }

    /// A message `me` claimed may have gone: it waits for the person.
    pub fn uncertain_outgoing(&self, id: i64, me: &str, detail: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE outbox SET state = 'unknown', error = ?3, claim = NULL
              WHERE id = ?1 AND claim = ?2",
            params![id, me, detail],
        )?;
        Ok(())
    }

    /// The server told whether a message that may have gone did: sent, it
    /// leaves the outbox; not sent, it waits again, but only when no
    /// sender could still be sending it: one settled by its own sender
    /// (no claim left), or whose sender has said nothing since
    /// `quiet_before`. A sender that only seemed dead may still finish,
    /// and the server would then have it twice.
    pub fn settle_unknown(&self, id: i64, sent: bool, quiet_before: i64) -> Result<()> {
        if sent {
            self.conn.execute(
                "DELETE FROM outbox WHERE id = ?1 AND state = 'unknown'",
                params![id],
            )?;
        } else {
            self.conn.execute(
                "UPDATE outbox SET state = 'queued', error = NULL, claim = NULL
                  WHERE id = ?1 AND state = 'unknown'
                    AND (claim IS NULL OR claimed_at < ?2)",
                params![id, quiet_before],
            )?;
        }
        Ok(())
    }

    /// The person asks to send a message of the outbox again now: waiting,
    /// refused or maybe sent, it goes back in the queue, due at once. Not
    /// one being sent; one left unknown by a sender that died still names
    /// it, and the person decides, as in [Self::take_outgoing]. Returns
    /// whether it was there to retry.
    pub fn retry_outgoing(&self, id: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE outbox SET state = 'queued', error = NULL, send_at = NULL, undo = 0,
                    claim = NULL
              WHERE id = ?1 AND state IN ('queued', 'refused', 'unknown')",
            params![id],
        )? == 1)
    }

    /// Keeps the message as it went (dated when it went), for its Sent copy.
    pub fn set_outgoing_raw(&self, id: i64, me: &str, raw: &[u8]) -> Result<()> {
        self.conn.execute(
            "UPDATE outbox SET raw = ?3 WHERE id = ?1 AND claim = ?2",
            params![id, me, raw],
        )?;
        Ok(())
    }
}

/// A draft's copy from its columns; None unless its account is known.
fn copy_of(
    account: Option<i64>,
    mailbox: Option<String>,
    uid: Option<u32>,
    uid_validity: Option<u32>,
) -> Option<DraftCopy> {
    Some(DraftCopy {
        account: AccountId(account?),
        mailbox: mailbox?,
        uid: uid?,
        uid_validity,
    })
}

/// Writes a message into the outbox, within the caller's transaction.
fn insert_outgoing(tx: &rusqlite::Connection, out: &Outgoing, queued_at: i64) -> Result<i64> {
    let json = |v: &Vec<String>| serde_json::to_string(v).unwrap_or_default();
    let d = &out.draft;
    // A number of its own, never one a message before it had.
    tx.execute("INSERT INTO outbox_number DEFAULT VALUES", [])?;
    let id = tx.last_insert_rowid();
    tx.execute("DELETE FROM outbox_number WHERE id < ?1", params![id])?;
    tx.execute(
        "INSERT INTO outbox (account, from_name, from_email, to_list, cc_list, bcc_list,
             subject, body, in_reply_to, refs, signature, message_id, mail_from,
             recipients, raw, saved_mailbox, saved_uid, queued_at, send_at, marks, undo,
             plain_text, read_receipt, high_priority, redirect, saved_account,
             saved_validity, id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
             ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28)",
        params![
            out.account.0,
            d.from_name,
            d.from_email,
            json(&d.to),
            json(&d.cc),
            json(&d.bcc),
            d.subject,
            d.body,
            d.in_reply_to,
            json(&d.references),
            d.signature.as_ref().map(|s| s.id),
            out.ready.message_id,
            out.ready.from,
            json(&out.ready.recipients),
            out.ready.raw,
            out.saved.as_ref().map(|s| s.mailbox.as_str()),
            out.saved.as_ref().map(|s| s.uid),
            queued_at,
            out.send_at,
            crate::rich::encode(&d.marks).unwrap_or_default(),
            out.undo,
            d.plain_text,
            d.read_receipt,
            d.high_priority,
            out.redirect,
            out.saved.as_ref().map(|s| s.account.0),
            out.saved.as_ref().and_then(|s| s.uid_validity),
            id,
        ],
    )?;
    for (i, f) in d.files.iter().enumerate() {
        tx.execute(
            "INSERT INTO outbox_file (outbox, position, name, mime, data)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, i as i64, f.name, f.mime, f.data],
        )?;
    }
    for (i, image) in d.images.iter().enumerate() {
        tx.execute(
            "INSERT INTO outbox_image (outbox, position, cid, name, mime, data)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, i as i64, image.cid, image.name, image.mime, image.data],
        )?;
    }
    Ok(id)
}
