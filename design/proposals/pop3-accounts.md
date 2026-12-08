# POP3 accounts: technical plan

Companion to [pop3-accounts.html](pop3-accounts.html) (boards B1 to B6). **Approved by Matteo on
December 7, 2026** (decisions at the end); nothing is built yet, and the boards stay *Mockup only*
until the app PRs.

## Changed after review (December 7, 2026)

The plan was reviewed against the code after approval. The decisions stand; the review added
engineering detail. **For the engine client PR (PR 2 below, the first code PR, already in
progress)** these points of section 1 are new and its review checks them:

1. **Hard ceiling = `guard::MESSAGE_MAX` (160 MiB)**, not the 200 MB written before. 25 MB stays the
   automatic-download limit (decision 4).
2. **`RETR` and `TOP` are capped while streaming**: the client counts bytes as they arrive and
   stops at the cap whatever `LIST` said; `LIST` sizes are hints, never trusted.
3. **Listing bounds**: `CAPA` at most 64 lines; `UIDL`/`LIST` at most 1,000,000 entries and never
   more than `STAT` announced; each line at most 8 KiB; a `UIDL` must be 1 to 70 characters in
   `0x21..=0x7E` (RFC 1939). An entry that breaks this, and every entry whose `UIDL` appears twice in
   one listing, is ignored: never downloaded, never deleted.
4. **`TOP n 0`** keeps at most 256 KiB of header bytes; the rest of the answer is read and dropped.
5. **No CR, LF or NUL** in any argument the client sends (`USER`, `PASS`, SASL initial responses):
   refused locally before anything is written to the socket.
6. **SCRAM-SHA-256** (new in core; no SCRAM code exists today): PBKDF2 iteration count from the
   server accepted only in 4,096..=600,000 (outside: login fails, no fallback); the server nonce must
   start with ours; the server signature is compared in constant time (`subtle`, already a
   dependency); no `-PLUS` channel binding in phase 1.
7. **No silent downgrade**: once a mechanism was tried and the server said the credentials are wrong
   (`-ERR [AUTH]` or a SASL failure), the client does not retry with a weaker mechanism in the same
   or a later session; it reports a sign-in error. Falling back is allowed only when a mechanism is
   not offered or the server answers that it is unsupported.
8. **STLS on port 110 must succeed with a verified certificate** before anything else is sent, also
   when the address was only guessed (section 4).

The other changes (local storage of whole messages, moves, the sync space with older builds,
retention states, autoconfig, sending, the PR split) are in sections 2 to 8 and are for later PRs.
A second review of those later sections changed:

- **Whole messages are kept in a separate database, `originals.db`**, next to the main one and
  keyed by an immutable `message.original_id`, not in a table of the main database: the update
  backup (`VACUUM INTO`) and `compact()` would copy every original, and a move would rewrite it
  (section 3, "Whole messages kept here").
- **`move_local` defers foreign key checks to the commit** (`attachment_unavailable` hangs off
  `attachment`), **re-fills the search index's body** for the moved message, inserts with an explicit
  column list (never `id`) and never touches an original (section 3, "Moves").
- **Retention**: switching *into* "after N days" from either other choice, and shortening N, restart
  the count (`pop3_keep_since = now`) with the same confirmation (section 3, "Retention").
- Smaller points: `AccountCourier` takes an optional store (`remote::send` has none); a device's
  advertised `schema` is pushed as soon as it rises and merged as a maximum (section 5);
  `rusqlite`'s `blob` feature; `pop3_seen` is named in the `MESSAGE_CHILDREN` test's exemptions.

## Goal and limits

- Receive mail from providers that offer POP3 and no IMAP or JMAP. IMAP and JMAP stay first
  everywhere: the lookup offers POP3 only when it finds nothing else, or when the person picks it in
  the manual form.
- Sending stays SMTP, as for IMAP accounts (`smtp.rs`, the outbox and its `Courier`).
- The server holds only the inbox. Sent, Drafts, Archive, Trash, Junk, folders of one's own, and
  every flag (read, starred, labels) live in the local database of each device, **including the
  whole message as received** (section 3): once POP3 mail is on the device, nothing about it is
  fetched from the server again.
- No new data leaves the device: POP3 talks only to the person's server, like IMAP.

## 1. The POP3 client (`core/src/pop3.rs`)

A small hand-written client over the existing TLS layer (`tls.rs`), in the style of `imap.rs`. No
new crate is needed: POP3 is line-based and short (RFC 1939, 2449, 2595, 5034). SCRAM uses `sha2` and
`subtle` (already `core` dependencies) and `hmac`, already in the lock file through other crates and
added as a direct dependency; PBKDF2 is the few lines of RFC 8018 over `hmac`, tested against RFC
7677's example.

