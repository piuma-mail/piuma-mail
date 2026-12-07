# POP3 accounts: technical plan

Companion to [pop3-accounts.html](pop3-accounts.html) (boards B1 to B6). **Approved by Matteo on
December 7, 2026** (decisions at the end); nothing is built yet, and the boards stay *Mockup only*
until the app PRs.

## Goal and limits

- Receive mail from providers that offer POP3 and no IMAP or JMAP. IMAP and JMAP stay first
  everywhere: the lookup offers POP3 only when it finds nothing else, or when the person picks it in
  the manual form.
- Sending stays SMTP, as for IMAP accounts (`smtp.rs`, the outbox and its `Courier`).
- The server holds only the inbox. Sent, Drafts, Archive, Trash, Junk, folders of one's own, and
  every flag (read, starred, labels) live in the local database of each device.
- No new data leaves the device: POP3 talks only to the person's server, like IMAP.

## 1. The POP3 client (`core/src/pop3.rs`)

A small hand-written client over the existing TLS layer (`tls.rs`), in the style of `imap.rs`. No
new crate is needed: POP3 is line-based and short (RFC 1939, 2449, 2595, 5034).

| Part | What it does |
| --- | --- |
| Connect | `Security::Tls`: TLS from the first byte (995). `Security::StartTls`: read the greeting, `CAPA`, require `STLS` in it, send `STLS`, upgrade with `tls::connect`, then `CAPA` again (the pre-TLS answer is discarded). Certificate check and pinning as `tls.rs` does today. |
| No plaintext | `Security::None` is refused for POP3 outside tests (see the threat model). If `STLS` is missing or fails, the connection stops before any credential is sent; the account shows B6 state 1 (while adding) or 2 (later). |
| Login | In order of preference among what `CAPA`/`SASL` offers: `AUTH XOAUTH2`/`OAUTHBEARER` (only for a provider we have OAuth for, none needed in phase 1), `AUTH SCRAM-SHA-256`, `AUTH PLAIN` (RFC 5034, over TLS), `USER`/`PASS`. `APOP` (MD5 of a server timestamp) is not used: it adds nothing over TLS and needs the password kept in a recoverable form on the server. `AUTH LOGIN` only if nothing else is offered. Every login runs inside TLS. |
| Listing | `STAT` (count and size, shown in B3), `UIDL` (the stable id of each message), `LIST` (sizes). |
| Dedupe | Keyed by `UIDL`. A server without `UIDL` (neither in `CAPA` nor answering the command) is refused at sign-in: B6 state 6 (decision 5). |
| Download | `RETR n`, newest first (POP3 numbers messages oldest first, so from `n = count` down). Each body is streamed into the existing message parser and stored like an IMAP body. Messages over 25 MB (the `LIST` size; decision 4) are not retrieved: `TOP n 0` gives their headers for the placeholder row (B6 state 5), and `RETR` runs when the person taps Download. |
| Previews | Not with `TOP`: the full body comes with `RETR` for every message under the limit, so previews come from the stored body, as for IMAP. `TOP n 0` only for oversized ones. |
| Delete | `DELE n` for the UIDLs the retention rule (B3) picks, then `QUIT` (POP3 deletes only at a clean `QUIT`; a dropped connection deletes nothing, so the next check simply tries again). |
| Lock | `-ERR [IN-USE]` (RFC 2449) or a login refused while another client holds the maildrop: retried with the usual backoff (`backoff.rs`), shown as B6 state 3. `[AUTH]` and `[SYS/TEMP]`/`[SYS/PERM]` map to the existing sign-in and server errors. |
| Limits | Line length 8 KiB for commands and listings (`UIDL` of 1 million messages is about 30 MB, read in a streaming way, never held whole). Body size: 25 MB for automatic download (decision 4); after Download, a hard ceiling of 200 MB (like the attachment caps elsewhere). Connect timeout 15 s, per-command timeout 60 s, idle `NOOP` never needed (sessions are short). One connection per account at a time. |
| Session length | A check is one session: connect, login, `STAT`, `UIDL`, `LIST`, `RETR` the new ones, `DELE` the due ones, `QUIT`. A first download of a very large mailbox is cut into sessions of at most 500 messages or 10 minutes, so deletions and progress are saved often and the server's lock is released. |

Errors are typed (`Pop3Error`) and mapped into the same `remote` error kinds IMAP uses, so the app's
sign-in notice, "Tell me when it can't sign in" and the Connection card need no POP3-specific code
except the new states in B6.

## 2. How it fits the engine

The engine dispatches by `match`, not by trait (`remote.rs`: `enum Remote { Imap, Jmap }`). POP3
becomes a third arm, and most arms are trivial because the server can do almost nothing:

| `Remote` method | POP3 |
| --- | --- |
| `sync_round` | One check (above), then the local inbox scan used by unified views. |
| `set_seen`, flags, labels, `move_to`, folder create/rename/delete | Local only: applied to the store and **never queued** in `pending_change`. |
| Delete / Erase | Local, plus "delete on the server" marks for the retention rule `when deleted here` (B3), done at the next check. |
| `append_draft` | Local only: the draft is kept in the account's local Drafts folder, never uploaded. |
| `space_notes/put/remove` | Not available: a POP3 account can't hold the sync space (B5). |
| `watch` | No IDLE: a timer at the account's interval (5, 15, 30, 60 min, or manual; 15 min for a new account, decision 7), plus a check when the app comes to the front and on "Check now". |

Sent copies: `outbox::Courier::file` returns a new `Filing::Local`, which stores the sent message in
the account's local Sent. SMTP sending itself is unchanged.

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
ALTER TABLE account ADD COLUMN pop3_check_minutes INTEGER;         -- NULL = manual; new accounts 15
ALTER TABLE account ADD COLUMN pop3_keep TEXT;                     -- 'keep' (new accounts) | 'days' | 'deleted'
ALTER TABLE account ADD COLUMN pop3_keep_days INTEGER;

-- what this device took from the server, so nothing downloads twice
CREATE TABLE pop3_seen (
  account INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
  uidl TEXT NOT NULL,                     -- up to 70 printable chars (RFC 1939)
  size INTEGER NOT NULL,
  first_seen INTEGER NOT NULL,            -- unix seconds, for "after N days"
  state TEXT NOT NULL,                    -- 'stored' | 'too_large' | 'delete_due' | 'deleted'
  uid INTEGER,                            -- the local message, when stored
  PRIMARY KEY (account, uidl)
) WITHOUT ROWID;
CREATE INDEX pop3_seen_due ON pop3_seen(account, state, first_seen);
```

- **Local folders** (decision 1). In the sidebar and in Organizing › Folders & labels they sit under
  their account, after Inbox and a quiet "On this device" line (B4, alternative A). A POP3 account gets ordinary `mailbox` rows (`INBOX`, `Sent`, `Drafts`,
  `Archive`, `Trash`, `Junk`) made when the account is added, with `folder_role` set, plus
  `mailbox.local = 1` (new column, default 0). Folders the person makes are more `mailbox` rows with
  `local = 1`. UIDs are assigned by the store from a per-mailbox counter (as `jmap_mailbox.next_uid`
  does), and moving a message between local folders is a row update in one transaction, never a
  copy and delete across the network.
- **No server queue.** The `pending` layer skips any change whose mailbox is `local = 1`. A guard
  test asserts that no `pending_change` row is ever written for a POP3 account.
- **`model.rs`.** `AccountKind::Pop3 { pop3: Server, smtp: Server, username, keep: Keep, check:
  Option<u16> }`. `StoreError::UnknownKind` stays for anything else.
- **Settings file and import.** `settings_file.rs` already skips `"kind":"pop3"`; it starts reading
  it (its test fixture already has one). Import and export (mbox) works on local folders as on any
  folder, so B3's "Export these folders" needs no new format.
- **Removing the account** deletes its local folders with it (as today for IMAP caches), after the
  dialog says they exist only here (B3 note).

Scale: `pop3_seen` is one short row per message ever downloaded; the existing scale test gains a
POP3 mailbox of 100,000 UIDLs to check that a check with nothing new stays a single indexed scan.

## 4. Autoconfig

- `autoconfig.rs::parse` reads `incomingServer type="pop3"` too, but only keeps it when the same
  document has no `imap` entry; `Settings` gains `pop3: Option<Server>`.
- DNS SRV (RFC 6186): `_imaps._tcp`, `_imap._tcp` first, then `_pop3s._tcp`, `_pop3._tcp`.
- `guess`: `imap.`/`mail.` on 993/143 first; only when none answers, `pop.`/`pop3.`/`mail.` on
  995/110 (STARTTLS required on 110).
- JMAP's `.well-known/jmap` and the known providers keep priority over all of it.
- `socketType=plain` stays rejected, as today.

## 5. The sync space and other devices

- The space already carries the `account` table, keyed by address, and the password stays in each
  keychain. A POP3 account travels like any other (decision 2, alternative A of B5), with its
  retention and interval settings: every linked device adds it, asks its own keychain for the
  password and downloads the inbox by itself. The first time, the account's details say where it
  came from ("Home came from Anna's MacBook."). Its local folders start empty on each device.
- `pop3_seen`, local folders and every flag are **not** added to `SYNCED`: they are device state.
- `space_sync::Folder` refuses a POP3 account as the sync mailbox; the picker greys it out (B5), and
  with only POP3 accounts "Turn on sync" is disabled.
- Retention runs per device on what that device downloaded. With two or more devices downloading and
  a delete rule on, B5's amber line warns; the engine knows the count from the space's device list.

## 6. Threat model notes

- **Credentials only inside TLS.** POP3 `USER`/`PASS` and `AUTH PLAIN` send the password as is, so
  TLS is mandatory: implicit TLS or STLS, verified the same way as IMAP (system roots, the existing
  pinning for self-signed servers the person accepted). No plaintext fallback, no "connect anyway".
- **STARTTLS stripping.** An attacker on the path can remove `STLS` from `CAPA`. The client never
  continues without it when the account says STARTTLS; it stops before `USER` and shows B6 state 2,
  and sends one sign-in notice. The pre-TLS `CAPA` and greeting are thrown away after the upgrade
  (no command injection carried over the upgrade, cf. CVE-2011-0411-style buffering: the read buffer
  must be empty when `STLS` succeeds, otherwise the connection is dropped).
- **`Security::None`** remains in the model for local test servers only: for POP3 the engine accepts
  it only with a loopback host in debug and test builds. (The same guard is worth adding for IMAP
  and SMTP; out of scope here, noted as a follow-up.)
- **Hostile server.** Over-long lines, a `UIDL` list that never ends, huge or endless `RETR`
  answers, dot-stuffing tricks and non-UTF-8 bytes are bounded by the limits in section 1; bodies go
  through the same hardened parser and HTML sanitiser as IMAP mail. A server that renumbers or
  reuses UIDLs can at worst make the device download a message again; it can never make Piuma delete
  a message it did not store (deletion is only for UIDLs in `pop3_seen` with `state = 'stored'`
  whose size still matches `LIST`).
- **Deletion safety.** Nothing is deleted on the server unless the person chose a delete rule;
  `DELE` only after the body is committed to the database (fsync'd transaction), and an interrupted
  session deletes nothing (POP3 semantics).
- **Problem reports** redact POP3 hosts' user names as they do for IMAP; UIDLs are not included.

## 7. Tests

- **Unit tests** (`pop3.rs`): a scripted fake server over an in-memory stream for greeting, `CAPA`,
  `STLS` required and missing, each login mechanism, multi-line answers and dot-unstuffing, `-ERR
  [IN-USE]`, over-long lines, truncated answers, timeouts.
- **Store tests**: migration from the previous schema; local folders made for a new POP3 account;
  moves between local folders; "no `pending_change` for POP3"; retention picks (keep, days,
  deleted); `hot_lookups_use_an_index` covers the `pop3_seen` query.
- **Integration against a real server**: `tools/test-pop3-server.sh`, the same pattern as
  `tools/test-imap-server.sh` (Dovecot 2.3 or 2.4 in a `mktemp -d` folder, deleted on exit), with
  `protocols = imap pop3`, `pop3_uidl_format = %08Xu%08Xv`, a self-signed certificate made at start
  for ports 31995 (TLS) and 31110 (STARTTLS), users `alice`/`bob` with password `test`. Mail is put
  in with IMAP `APPEND` by the test itself, so one script serves both. Tests gate on
  `PIUMA_TEST_POP3=127.0.0.1:31995` (they pass without doing anything when it is unset, as
  `PIUMA_TEST_IMAP` does), and CI's Dovecot jobs set it.
- **Autoconfig tests**: POP3-only XML, mixed XML (IMAP wins), SRV order, guessing order.
- **App**: goldens for every board, phone and desktop, light and dark (`add_account_found_pop3_*`,
  `phone_add_manual_pop3_*`, `account_details_pop3_*`, `phone_account_details_pop3_*`,
  `pop3_folders_*`, `sync_pop3_*`, `pop3_states_*`).

## 8. PR split

Each PR is small, keeps `main` working and ships phone and desktop together where it touches the
interface.

1. **This PR**: the proposal (mockup and plan). No code.
2. **Engine, client**: `pop3.rs` with its unit tests and `tools/test-pop3-server.sh`, CI job wiring.
   Not reachable from the app.
3. **Engine, store and sync**: the migration, `AccountKind::Pop3`, local folders, `Remote::Pop3`,
   `Filing::Local`, retention, space rules, autoconfig. Integration tests against Dovecot.
4. **App, adding an account**: B1, B2 (bridge `add_pop3_account`, the protocol picker's third
   choice, "Use IMAP instead"), goldens.
5. **App, account details and folders**: B3, B4 (alternative A, under the account), the removal dialog's line,
   Organizing › Folders & labels, goldens.
6. **App, sync and states**: B5 (picker, sync off card, the account on other devices as in alternative A), B6
   (states, the oversized-message row, Android background check), goldens, screen map update.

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
   with a placeholder row and download on a tap (hard ceiling 200 MB).
5. **Servers without UIDL** (B6 state 6): **refuse the account**; no header fingerprint.
6. **Phone label of the server type** (B2): **"IMAP · POP3 · JMAP"** with "Sending always uses
   SMTP." under it; desktop keeps "IMAP and SMTP", "POP3 and SMTP", "JMAP".
7. **Default check interval** (B3): **15 min**.