| Part | What it does |
| --- | --- |
| Connect | `Security::Tls`: TLS from the first byte (995). `Security::StartTls`: read the greeting, `CAPA`, require `STLS` in it, send `STLS`, upgrade with `tls::connect`, then `CAPA` again (the pre-TLS answer is discarded). Certificate check and pinning as `tls.rs` does today. |
| No plaintext | `Security::None` is refused for POP3 outside tests (see the threat model). If `STLS` is missing or fails, the connection stops before any credential is sent; the account shows B6 state 1 (while adding) or 2 (later). |
| Login | In order of preference among what `CAPA`/`SASL` offers: `AUTH XOAUTH2`/`OAUTHBEARER` (only for a provider we have OAuth for, none needed in phase 1), `AUTH SCRAM-SHA-256`, `AUTH PLAIN` (RFC 5034, over TLS), `USER`/`PASS`. `APOP` (MD5 of a server timestamp) is not used: it adds nothing over TLS and needs the password kept in a recoverable form on the server. `AUTH LOGIN` only if nothing else is offered. Every login runs inside TLS. Arguments with CR, LF or NUL are refused before sending. A wrong-credentials answer ends the login: no weaker mechanism is tried after it (only "not offered" or "unsupported" moves to the next one). |
| SCRAM-SHA-256 | RFC 5802/7677 without channel binding (`n,,`). Client nonce from the OS RNG; the server's nonce must extend it; iteration count accepted only in 4,096..=600,000; salt at most 1 KiB; server signature checked in constant time (`subtle::ConstantTimeEq`), and a missing or wrong one fails the login even if the server said `+OK`. |
| Listing | `STAT` (count and size, shown in B3), `UIDL` (the stable id of each message), `LIST` (sizes). `CAPA` at most 64 lines. `UIDL` and `LIST` at most 1,000,000 entries and never more than `STAT`'s count. A `UIDL` must be 1..=70 characters in `0x21..=0x7E`; an invalid one, and any `UIDL` listed twice, is ignored (never downloaded, never deleted). |
| Dedupe | Keyed by `UIDL`. A server without `UIDL` (neither in `CAPA` nor answering the command) is refused at sign-in: B6 state 6 (decision 5). |
| Download | `RETR n`, newest first (POP3 numbers messages oldest first, so from `n = count` down). Each body is streamed to a private temporary file (the app folder, `private_files`), counted byte by byte, then parsed by the existing message parser and stored with its original (section 3). Messages whose `LIST` size is over 25 MB (decision 4) are not retrieved: `TOP n 0` gives their headers for the placeholder row (B6 state 5), and `RETR` runs when the person taps Download. |
| Previews | Not with `TOP`: the full body comes with `RETR` for every message under the limit, so previews come from the stored body, as for IMAP. `TOP n 0` only for oversized ones, keeping at most 256 KiB of headers. |
| Delete | `DELE n` for the UIDLs the retention rule (B3) picks (section 3, "Retention"), then `QUIT` (POP3 deletes only at a clean `QUIT`; a dropped connection deletes nothing, so the next check simply tries again). |
| Lock | `-ERR [IN-USE]` (RFC 2449) or a login refused while another client holds the maildrop: retried with the usual backoff (`backoff.rs`), shown as B6 state 3. `[AUTH]` and `[SYS/TEMP]`/`[SYS/PERM]` map to the existing sign-in and server errors. |
| Limits | Line length 8 KiB for commands and listings (`UIDL` of 1 million messages is about 30 MB, read in a streaming way, never held whole). Body size: 25 MB for automatic download (decision 4); after Download, a hard ceiling of `guard::MESSAGE_MAX` (160 MiB), the engine's ceiling for any whole message. Both are enforced while the answer streams in, never from `LIST`: past the cap the client stops reading, drops the connection without `QUIT` (so nothing of that session is deleted) and marks that `UIDL` `too_large`, so the next check doesn't try it again automatically. Connect timeout 15 s, per-command timeout 60 s, idle `NOOP` never needed (sessions are short). One connection per account at a time. |
| Session length | A check is one session: connect, login, `STAT`, `UIDL`, `LIST`, `DELE` the due ones (bodies committed in earlier sessions), `RETR` the new ones, `QUIT`. A first download of a very large mailbox is cut into sessions of at most 500 messages or 10 minutes, so deletions and progress are saved often and the server's lock is released. |

Errors are typed (`Pop3Error`) and mapped into the same `remote` error kinds IMAP uses, so the app's
sign-in notice, "Tell me when it can't sign in" and the Connection card need no POP3-specific code
except the new states in B6.

## 2. How it fits the engine

The engine dispatches by `match`, not by trait (`remote.rs`: `enum Remote { Imap, Jmap }`). POP3
becomes a third arm, and most arms are trivial because the server can do almost nothing:

| `Remote` method | POP3 |
| --- | --- |
| `sync_round` | One check (above), then the local inbox scan used by unified views. |
| `set_seen`, flags, labels, folder create/rename/delete | Local only: applied to the store and **never queued** in `pending_change`. |
| `move_to` | Local only: `Store::move_local` (section 3, "Moves"). |
| `raw`, `raw_many`, `attachment` | Read the stored original (`originals.db`, section 3) and never open a connection; `attachment` cuts the part out of the original with the existing MIME parser. A too-large placeholder answers "not downloaded", as `Whole::TooLarge` does for export today. |
| Delete / Erase | Local, plus "delete on the server" marks for the retention rule `when deleted here` (B3), done at the next check. Only **Erase** (Delete forever) and **Empty Trash** mark; moving to Trash, Archive or a folder never does. |
| `append_draft` | Local only: the draft is kept in the account's local Drafts folder with its original, never uploaded. |
| `space_notes/put/remove` | Not available: a POP3 account can't hold the sync space (B5). |
| `watch` | No IDLE: a timer at the account's interval (5, 15, 30, 60 min, or manual; 15 min for a new account, decision 7), plus a check when the app comes to the front and on "Check now". |
| Contacts, Away message | None: B3 hides both cards for POP3, CardDAV discovery is skipped for POP3 accounts, and Sieve/away code returns "not available" (`away.rs`, `sieve.rs` get a POP3 arm). |

Callers that read the original before opening a connection (`app/rust/src/api/reply.rs`
`raw_message` for forward and View source, attachment opening, `transfer.rs` export) first ask
`Store::original` and use it when present, for every account kind; for POP3 it is always
present except for placeholders, so no connection is opened. Export of a POP3 account uses the
local source (as `transfer::Offline` does), never `RemoteSource`.

**Sending and the Sent copy.** `AccountCourier` (`remote.rs`) has no store today. It gains an
optional one: `AccountCourier::new(account, login, store: Option<&Mutex<Store>>)`. Both callers in
`app/rust/src/api/engine.rs` hold the engine's store and pass it; `remote::send` (the check and
test helper, `remote.rs`) has none and passes `None`, so its signature stays. For POP3:

- `send`: `SmtpConfig::for_account` gets a `Pop3` arm (SMTP settings are the same shape), so the
  `expect("IMAP account")` calls never fire; every `expect("IMAP account")` (5 today) and every
  `ImapConfig::for_account` caller is checked to return `None` or take the POP3 path.
- `file`: writes the sent message, with its original, into the account's local Sent through
  `Store::file_local(account, "Sent", raw, message_id)` and returns `Filing::Ours("Sent")`; no new
  `Filing` variant. It is idempotent by `Message-ID` (a crash between filing and
  `sent_outgoing` files it once), and never fails for network reasons. Without a store (only
  `remote::send`) it returns `Filing::Missing("no local store")`; IMAP and JMAP filing ignore the
  store and behave as today.

Android's background service runs the same check at the account's interval (the OS may stretch it),
and notifications use the existing new-mail path.

## 3. Store changes

The store is IMAP-shaped: messages are keyed `(account, mailbox, uid)`, folders live in `mailbox`
and `account_folder`, roles in `folder_role`, server changes in `pending_change`. JMAP already fits
in by faking UIDs (`jmap_email`, `jmap_mailbox.next_uid`). POP3 follows the same pattern, so the
list, reader, search and unified views keep one code path.

New migration (one entry in `MIGRATIONS`, `store.rs`):

```sql
-- account: the kind gains 'pop3'; incoming host/port/security reuse imap_host, imap_port,
-- imap_security (renamed in the API as "incoming"), so no column is added for the server.
ALTER TABLE account ADD COLUMN pop3_check_minutes INTEGER;   -- NULL = manual; new accounts 15
ALTER TABLE account ADD COLUMN pop3_keep TEXT;              -- 'keep' (new accounts) | 'days' | 'deleted'
ALTER TABLE account ADD COLUMN pop3_keep_days INTEGER;
ALTER TABLE account ADD COLUMN pop3_keep_since INTEGER;     -- unix s; when 'days' was chosen (grace)
-- Device-only (space_merge Spec.local for "account"): where the account came from, section 5.
ALTER TABLE account ADD COLUMN arrived_from TEXT;           -- a device name, or NULL
ALTER TABLE account ADD COLUMN arrived_dismissed INTEGER NOT NULL DEFAULT 0;

-- Folders that exist only on this device, and their UID counter.
ALTER TABLE mailbox ADD COLUMN local INTEGER NOT NULL DEFAULT 0;
ALTER TABLE mailbox ADD COLUMN next_uid INTEGER;            -- set for local = 1, NULL otherwise

-- A POP3 email still on the server only (B6 state 5): its LIST size, on the row itself so the
-- list and MessageSummary read it without a join. NULL for every other message.
ALTER TABLE message ADD COLUMN server_only_size INTEGER;
-- Its whole message in originals.db (below). Set once, never changed, copied by moves.
ALTER TABLE message ADD COLUMN original_id INTEGER;
CREATE INDEX message_original ON message(original_id) WHERE original_id IS NOT NULL;

-- What this device took from the server, so nothing downloads twice.
CREATE TABLE pop3_seen (
  account    INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
  uidl       TEXT NOT NULL,                -- 1..=70 chars 0x21..0x7E (RFC 1939), checked in pop3.rs
  size       INTEGER NOT NULL,             -- the LIST octets when first seen
  first_seen INTEGER NOT NULL,             -- unix seconds, for "after N days"
  state      TEXT NOT NULL,                -- 'stored' | 'too_large' | 'delete_due' | 'deleted'
  mailbox    TEXT,                         -- where the local message is now, when there is one
  uid        INTEGER,
  gone_since INTEGER,                      -- unix s; first check that didn't list it
  PRIMARY KEY (account, uidl)
) WITHOUT ROWID;
CREATE INDEX pop3_seen_due ON pop3_seen(account, state, first_seen);
CREATE INDEX pop3_seen_message ON pop3_seen(account, mailbox, uid);
```

### Whole messages kept here (`originals.db`)

Attachments, forward as attachment, View source and mbox export all read the whole message from the
server today (`remote.raw`/`raw_many`/`attachment`; the `attachment` table holds metadata only). For
POP3 the server may no longer have it, so the device keeps it.

**What is kept**: every downloaded POP3 message, every message sent from a POP3 account (its Sent
copy), every saved draft of a POP3 account, every message imported into a POP3 account's folders.

**Where: a second SQLite database, `originals.db`**, in the same private folder as the main one
(`private_files::folder`; the file, its `-wal` and `-shm` get `private_files::database`). Not a table
of the main database, because the main database is copied whole more often than mail arrives: the
update backup (`back_up`, `VACUUM INTO`) runs before every migration, `compact()` rewrites the file
and needs twice its size free, and a 2 GB mailbox of originals would make both slow and likely to
fail for room. Not loose files either: one file per message means directory scans, a rename dance
for atomicity and more ways to leave debris. One small schema, written once and never rewritten:

```sql
-- originals.db, its own user_version and migrations (additive only), auto_vacuum = INCREMENTAL
-- set when the file is made, WAL like the main database.
CREATE TABLE original (
  id      INTEGER PRIMARY KEY AUTOINCREMENT, -- never reused: a stale reference finds nothing
  account INTEGER NOT NULL,                  -- for account removal and Storage, no foreign key
  size    INTEGER NOT NULL,                  -- octets before compression
  stored  INTEGER NOT NULL,                  -- octets of data
  made_at INTEGER NOT NULL,                  -- unix s, for the orphan sweep's grace
  data    BLOB NOT NULL                      -- raw RFC 822, deflate (flate2)
);
CREATE INDEX original_account ON original(account);
```

- **Key**: `message.original_id` points at `original.id`. It is set when the message row is made
  (or when a placeholder is downloaded) and never changes. A move copies it with the row (section 3,
  "Moves"), so **moving never reads or writes the blob**; only the main database's small row moves.
- **Writing** (the order makes a crash leave at most an orphan, never a message without its
  original): 1. stream the message from the private temporary file into `originals.db` with
  incremental blob I/O (`zeroblob(stored)`, then `Connection::blob_open`; needs `rusqlite`'s `blob`
  feature, added in `core/Cargo.toml`), so 160 MiB is never held twice in memory, and commit;
  2. insert the `message` row with that `original_id` in the main database's transaction. POP3's
  `DELE` comes only after step 2 has committed (section 6).
- **Deleting** (Erase, Empty Trash, removing a local folder): the main transaction deletes the
  `message` rows; after it commits, the same call deletes their `original` rows. A crash in between
  leaves orphans, which the sweep removes.
- **Orphan sweep** (in `maintain`, in batches like account removal): `original` rows whose `id` no
  main `message.original_id` names and whose `made_at` is more than 1 hour old (so a write between
  its two steps is never swept). The check uses `ATTACH` of the main database read-only from the
  originals connection, `message_original` keeps it an index lookup per batch.
- **Consistency check** (same pass, cheap): a `message` whose `original_id` finds no row (e.g. the
  originals file was lost or restored from an older copy) gets `original_id = NULL` and reads as a
  placeholder "Original not on this device" (the B6 state 5 row, without Download when the server no
  longer lists it), never an error loop.
- **Removing the account** (`start_removing_account`, then `maintain`): messages go in batches as
  today, then `DELETE FROM original WHERE account = ?` in batches; `PRAGMA incremental_vacuum` gives
  the room back.
- **Compression**: deflate via `flate2`, already in the dependency tree through `zip`; added as a
  direct dependency of `core`, no new crate. Mail compresses by roughly a quarter to a half.
- **Backups and export.** The update backup covers the main database only: an update never
  migrates `originals.db` destructively (its migrations are additive and run after the main one), so
  it needs no copy of its own; if the main database is rolled back to `.before-update`, originals of
  mail that arrived since become orphans and the main database's `pop3_seen` is rolled back with it,
  so the messages are downloaded again while the server still has them. The person's own backup of
  local-only mail is mbox export (B3's "Export these folders"), which reads originals.
- **Storage accounting**: `AccountStorage` gains `originals: u64` (`SUM(stored)` by account in
  `originals.db`), shown in Settings › Storage under the account, and the file's free pages count in
  "free". Nothing in Storage's clean-ups ever drops an original, a body or a message of a local
  mailbox: it is the only copy. `clear_mailbox` and `drop_renumbered` (UIDVALIDITY changes) refuse
  a `local = 1` mailbox. `compact()` and `back_up()` are unchanged and never open `originals.db`.

### Local folders (decision 1)

In the sidebar and in Organizing › Folders & labels they sit under their account, after Inbox and a
quiet "On this device" line (B4, alternative A).

- A POP3 account gets, **in one transaction with the account row**, ordinary `mailbox` rows
  (`INBOX`, `Sent`, `Drafts`, `Archive`, `Trash`, `Junk`) with `local = 1`, `uid_validity = 1`,
  `next_uid = 1`; their `folder_role` rows; and `account_folder` rows (name, depth 0, position,
  `selectable = 1`) so the sidebar and the move sheet list them like server folders. This is
  `Store::make_local_folders(account)`, idempotent, called when the account is added by hand, by the
  settings file import, and by `space_apply` when a POP3 account arrives from the sync space.
- **Snoozed** (`Folder::Snoozed`, `model.rs`): as for IMAP, the account's Snoozed folder is made on
  the first snooze, here as a local folder with its role.
- Folders the person makes are more `mailbox` + `account_folder` rows with `local = 1`.
- **Special folders** (B4, phone row): the six roles are fixed for POP3, so the row opens a read-only
  list of the folders and their jobs.
- UIDs come from `mailbox.next_uid`, read and increased in the same transaction that inserts.

### Moves (`Store::move_local`)

Foreign keys are on (`store.rs`, `PRAGMA foreign_keys = ON`) and the tables that hang off a message
(`message_body`, `attachment`, `attachment_thumb`, `inline_image`, `pec_receipt`, `message_asks`,
`sender_check`, …) reference `message(account, mailbox, uid)` with `ON DELETE CASCADE` and no
`ON UPDATE`; `attachment_unavailable` references `attachment(account, mailbox, uid, part)` the same
way (a child of a child); others hold `(account, mailbox, uid)` with no foreign key
(`message_labels`, `vault_card`, `preview_stale`, …). None of these keys is deferrable. So a move is
**never an `UPDATE` of the message key**, and the child keys need care too: updating `attachment`
first leaves `attachment_unavailable` pointing at a key that no longer exists, updating
`attachment_unavailable` first points it at one that doesn't exist yet, and either fails at once.
The move transaction therefore starts with **`PRAGMA defer_foreign_keys = ON`**: every foreign key
is checked at `COMMIT` instead of per statement, so the child updates of step 3 can run in any
order, and a key left wrong anywhere still fails the commit and rolls the whole move back. This is
chosen over copying `attachment` rows to the new key and deleting the old ones (with
`attachment_unavailable` updated in between) because it holds for any future child of a child
without a special case in the loop, and the pragma resets by itself when the transaction ends, so
no other write runs with deferred keys. `ON DELETE CASCADE` still fires immediately (step 6 finds
no children left). In one transaction, per message:

1. take a new UID from the target's `next_uid`;
2. `INSERT INTO message (account, mailbox, uid, folder, …) SELECT account, target, new_uid,
   target_role, … FROM message WHERE (account, mailbox, uid) = old`, with an **explicit column
   list** read once from `pragma_table_info('message')` **leaving out `id`**: on a database that
   was compacted, `give_messages_an_id` made `id` the `INTEGER PRIMARY KEY`, and the new row must
   get a new one (the old row still holds the old). `folder` is the target's role (as
   `folder_role` says); `original_id` and `snooze_until` are copied as they are;
3. for every table in `MESSAGE_CHILDREN` (including `attachment_unavailable`), `UPDATE … SET
   mailbox = target, uid = new_uid WHERE (account, mailbox, uid) = old` (the new parent exists; the
   `attachment` → `attachment_unavailable` key is consistent again once both are updated, which the
   deferred check sees at `COMMIT`);
4. **re-fill the search index's body**: the `message_fts_insert` trigger ran at step 2 while
   `message_body` still pointed at the old key, so it indexed `''`, and no trigger fires on an
   `UPDATE` of `message_body` (the old row's index entry goes with it at step 6). So
   `UPDATE message_fts SET body = COALESCE((SELECT text FROM message_body WHERE (account, mailbox,
   uid) = new), '') WHERE rowid = <new message rowid>` (`last_insert_rowid()` from step 2). The body can't be
   moved before step 2 instead: `message_body`'s foreign key needs the new parent to exist;
5. `UPDATE pop3_seen SET mailbox = target, uid = new_uid WHERE (account, mailbox, uid) = old`
   (indexed by `pop3_seen_message`);
6. `DELETE` the old `message` row, which has no children left (`message_fts_delete` drops its index
   entry).

No step reads or writes an original: it lives in `originals.db` under the unchanged `original_id`.

`MESSAGE_CHILDREN` is one list in `store.rs`; a test reads `sqlite_master` and fails when a table
with `account`, `mailbox` and `uid` columns is neither in it nor in a short `MESSAGE_CHILDREN_EXEMPT`
list with the reason, so a future table can't be left behind. `pop3_seen` is in the exempt list
("moved by step 5: its `mailbox`/`uid` are nullable and it outlives the message"), and so is
`message_fts` if it ever gains those columns (it is keyed by rowid, step 4). Rows keyed by `Message-ID` (`snooze`, `reply_reminder`) need nothing; `snooze_until` is a
column of `message` and is copied with it. `pop3_seen` moving in the same transaction is what keeps
"delete when deleted here" pointed at the right server message.

### No server queue, model, settings file

- **No server queue.** The `pending` layer skips any change whose mailbox is `local = 1` (for POP3
  that is every mailbox). A guard test asserts that no `pending_change` row is ever written for a
  POP3 account.
- **`model.rs`.** `AccountKind::Pop3 { pop3: Server, smtp: Server, username, keep: Keep, check:
  Option<u16> }`. `StoreError::UnknownKind` stays, but `Store::accounts()` no longer fails the whole
  list on it (section 5).
- **Settings file and import.** `settings_file.rs` already skips `"kind":"pop3"`; it starts reading
  it (its test fixture already has one) and calls `make_local_folders`. Import and export (mbox)
  works on local folders as on any folder, reading originals, so B3's "Export these folders" needs no
  new format.
- **Removing the account** deletes its local folders and originals with it (as today for IMAP
  caches), after the dialog says they exist only here (B3 note).

### Retention (B3, decision 3)

States of a `pop3_seen` row:

| State | Meaning | Becomes |
| --- | --- | --- |
| `stored` | downloaded; `mailbox`/`uid` point at the local message, or are NULL if it was erased here under a rule that doesn't delete on the server | `delete_due` (Erase or Empty Trash under `deleted`), `deleted` (`DELE` done, or gone from the server) |
| `too_large` | placeholder row (`message.server_only_size` set), body not here | `stored` (Download), `deleted` (gone from the server: the row says "No longer on the server" and Download fails with that message, no error loop) |
| `delete_due` | erased here under "when I delete it here"; `mailbox`/`uid` NULL | `deleted` (`DELE` done, or gone from the server) |
| `deleted` | no longer on the server | dropped 30 days after `gone_since` |

- **What gets `DELE`**: rows with `state IN ('stored', 'delete_due')` whose `UIDL` is in this
  session's listing **and** whose `size` equals this session's `LIST` octets, picked by the rule:
  `days`: `stored` rows whose `first_seen` (or `pop3_keep_since` if later) is older than N days,
  plus `delete_due` rows; `deleted`: `delete_due` only; `keep`: none. **Never `too_large`.**
- **A `UIDL` not listed any more**: `gone_since` is set at the first check that misses it, and the
  row becomes `deleted` (a `stored` message stays in its folder here; that is the point of POP3).
  If it shows up again within 30 days it is not downloaded again.
- **Switching into "after N days"**, from "keep" **or** from "when I delete it here": counting
  starts at the switch (`pop3_keep_since = now`), so nothing already on the server is deleted in
  bulk at the next check. The confirmation under the choice says so: "Emails already on the server
  are deleted 14 days from now, newer ones 14 days after they arrive."
- **Shortening N** while on "after N days" (e.g. 30 → 7) does the same: `pop3_keep_since = now`
  and the same confirmation with the new number, since otherwise every message between 7 and 30
  days old would go at the next check. Lengthening N needs nothing (it only deletes later).
- **Switching to "when I delete it here"** applies to what is erased from then on.
- **Switching to "keep"** deletes nothing more on the server: pending `delete_due` rows go back to
  `stored` with `mailbox`/`uid` NULL (the person erased them here, and the server keeps its copy).
  A later switch into a delete rule doesn't bring them back as `delete_due`; under "after N days"
  they are `stored` rows like the others, counted from `pop3_keep_since`.
- **Multi-device**: each device runs the rule on what it downloaded (section 5).

Scale: `pop3_seen` is one short row per message ever downloaded; the existing scale test gains a
POP3 mailbox of 100,000 UIDLs to check that a check with nothing new stays a single indexed scan, and
`hot_lookups_use_an_index` gains the `pop3_seen` due query, the `pop3_seen_message` lookup and the
list query with `server_only_size` (no new join, so it stays green).

## 4. Autoconfig

- `Settings.imap` (`autoconfig.rs`) becomes `incoming: Incoming`, with `enum Incoming { Imap(Server),
  Pop3(Server) }`, so a result always has exactly one incoming server; callers (the bridge's add
  account flow) match on it.
- `autoconfig.rs::parse` reads `incomingServer type="pop3"` too, but only keeps it when the same
  document has no `imap` entry.
- `trusted_settings` checks the incoming host whatever its kind, `pop3` included, on every path that
  uses it today (both https autoconfig URLs and the plain-http fallback).
- DNS SRV (RFC 6186, not used by mail autoconfig today): `_imaps._tcp`, `_imap._tcp` first, then
  `_pop3s._tcp`, `_pop3._tcp`. SRV is unauthenticated, so an answer is kept only when its target
  passes `trusted_settings` (the address's domain or a subdomain, or a known provider), as
  `docs/threat-model.md` already says for CalDAV/CardDAV discovery. A target of `.` means the service
  is not offered: that protocol's lookup stops there.
- `guess`: `imap.`/`mail.` on 993 first (as today); only when none answers, `pop.`/`pop3.`/`mail.`
  on 995 (TCP open, like 993 today; the certificate is verified at sign-in), and then the same hosts
  on 110 **only if** the server offers `STLS` and the upgrade succeeds with a verified certificate
  (`first_open` is TCP-only today; POP3 on 110 gets a real probe).
- JMAP's `.well-known/jmap` and the known providers keep priority over all of it.
- `socketType=plain` stays rejected, as today.

## 5. The sync space and other devices

- The space already carries the `account` table, keyed by address, and the password stays in each
  keychain. A POP3 account travels like any other (decision 2, alternative A of B5), with its
  retention and interval settings: every linked device adds it, asks its own keychain for the
  password and downloads the inbox by itself. Its local folders start empty on each device
  (`make_local_folders` runs in `space_apply` for an arriving POP3 account).
- **"Came from"**: `space_apply` sets `account.arrived_from` to the name of the device whose copy
  brought the row (from the space's device list) when it adds an account here; the account's details
  show "Home came from Anna's MacBook." until dismissed (`arrived_dismissed = 1`). Both columns are
  in `Spec.local` for `account`, so they never sync.
- `pop3_seen`, `originals.db`, `message.original_id`, local folders and every flag are **not**
  added to `SYNCED`: they are device state.
- `space_sync::Folder` refuses a POP3 account as the sync mailbox; the picker greys it out (B5), and
  with only POP3 accounts "Turn on sync" is disabled.
- **Removal from another device.** `space_apply` holds an account's removal today only when it holds
  the space or has outbox, drafts or `pending_change` waiting (`store/space_rows.rs`). For POP3 the
  mail itself exists only here, so `Held` gains `local_only: u32` (messages of the account in
  `local = 1` mailboxes) and a POP3 account with any is held. The held card says "Home has 1,240
  emails only on this device. Export them first?" with **Export** (Settings › Import and export,
  this account picked) and **Remove anyway**.
- **Rules that target a local folder.** Rules sync; local folders don't. When a rule's target
  folder doesn't exist on this device, the rule doesn't move the email (it stays in Inbox) and the
  rule's row in Organizing › Rules says "Receipts isn't on this device" with **Create it here**.
  Nothing is created silently.
- Retention runs per device on what that device downloaded. With two or more devices downloading and
  a delete rule on, B5's amber line warns; the engine knows the count from the space's device list.
  The line depends on the rule: for "after N days" it is the drawn one ("One that stays off longer
  than 14 days misses what the other deleted from the server."); for "when I delete it here" it reads
  "Emptying Trash on one deletes from the server what the other may not have downloaded yet."

### Older builds and the sync space

An older build that reads a space with a POP3 account breaks today: `space_apply` inserts account
rows even when the space's schema is newer than its own (`space_sync.rs`, `outdated` only stops
writing), and `Store::accounts()` then fails the whole list with `UnknownKind("pop3")`. Plan:

1. **Preparatory release, before any build can make a POP3 account** (its own small PR, shipped in a
   release first): `space_apply` skips account rows whose `kind` it doesn't know (they stay in the
   space document untouched, and rows that point at them wait as for a missing reference, which the
   code already does); `Store::accounts()` skips an unknown kind with a log line instead of failing;
   `Device` gains `schema: u32` (`#[serde(default)]`), the highest synced schema the device
   understands, written by every build from then on. Two details make it reliable:
   - **Pushed when it rises.** `space_sync`'s `pushed` today waits for a table change or
     `stale_seen` (`TOUCH_EVERY`); it also becomes true when the space's entry for this device
     has `schema < SCHEMA` (or none), so an updated device advertises itself at its next sync, not
     hours later, and the gate below opens promptly.
   - **Merged as a maximum.** Where `open_copies` merges the device lists of several accepted
     copies (it already takes `last_seen = max`), `schema` is merged the same way (`x.schema =
     x.schema.max(d.schema)`), so an older copy can't lower it. A device never lowers its own.
2. **`SCHEMA` 1 → 2** in the POP3 release: the account table gains synced columns. Builds on schema 1
   keep reading what they understand and stop writing (today's `outdated`), as designed.
3. **Gate**: a POP3 account is written to the space only when every device in the space's list seen
   within the horizon advertises `schema >= 2`. Until then it stays on this device, and B5's account
   row says "Waiting for Pixel 8 to update Piuma." The gate is applied in `space_scan`
   (`store/space_rows.rs`), **before** a row enters `local.doc`, the same way `local.held` is: the
   gated account's `account` row, its `SECRETS` row and every row that depends on it (as listed for a
   held account) are marked present and skipped, so they are neither stamped into the document nor
   removed. Not in `writable()` (`space_sync.rs`), which filters only what is written: a row kept out
   there but already in `local.doc` would carry a stamp, and after a reconnect past the horizon
   (`stale_before` set) `gone_there` would see it stamped before the horizon and missing from the
   space, and tombstone the gated account here, removing it from this device. A `FORMAT` bump is not used: it would stop sync
   for every older device, POP3 or not.

## 6. Threat model notes

`docs/threat-model.md` gets a POP3 section in the engine client PR (PR 2), with these points:

- **Credentials only inside TLS.** POP3 `USER`/`PASS` and `AUTH PLAIN` send the password as is, so
  TLS is mandatory: implicit TLS or STLS, verified the same way as IMAP (system roots, the existing
  pinning for self-signed servers the person accepted). No plaintext fallback, no "connect anyway".
- **STARTTLS stripping.** An attacker on the path can remove `STLS` from `CAPA`. The client never
  continues without it when the account says STARTTLS; it stops before `USER` and shows B6 state 2,
  and sends one sign-in notice. The pre-TLS `CAPA` and greeting are thrown away after the upgrade
  (no command injection carried over the upgrade, cf. CVE-2011-0411-style buffering: the read buffer
  must be empty when `STLS` succeeds, otherwise the connection is dropped).
- **No downgrade.** After a wrong-credentials answer to one mechanism, no weaker one is tried; SCRAM
  verifies the server signature in constant time and bounds the iteration count (section 1).
- **Injection.** CR, LF and NUL are refused in every argument the client sends.
- **`Security::None`** remains in the model for local test servers only: for POP3 the engine accepts
  it only with a loopback host in debug and test builds. (The same guard is worth adding for IMAP
  and SMTP; out of scope here, noted as a follow-up.)
- **Hostile server.** Over-long lines, a `UIDL` list that never ends, more entries than `STAT`,
  malformed or duplicate `UIDL`s, huge or endless `RETR` and `TOP` answers, dot-stuffing tricks and
  non-UTF-8 bytes are bounded by the limits in section 1 (sizes enforced while streaming, `LIST`
  never trusted); bodies go through the same hardened parser and HTML sanitiser as IMAP mail. A
  server that renumbers or reuses UIDLs can at worst make the device download a message again; it
  can never make Piuma delete a message it did not store: deletion is only for UIDLs in `pop3_seen`
  with `state IN ('stored', 'delete_due')`, never `too_large`, listed once in this session, whose
  `LIST` size still matches the stored `size`.
- **Autoconfig.** SRV answers count only for trusted targets, a guessed port 110 only after a
  verified `STLS` (section 4).
- **Deletion safety.** Nothing is deleted on the server unless the person chose a delete rule;
  `DELE` only after the original is committed to `originals.db` and the message row (with its
  `original_id`) to the main database (fsync'd transactions, section 3), and an interrupted session
  deletes nothing (POP3 semantics). Switching into "after N days" or shortening N never deletes in
  bulk (section 3).
- **Local-only mail.** A removal from another device is held while local-only mail exists
  (section 5).
- **Problem reports** redact POP3 hosts' user names as they do for IMAP; UIDLs are not included.

## 7. Tests

- **Unit tests** (`pop3.rs`): a scripted fake server over an in-memory stream for greeting, `CAPA`,
  `STLS` required and missing, each login mechanism, multi-line answers and dot-unstuffing, `-ERR
  [IN-USE]`, over-long lines, truncated answers, timeouts; and the review's bounds: `CAPA` over 64
  lines, more `UIDL`/`LIST` entries than `STAT`, invalid and duplicate `UIDL`s ignored, `RETR` and
  `TOP` answers larger than `LIST` said cut at the cap, CR/LF/NUL in `USER`/`PASS` refused before
  sending, SCRAM with a wrong server signature, too many or too few iterations, a server nonce that
  doesn't extend ours, and no fallback to `PLAIN` after an `[AUTH]` failure.
- **Store tests**: migration from the previous schema; local folders (with `folder_role` and
  `account_folder`) made for a new POP3 account, from the settings file and from the space;
  `move_local` keeps every `MESSAGE_CHILDREN` row and `pop3_seen` pointing at the moved message,
  with the fixture holding an `attachment` row that has an `attachment_unavailable` row (both move
  to the new key and the commit's foreign key check passes; a message without a body moves with an
  empty index body, not `NULL`),
  and leaves `originals.db` untouched (same `original_id`, file not written); **a body search finds
  the message after `move_local`**, on a fresh database and on one that went through `compact()`
  (the `id` column), and the old key finds nothing; the `MESSAGE_CHILDREN` completeness test with
  its exempt list; originals kept for downloaded, sent, drafted and imported mail, gone after Erase,
  Empty Trash and account removal, counted in `storage()`; a crash between the two writes (original
  committed, message not) leaves an orphan the sweep removes only after its grace; a message whose
  original is missing reads as a placeholder; `back_up()` and `compact()` never touch
  `originals.db`; the originals file and its `-wal` are private; "no `pending_change` for POP3";
  retention picks (keep, days with `pop3_keep_since`, deleted; never `too_large`; size mismatch
  skipped) and the switches (keep → days, deleted → days and N shortened set `pop3_keep_since`;
  → keep turns `delete_due` back to `stored`); vanished `UIDL` transitions;
  `hot_lookups_use_an_index` covers the new queries.
- **Space tests**: an unknown account kind is skipped and `accounts()` still lists the others; a
  POP3 account isn't written while a device lacks `schema >= 2`, and isn't in `local.doc` either: a
  gated account survives a sync with `stale_before` set (this device back after the horizon) with
  its rows and secret, and is written once the gate opens; a device whose entry has a lower
  `schema` pushes at its next sync; merging copies keeps the highest `schema`; a removal is held with
  `local_only`; an arriving POP3 account gets its local folders and `arrived_from`.
- **Integration against a real server**: `tools/test-pop3-server.sh`, the same pattern as
  `tools/test-imap-server.sh` (Dovecot 2.3 or 2.4 in a `mktemp -d` folder, deleted on exit), with
  `protocols = imap pop3`, `pop3_uidl_format = %08Xu%08Xv`, a self-signed certificate made at start
  for ports 31995 (TLS) and 31110 (STARTTLS), users `alice`/`bob` with password `test`. Mail is put
  in with IMAP `APPEND` by the test itself, so one script serves both. Tests gate on
  `PIUMA_TEST_POP3=127.0.0.1:31995` (they pass without doing anything when it is unset, as
  `PIUMA_TEST_IMAP` does), and CI's Dovecot jobs set it.
- **Autoconfig tests**: POP3-only XML, mixed XML (IMAP wins), an untrusted `pop3` host refused (https
  and plain http), SRV order, an untrusted SRV target ignored, SRV target `.`, guessing order and the
  110 probe.
- **App**: goldens for every board, phone and desktop, light and dark (`add_account_found_pop3_*`,
  `phone_add_manual_pop3_*`, `account_details_pop3_*`, `phone_account_details_pop3_*`,
  `pop3_folders_*`, `sync_pop3_*`, `pop3_states_*`).

## 8. PR split

Each PR is small, keeps `main` working and ships phone and desktop together where it touches the
interface.

1. **This PR**: the proposal (mockup and plan). No code.
2. **Engine, client**: `pop3.rs` with its unit tests (including "Changed after review" above),
   `tools/test-pop3-server.sh`, CI job wiring, and the POP3 section of `docs/threat-model.md`. Not
   reachable from the app.
3. **Engine, older builds** (preparatory, released before PR 4 reaches a release): `space_apply`
   skips unknown account kinds, `accounts()` tolerates them, `Device.schema`. Small, no POP3 code.
4. **Engine, store and sync**: the migration, `AccountKind::Pop3`, `originals.db`, local folders,
   `move_local`, `Remote::Pop3`, `AccountCourier` with an optional store, retention, space rules (`SCHEMA` 2,
   the gate, held removals), autoconfig. Integration tests against Dovecot.
5. **App, adding an account**: B1, B2 (bridge `add_pop3_account`, the protocol picker's third
   choice, "Use IMAP instead" / "Use JMAP instead"), B6 states 1 and 6 (no encryption, no UIDL: they
   happen while adding), goldens.
6. **App, account details and folders**: B3 (Contacts and Away message hidden, the keep → days
   confirmation), B4 (alternative A, under the account; read-only Special folders), the removal
   dialog's line, Organizing › Folders & labels and the rule row for a missing local folder, goldens.
7. **App, sync and states**: B5 (picker, sync off card, the account on other devices as in
   alternative A, "came from", the held removal card, "Waiting for … to update"), B6 states 2 to 5
   (the oversized-message row, Android background check), goldens, screen map update.

## Decisions (2026-12-07)

Matteo approved the mockup and chose the recommended option every time:

1. **Where local folders appear** (B4): **A**, under the account in the sidebar, after an "On this
   device" line. B (one shared section at the foot of the sidebar) is not chosen; it stays on the
   board, dimmed.
2. **A POP3 account on other linked devices** (B5): **A**, it comes to every device through the sync
   space and each one downloads the inbox by itself; local folders, flags and `pop3_seen` stay per
   device. B ("Add here too") is not chosen.
3. **Default "after it reaches this device"** (B3): **keep it on the server**.
4. **Size limit for automatic download** (B6 state 5): **25 MB**. Larger emails stay on the server
   with a placeholder row and download on a tap, up to the engine's ceiling for any message
   (`guard::MESSAGE_MAX`, 160 MiB; the plan said 200 MB before the review, aligned with
   `MESSAGE_MAX`).
5. **Servers without UIDL** (B6 state 6): **refuse the account**; no header fingerprint.
6. **Phone label of the server type** (B2): **"IMAP · POP3 · JMAP"** with "Sending always uses
   SMTP." under it; desktop keeps "IMAP and SMTP", "POP3 and SMTP", "JMAP".
7. **Default check interval** (B3): **15 min**.
