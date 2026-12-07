# Design: the self-hosted companion

Status: **draft, decisions taken (2026-12-07)**. Nothing here is built yet. This document proposes how
an optional, self-hosted server ("the companion") fits around the Piuma Mail app and engine, and what
the current code should change now to leave room for it. The maintainer's decisions on the open
questions are in the [last section](#decisions-2026-12-07). It is the design that [threat-model.md](../threat-model.md#self-hosted-companion-planned)
asks for before anything ships.

The companion is a Docker container a person runs on their own machine (a home server, a NAS, a small
VPS), behind a reverse proxy on their own domain. It:

1. keeps the person's mailboxes synced on the server, so the whole mailbox is reachable from any
   browser as a **webmail** (the same Flutter app built for the web, the Rust engine on the server);
2. takes over **scheduled sends** from the person's devices, so "Send later" goes out while every
   device is off;
3. can act as a faster **transport for the device-sync space**, next to (not instead of) the hidden
   IMAP folder used today.

It is the person's server, not ours. CONTRIBUTING.md's "no servers of ours in the data path" holds.

## Contents

- [Goals and non-goals](#goals-and-non-goals)
- [With and without the companion](#with-and-without-the-companion)
- [Architecture](#architecture)
- [Scheduled send: handing the outbox to the companion](#scheduled-send-handing-the-outbox-to-the-companion)
- [Webmail](#webmail)
- [Security](#security)
- [Operations](#operations)
- [Privacy and licensing](#privacy-and-licensing)
- [Roadmap](#roadmap)
- [What to change now](#what-to-change-now)
- [Decisions (2026-12-07)](#decisions-2026-12-07)

## Goals and non-goals

**Goals**

- **Optional, always.** Every feature of the app works without a companion. A companion adds things
  and is never required. Removing it loses nothing but what it alone was doing (see
  [the failure modes](#failure-modes)).
- **One engine.** The server runs `piuma-core` (the same protocols, store, outbox, sanitizer and
  merge logic as the devices). No second implementation of IMAP, MIME or HTML cleaning.
- **One interface.** The webmail is the Flutter app in `app/`, built for the web, following the same
  design tokens and canvas. No second UI to keep in sync with the mockups.
- **Sync transport kept apart from merge logic.** The space merges rows the same way whatever carries
  the notes (`core/src/space_merge.rs`). The companion is one more transport.
- **A durable outbox that can hand over.** A message scheduled on a phone goes out at its time from
  the companion, exactly once, even with the phone off.
- **Safe on the open internet** behind an ordinary reverse proxy: login, sessions, CSRF defence,
  rate limits, security headers, isolation of email HTML, backups.
- **Small and boring to run**: one container, one volume, a handful of settings, amd64 and arm64.

**Non-goals (for the first versions)**

- A hosted service run by the project, or anything that makes the project a data processor.
- Multi-tenant hosting for strangers (see [D1](#d1-one-person-per-companion)).
- Mobile push through Apple or Google push services. APNs needs the publisher's key, which can't ship
  in a self-hosted image; this needs its own design (UnifiedPush/ntfy on Android is a candidate).
- Replacing the mail server. The companion is an IMAP/JMAP/SMTP client like the app; it receives no
  mail by itself and runs no MTA.
- Full parity of the webmail with the native app in the first release (on-device AI, translation,
  tray, default mail handler, app lock: see [Webmail](#webmail); Vault, rules, calendars and contacts
  come later, [D9](#d9-first-webmail-release-read-search-organise-compose-and-reply)).
- Syncing mail *between devices* through the companion. Each device keeps talking to the mail servers
  directly, as today; the companion never becomes a proxy the devices depend on to read mail.

## With and without the companion

| Feature | Without a companion (today) | With a companion |
|---|---|---|
| Read, search, write, organise mail on a device | Yes, offline-first | Same, unchanged |
| Device-sync space (accounts, signatures, rules, labels, settings) | Hidden IMAP folder "Piuma Sync" (`core/src/space.rs`, `FOLDER`) | Same folder, plus optionally the companion as a faster transport with a wake-up signal |
| Pairing a new device | 6-digit code (SPAKE2) or QR invite through the folder | Same; the companion is paired the same way |
| Undo send, Send later with the device on | Outbox on the device (`core/src/outbox.rs`) | Same |
| Send later with every device off | No: goes out when a device comes back | Yes: handed to the companion |
| Reading mail from a browser on someone else's computer | No | Webmail on the person's domain |
| Notifications while every device is off | No | Not in the first versions (non-goal) |
| What a lost companion costs | n/a | Webmail and unattended sends until it is back; no mail and no settings lost |

## Architecture

### Components

```mermaid
flowchart LR
  subgraph Devices["Person's devices (unchanged)"]
    App["Flutter app\napp/"] -->|FRB| Bridge["app/rust\n(bridge)"] --> Core1["piuma-core"]
  end
  subgraph Host["Person's server"]
    Proxy["Reverse proxy\n(TLS, domain)"]
    subgraph Container["Companion container"]
      Http["HTTP layer\nauth, sessions, CSRF,\nrate limits, headers"]
      Web["Flutter web build\n(static files)"]
      Rt["Engine runtime\n(watchers, outbox,\nspace member)"]
      Core2["piuma-core"]
      Vol[("/data volume\nSQLite store, notes,\nsealed secrets")]
    end
  end
  Mail["Mail servers\nIMAP / JMAP / SMTP"]
  Browser["Browser"] -->|HTTPS| Proxy --> Http
  Http --> Web
  Http --> Rt --> Core2 --> Vol
  Core1 -->|IMAP/SMTP, as today| Mail
  Core2 -->|IMAP/SMTP| Mail
  Core1 -.->|space notes, handoffs\nHTTPS| Proxy
  Core1 -.->|space notes\nhidden folder| Mail
  Core2 -.->|space notes\nhidden folder| Mail
```

- **`companion/`**: a new binary crate in the Cargo workspace, next to `core` and `app/rust`. It owns
  the HTTP server, authentication and the web API, and links `piuma-core` like `app/rust` does. It
  never re-implements protocol or mail logic.
- **The engine runtime** is what `app/rust/src/api/engine.rs` does today for the app: one opened
  store, a watcher per account (IDLE/push, pending changes, outbox), the space round. Today it lives
  in process-wide statics of the bridge crate (`ENGINE` at `engine.rs:50`, `WATCHERS` at
  `engine.rs:1647`, `SYNC_SINK` at `engine.rs:1641`, `outbox_sender()` at `engine.rs:4283`). For the
  companion it moves into `piuma-core` as a plain type (see [What to change now](#what-to-change-now)),
  which both the bridge and the companion own an instance of.
- **The web app**: `flutter build web` of `app/`, served as static files by the companion.
- **The `/data` volume**: everything the companion keeps. Nothing outside it is state.

### How the engine runs on the server

- **Store.** The same SQLite schema and migrations (`core/src/store.rs`). The companion opens one store
  under `/data`, exactly like a device opens one in its app-support folder. Scale is already tested to
  a million messages (`cargo test -p piuma-core --release --test scale`).
- **Watchers.** One per account, the same loop the app runs (IDLE or JMAP push, `pending.rs` replay,
  `outbox::send`). The backoff rules (`core/src/backoff.rs`) and connection deadlines
  (`core/src/watchdog.rs`) apply unchanged.
- **Credentials.** Devices keep passwords and OAuth refresh tokens in the system keychain
  (`app/rust/src/credentials.rs`). A container has no keychain, so credentials go through a small
  trait with a keychain backend (devices) and a sealed-file backend (companion); see
  [secrets at rest](#secrets-at-rest-d3).
- **No FRB on the server.** The companion calls `piuma-core` directly. The web app does not run the
  engine in WebAssembly: tokio, raw TCP/TLS sockets and SQLite on disk don't fit the browser, and
  the point of the companion is that the server holds the mailbox.

### Pairing and device keys

The companion joins the person's sync space **as a device**, with the machinery that exists today:

1. The person opens the companion's web UI for the first time and creates its login
   ([authentication](#authentication-d2)).
2. The companion asks for the mailbox that holds the space and its password (or, for OAuth accounts,
   a sign-in: see [D4](#d4-oauth-the-companion-signs-in-on-its-own)), then makes a pairing request, as a new
   phone does (`core/src/space_sync.rs`, SPAKE2 on a 6-digit code through the folder), and the person
   approves it on a linked device. Instead of the 6 digits, the person can paste the long one-time code
   of a linked device's QR invite (`core/src/pair_qr.rs`), since a server has no camera.
3. A linked device adds it to the membership log with a signed `Op::Add`
   (`core/src/space_log.rs:98`), and seals the content key for its X25519 key, like any device.
4. The companion's `Device` (`core/src/space.rs:144`) gets `kind = "companion"`, so Settings › Devices &
   sync shows it as such, and the app knows it can take handoffs and serve as a transport. Its address
   does **not** go in `Device`: that struct has no field for it and no catch-all for unknown fields, so
   an older build that rewrites `Content.devices` would drop it. The address is a synced settings row
   (`companion.url`, keyed by the companion's device id), and devices accept only an `https://` URL.

Names and kinds in `Content.devices` (`core/src/space.rs:258`) are not signed by the log: the log's
`Member` (`core/src/space_log.rs:55`) has only the id and the two keys, and any full member can rewrite
the names when it writes the space. So the membership notices (PR 0.5) never trust a name read from the
space alone: each device keeps a local, append-only **device directory** (id, name and kind as first
seen, first-seen time), and a notice shows the first-seen name. Log entries carry no timestamp, so the
history shows "first seen on this device at", never a signed time.

The companion keeps its device secret (X25519 + Ed25519) sealed under `/data` like other secrets.
Unlinking it from any device works as today: a `Remove` entry and a new content key, so a stolen
companion disk no longer opens the space.

The companion is a **full member** ([D5](#d5-the-companion-is-a-full-member-of-the-sync-space)): like
every device it could approve new devices, remove others and replace the recovery phrase. Its own
software never does any of these: the companion's web UI and API have no action that signs an `Add`,
`Remove` or `Phrase` entry (pairing, unlinking and the recovery phrase are handled from the devices), so
a stolen webmail session can't use that power. Only someone who runs code on the host, or who reads the
sealed device key together with the KEK, can. What remains of that risk, and how it is contained, is in
[Threat model additions](#threat-model-additions).

### The sync transport, and how it maps onto the code

The split the maintainer asked for already exists:

- `core/src/space_merge.rs` merges rows with hybrid logical clocks and tombstones and "knows nothing
  of IMAP".
- `core/src/space_trust.rs` and `core/src/space_log.rs` decide which copies count, by who signed them.
- `core/src/space_sync.rs:93` defines the transport:

  ```rust
  pub trait Transport: Send {
      fn notes(&mut self) -> impl Future<Output = Result<Vec<(String, Note)>>> + Send;
      fn put(&mut self, note: &Note) -> impl Future<Output = Result<()>> + Send;
      fn remove(&mut self, ids: &[String]) -> impl Future<Output = Result<()>> + Send;
  }
  ```

  with `Folder` (`space_sync.rs:117`, the hidden IMAP/JMAP folder) and `Memory` (`space_sync.rs:157`,
  tests) as implementations.

The companion adds a third implementation, `Companion`: the same three calls over HTTPS
(`GET /api/space/notes`, `PUT /api/space/notes`, `DELETE /api/space/notes/{id}`), on the **signed device
API** ([Device API authentication](#device-api-authentication)): no credential is issued at pairing; each
request is signed with the device's space signing key and checked against the log. The transport stores notes as opaque blobs
and the trust rules above still decide what counts: *as a transport*, a compromised companion can only
withhold or replay notes, exactly like a hostile IMAP server today (`threat-model.md`, "Device-sync
space"). What it can do *as a member* is a separate question, covered by
[D5](#d5-the-companion-is-a-full-member-of-the-sync-space) and the threat model additions.

Two small additions make it worth having:

- **A wake-up signal.** A long poll or WebSocket (`GET /api/space/changes?after=…`) so devices learn of
  a change in seconds instead of on the next IMAP round. This becomes an optional `changes()` method on
  `Transport` with a default that returns "poll later".
- **More than one transport per space.** A device writes to every transport it has and reads the
  union; the merge is already order-independent and deduplicated by the log, so two transports never
  disagree about the result, only about how fresh it is. The folder stays the transport of record:
  a device without the companion's address, or a companion that is down, changes nothing. Rules that
  keep this correct with today's code:
  - **Note ids are per transport.** `notes()` returns ids that only that transport understands and that
    are fed back to `remove()` (`space_sync.rs:93-98`, the pruning at `:634` and `:942`). A multi-
    transport wrapper namespaces them (`folder:…`, `companion:…`) and sends each `remove()` only to the
    transport that issued the id.
  - **The folder is primary; the others are best-effort.** A failed write or read on a secondary
    transport is logged and retried next round, never an error of the round. `relocate()` (moving the
    space to another mailbox) applies only to the primary folder.

Mail itself does not go through the space or the companion: every device keeps its own IMAP/JMAP
sessions and SQLite cache.

## Scheduled send: handing the outbox to the companion

### What exists

`core/src/outbox.rs` is already durable: a message is written to the `outbox` table
(`store.rs:473`) before anything goes to the server; one sender claims a row in one SQL update
(`sending`), renews the claim every `HEARTBEAT` (60 s), and a claim silent for `STALE_CLAIM` (10 min)
becomes `unknown`, never `queued`, so nothing goes twice. `send_at` holds Undo send and Send later.
Each process names itself with `outbox_sender()`.

### The rule: one owner per message

A scheduled message has exactly one owner at a time: this device or the companion. Ownership moves
only by an acknowledged exchange, never by a timeout. That keeps the outbox's "never twice" promise
across machines.

Two new outbox states on the device, both **never claimed by the local sender**
(`claim_outgoing` and `due_outgoing`, `core/src/store.rs:6064-6087`, only take `queued`):

- **`offering`**: an offer is out and its answer not known yet. Written, with a fresh random
  `offer_nonce`, **before** the Offer leaves the device. Nobody may send the row while it is here: the
  companion may have accepted it.
- **`handed`**: the companion owns it. The device keeps the full row and its MIME until the companion
  reports it sent, so a lost companion never loses the message.

Besides the state, the row records `offer_nonce` and the watermark of the offer: the companion's
`store_epoch` and the highest `seq` the device had seen from it when it wrote `offering`
(`offer_epoch`, `offered_after_seq`; [NotFound needs authority](#notfound-needs-authority)). No clock
is involved.

**A device has a fresh watermark before it offers.** It does not assume it learnt one at pairing: a
device that found `companion.url` in the space (another device paired) has never had an answer from that
companion. So on every (re)connection to the companion, and before it writes `offering` if it has no
watermark or none from the current connection, it asks for one (`GET /api/handoff/watermark`, signed
like every device API request, answered with `store_epoch`, `seq` and `pruned_up_to_seq`). Without an
answer no Offer leaves and the row stays `queued`.

A row leaves `offering` only on an explicit answer: `Accepted` → `handed`; `Declined{EpochChanged}` →
`unknown` ([below](#the-exchange)); any other `Declined` → `queued`; `NotFound` → `queued` **only** when
the answer has authority, else `unknown`. Without an answer it stays `offering` (shown as "Handing to
your server…"); a manual take-back in that state, with the companion unreachable, gives `unknown`, never
`queued`.

**An Offer is sent once per nonce.** The device never retries `POST Offer` with the same nonce: a
timeout, a network error or an error status leaves the row `offering`, and the device learns the outcome
with `Status{nonce}`. A proxy may still replay the request; the companion answers a replay from its
outbox and history ([The exchange](#the-exchange)). A row offered again (after it went back to `queued`)
always gets a fresh nonce.

Whenever a row returns to `queued` (`Declined`, `Released`, an authoritative `NotFound`) or becomes
`refused`, the device clears `owner`, `offer_nonce`, `offer_epoch` and `offered_after_seq`: it is a fresh
local row. So does any `retry_outgoing` (Send again) of a row, whatever its state.

**A handed row is never settled automatically.** Today `outbox::send` starts with `settle_unknown`
(`core/src/outbox.rs:326-350`), which asks the server whether an `unknown` message went and, on "no",
puts it back in the queue (`Store::settle_unknown`, `core/src/store.rs:6242-6258`, for a row with no
claim). On JMAP "no" only means "no submission found" (`core/src/remote.rs:907-914`), which is also the
answer while the companion has not sent *yet*. So a row that was ever offered (its `offer_nonce` is set,
or `owner` names the companion) is excluded from that path on both sides:

- `settle_unknown` with `sent == false` never requeues a row with `owner` or `offer_nonce` set; only
  `sent == true` (the message is on the server) may close it. Leaving `unknown` otherwise takes the
  person's "Send again", after the usual "check Sent" warning.
- The companion's copy of a handed message carries `handed_from` (the device id) and `offer_nonce` and
  follows the same rule in the companion's own outbox: an `unknown` there is reported, never requeued
  by itself.
- A companion report of `Unknown{reason}` leaves ownership with the companion: the device shows "May
  have gone from your server" on the `handed` row and offers no local settle or retry until a
  `TakeBack` answered `ReleasedUnknown` (or the forced take-back below) returns the row, as `unknown`.
  A mirrored `Unknown` thus never makes both sides requeue.
- `Refused{reason}` is final for the companion: it removes the row from its active outbox and records
  `Refused` in its history in one transaction ([Terminal outcomes on the
  companion](#terminal-outcomes-on-the-companion)), and the device's row becomes `refused` with `owner`,
  `offer_nonce` and the watermark columns cleared, as after a local refusal: the person edits or sends
  again from the device.

#### Terminal outcomes on the companion

Every change that ends a handed row on the companion writes the outcome to the handoff history and
raises `seq` **in the same SQLite transaction** as the outbox update or delete, so a `Status` or
`TakeBack` never sees the row gone without its outcome (and answers `NotFound`, then `unknown` on the
device, for a message that went). Today these are separate steps or have no history at all:

- `Store::sent_outgoing` (`core/src/store.rs:6168`) deletes the row, or moves it to `unfiled`;
- `Store::settle_unknown` with `sent == true` (`store.rs:6243`) deletes it; the caller,
  `outbox::settle_unknown` (`core/src/outbox.rs:326-350`), returns nothing, so nothing runs `after_sent`
  (deleting the Drafts copy) or reports `Sent` for it. It returns a `Vec<outbox::Sent>` (with `saved`
  and the `message_id`, read before the delete) holding only the rows whose `DELETE` affected exactly
  one row, and the runtime treats them like a send that just finished. A `was_sent` answer that arrives
  after the row left by another path (a take-back answered `ReleasedUnknown`) thus deletes nothing,
  returns nothing and can't overwrite that outcome in the history;
- the removal of a `Refused` row (`refused_outgoing`, `store.rs:6218`, keeps the row today; on the
  companion a handed row leaves the active outbox, see above).

On the companion each of these, for a row with `handed_from` set, is one transaction: outbox change +
history record (`Sent{Message-ID}` or `Refused{reason}`) + `seq` bump. A row in `unfiled` or `filing`
(sent, its Sent copy still to file) answers `Sent` to `Status` and `TooLate{Sent}` to `TakeBack`.
Writing a nonce's terminal record is idempotent (insert once per nonce, a second write keeps the first
and raises no `seq`): an `unfiled` row goes through `sent_outgoing` twice, once when sent and once when
filed.

### The exchange

Handoffs travel **only over the companion's signed device API** (HTTPS,
[Device API authentication](#device-api-authentication)), not through the hidden folder. A message with
attachments can be many megabytes, and a folder note is capped: notes over `SPACE_NOTE_MAX` (16 MiB) are
skipped and all notes share `SPACE_NOTES_BUDGET` (64 MiB), newest first (`core/src/imap.rs:259-261`,
`space_notes_within` at `:2973`; `core/src/jmap.rs:302-304`). An offer note would carry the message twice
(`Outgoing` holds the draft's files and the ready MIME, `core/src/outbox.rs:80-85`) and be base64-encoded
again by `Note::to_message` (`core/src/space.rs:1008`): large offers would be skipped silently, and newer
ones could push the space note itself out of the budget, so every device would read no space at all. When
the companion is unreachable there is no handoff: the row stays `queued` and the device sends it itself.

```mermaid
sequenceDiagram
  participant D as Device outbox
  participant C as Companion outbox
  D->>D: row queued, send_at = Tue 08:00
  D->>D: state = offering, offer_nonce = N, watermark (E, S) (committed)
  D->>C: POST Offer{N, E, account global id, Ready, saved, send_at}
  C->>C: N already known? answer as Status{N} would
  C->>C: E current? else Declined{EpochChanged}
  C->>C: account signed in? else Declined{NeedsSignIn}
  C->>C: insert into its own outbox once per N (queued)
  C-->>D: Accepted{N, store_epoch, seq, pruned_up_to_seq}
  D->>D: state = handed
  Note over D,C: device may go offline
  C->>C: Tue 08:00 outbox::send_one, claim, heartbeat
  C->>C: after_sent: delete the saved copy in Drafts
  C-->>D: Sent{N, Message-ID, filed}
  D->>D: row leaves the outbox (as when sent locally)
```

- **Offer** carries only what sending needs: the `Ready` message (the exact bytes the person approved:
  signature, S/MIME, PEC options already applied on the device), the account's **global id** from the
  space (local `AccountId`s, `outbox.rs:81`, differ per machine), the saved Drafts copy `(mailbox, uid)`
  and `send_at`. Not the `Draft`: the device keeps it for take-back and editing. It also carries the
  row's `offer_epoch` (a device always has a watermark before it offers,
  [above](#the-rule-one-owner-per-message)).
- **A replayed Offer** (a proxy retry, a duplicated request) whose nonce the companion already knows,
  in its outbox or in its history (accepted, reported, refused, released or void), is never processed
  again: the companion answers what `Status{nonce}` would (`Accepted`, the report such as `Sent`,
  `Released`, `ReleasedUnknown`, `NotFound` for a void nonce), never `Declined`. This check comes before
  every other, so a sign-out after the first Offer can't turn its replay into `Declined{NeedsSignIn}`.
- **Declined** before accepting: the companion checks it can send for that account now (a stored
  password, or an OAuth grant of its own that still refreshes: Google clients in "Testing" lose their
  refresh tokens after 7 days, `CONTRIBUTING.md`). Otherwise it answers `Declined{NeedsSignIn |
  UnknownAccount | TooLarge}`, the row returns to `queued` and the device shows why ("Sign in on your
  server to hand over scheduled mail").
- **`Declined{EpochChanged}`** answers an Offer that names a `store_epoch` other than the current one:
  an Offer written before a restore, arriving late (a proxy retry within the signature window), is never
  accepted by the restored store. It does **not** mean the message never went: the old store may have
  accepted and sent that very nonce before the restore, with its `Accepted` lost, and the restore
  cleared that history. So the device stores the answer's `store_epoch`, `seq` and `pruned_up_to_seq` as
  its watermark and moves the `offering` row to `unknown`, never `queued`, keeping `offer_nonce` so
  `settle_unknown` never requeues it: the person gets the "check Sent" flow.
- **Status{nonce}**: the device's question for a row in `offering` or `handed` after a restart or a
  lost answer. The companion answers from its outbox and history (`Accepted`, a report, `Released`,
  `ReleasedUnknown` or `NotFound`), always with its `store_epoch`, `seq` and `pruned_up_to_seq`. Before
  it answers `NotFound` it durably commits the nonce as **void**, so an Offer with it that arrives late
  is refused: "not found" is final. What the device does with `NotFound` is in
  [NotFound needs authority](#notfound-needs-authority).
- **Take back** (edit, cancel, "send now"): the device asks; the companion answers:
  - `Released` if the row was not claimed yet (`queued` or `Waiting`);
  - `ReleasedUnknown` if its row is `unknown` there (it may have gone): the companion gives it back
    rather than keep a row nobody can settle;
  - `TooLate{Sending | Sent}` while it is being sent, or once sent (`unfiled` and `filing` included);
  - `Refused{reason}` if its history records a refusal: the device applies it as it would the report.

  Deleting the row and recording `Released` or `ReleasedUnknown` for its nonce in the history happen in
  **one transaction**, so a retried take-back (or a `Status`) after a lost answer gets the same answer
  again, never `NotFound`. A take-back of a nonce the companion has never seen voids it (committed
  before the answer) and answers `NotFound`, which the device handles by the
  [authority rule](#notfound-needs-authority). On the device, a **handed** row becomes `queued` again
  only after `Released`. After `ReleasedUnknown` it becomes `unknown` (never `queued`), with `owner`
  cleared and `offer_nonce` kept, so `settle_unknown` never requeues it: the person gets the usual
  "check Sent" flow, with **Send again** or **Delete**. The same rules hold for a row still `offering`
  when the take-back is sent (the companion may have accepted it): `Released` → `queued`,
  `ReleasedUnknown` → `unknown`, `TooLate` → `handed`, `Refused` → `refused`, `NotFound` by the
  [authority rule](#notfound-needs-authority).
- **Reports**: `Sent`, `Waiting{reason}` (the server deferred it or can't be reached; the companion
  retries), `Refused{reason}` and `Unknown{reason}` mirror the companion's outcome into the device's
  outbox list, so the person sees the same states as for a local send (`app/rust/src/api/engine.rs:4162`,
  `delivery_of`); what each does to ownership is [above](#the-rule-one-owner-per-message). After `Sent`,
  the companion deletes the saved Drafts copy. On a device that is not `outbox::send_one` but the
  bridge's `after_sent` (`app/rust/src/api/engine.rs:4504-4514`), so PR 0.2 moves that step into the
  runtime the companion shares.
- **What is handed**: automatically, every Send later row whose time is beyond the Undo window
  (`undo = false`), whenever a companion is linked
  ([D7](#d7-scheduled-send-automatic-handoff)). The schedule sheet offers **Send from this device**
  per message; such a row is marked `keep_local` and never offered. Undo send always stays local:
  its window is seconds long.
- The companion's own sends (from the webmail) use its own outbox the ordinary way. Handed rows also
  show in the webmail's outbox, marked as owned by the device they came from (`handed_from`) and not
  editable there: editing or cancelling one is a take-back from that device.

### NotFound needs authority

"Not found" is only trustworthy if the companion would remember the nonce. It may not:

- its history is pruned after 30 days, so a message it accepted and sent long ago answers `NotFound`;
- a restore from backup, or a downgrade (which is a restore of the pre-upgrade snapshot), brings back a
  store from before it accepted or sent the message.

Turning such a `NotFound` into `queued` would send the message twice. So:

- **`handed` + `NotFound` → always `unknown`.** The companion did accept that row once; "not found" can
  only mean it forgot. The person sees the "check Sent" flow.
- **`offering` + `NotFound` → `queued` only with authority**, else `unknown`. Authority comes from a
  **watermark in the companion's own sequence numbers**, never from clocks: the device's clock and the
  companion's may differ (requests are accepted within ±5 minutes), so comparing a device time with a
  companion time could call a pruned nonce "never seen" and send it twice. Every companion answer
  carries:
  - `store_epoch`: a random id written at store creation and **rotated by `restore`** (and by the
    restore a downgrade uses);
  - `seq`: a counter raised by every change to the handoff tables. Each history record (accepted,
    void, released, reported) stores the `created_seq` it was written at;
  - `pruned_up_to_seq`: the highest `created_seq` pruning has removed. Pruning (after 30 days, by the
    companion's clock alone) removes records **in `created_seq` order only**, and never the record of a
    nonce whose row is still in its active outbox, so every record above `pruned_up_to_seq` is kept.

  The device keeps, per companion, the last `store_epoch` and the highest `seq` it saw, learnt at
  linking and from every answer since. When it writes `offering` it records them on the row
  (`offer_epoch`, `offered_after_seq`). Anything the companion ever writes about that nonce has a
  `created_seq` above `offered_after_seq`. `NotFound` therefore counts only if:
  - the answer's `store_epoch` equals the row's `offer_epoch`;
  - the answer's `seq` is not lower than the row's `offered_after_seq` nor than the highest the device
    has seen under that `store_epoch` (a lower one means the store went back: it is treated as a new
    epoch). That highest `seq` is never lowered within an epoch: the device resets it only when it adopts
    a new `store_epoch`;
  - `offered_after_seq` ≥ the answer's `pruned_up_to_seq` (nothing that could be about this nonce was
    pruned).

  A row with no recorded watermark (the device had no answer from that companion before offering)
  becomes `unknown` on `NotFound`. So does every other case.
- **Void nonces are durable** before `NotFound` is sent, whether the question was a `Status` or a
  take-back, so the answer can't be contradicted by a late Offer.

**`restore` makes the restored store consistent with the epoch it gets**, in one transaction before
the companion serves any request:

- rotate `store_epoch`;
- delete every handed row (`handed_from` set) from its outbox, and clear the restored handoff history
  (accepted, void, released, reported nonces). The devices hold those rows; under the new epoch their
  `Status` gets `NotFound`, which has no authority (epoch changed, and `handed` + `NotFound` is
  `unknown` anyway), so each copy becomes `unknown` with the "check Sent" flow. The restored store can
  neither send a message a device already took back nor resend one it had already sent;
- move the companion's own rows (from the webmail) that are `queued`, `sending` or `unknown` to
  `unknown` with the error "restored from backup", with `claim` and `claimed_at` cleared (no sender of
  the restored store holds them, and `Store::retry_outgoing`, `core/src/store.rs:6263-6269`, only takes a
  row with no claim, while `expire_claims` keeps it), marked so that `settle_unknown` never requeues them
  (like an offered row): they may have gone, or been cancelled, after the backup was taken. The person
  sees them in the webmail's outbox with **Send again** or **Delete**. `refused` rows stay as they are;
  `unfiled` and `filing` rows (already sent) only finish filing.

Residual case: a **raw rollback of the `/data` volume** (a filesystem or VM snapshot put back by the
host, not the `restore` command) keeps the old epoch. Devices that saw a higher `seq` still catch it;
one that went offline before the lost changes and offered in between would not. The operator docs say
to restore only with `piuma-companion restore`, and the companion rotates the epoch at start when its
store's `seq` is lower than the one in a small marker file it rewrites outside SQLite after each change
(a cheap check, not a guarantee if the whole volume is rolled back together).

### Failure modes

| What happens | Result | Why it is safe |
|---|---|---|
| Companion unreachable when the person schedules | Row stays `queued` (no offer leaves); the offer is retried; the device sends it itself if still on at `send_at` | No `offering` row is written until a request can be made |
| Accepted lost (device off, network cut, timeout) | Row stays `offering`; neither side's local sender takes it on the device; on reconnect the device asks `Status{nonce}`, never re-sends the Offer | The companion inserts once per nonce and answers a replay as `Status` would; `offering` is never sent locally |
| Accepted lost, then the companion is restored, then the Offer is replayed | `Declined{EpochChanged}`: the row becomes `unknown` with the "check Sent" flow | The old store may have sent it; `EpochChanged` never requeues |
| Companion answers `NotFound` to an `offering` row | `queued` only with authority (same `store_epoch`, `seq` not lower than seen, `offered_after_seq` ≥ `pruned_up_to_seq`), else `unknown`; the nonce is void on the companion | A late Offer with that nonce is refused; a forgetful companion can't cause a resend ([NotFound needs authority](#notfound-needs-authority)) |
| Companion answers `NotFound` to a `handed` row (history pruned, restored or downgraded store) | Always `unknown`, with the "check Sent" flow | It accepted the row once and may have sent it |
| Take-back answer lost, take-back retried | `Released` again | Deletion and the `Released` record are one transaction |
| Companion unreachable for good while a row is `offering` | Manual take-back gives `unknown` with the usual "check Sent" flow | It may have been accepted |
| Companion can't send for the account (no grant, expired refresh token) | `Declined{NeedsSignIn}` before accepting; row back to `queued` | Ownership never moves to a server that can't send |
| Companion down at `send_at` | Sent late, when it is back; the device shows "Scheduled on your server · late" | The device never steals the row by timeout |
| Companion lost for good (disk gone) | The person picks "Take back from server" on a device; after a warning ("it may have been sent"), the row returns to the device as `unknown`, with the usual "check Sent" flow | Same rule as a stale local claim: `unknown`, never `queued` |
| Companion sent, report lost | The device shows `handed` until the next report or `Status` | Reports are idempotent; `Status` answers from history kept 30 days |
| Companion reports `Unknown` | The row stays `handed`, shown as "may have gone from your server"; no automatic settle or retry on either side. A take-back answers `ReleasedUnknown`: the device's row becomes `unknown` (never `queued`) with the "check Sent" flow | Rows with `owner`/`offer_nonce` are never requeued by `settle_unknown`; the companion deletes its row and records `ReleasedUnknown` in one transaction |
| Companion sends (or settles as sent) a handed row and crashes | The outcome is in its history, or the row is still there: never "gone without a trace" | Outbox change, history record and `seq` bump are one transaction ([Terminal outcomes](#terminal-outcomes-on-the-companion)) |
| `/data` restored from a backup, or downgraded | `restore` rotates `store_epoch`, deletes the restored handed rows and their history, and moves the companion's own `queued`/`sending`/`unknown` rows to `unknown` ("restored from backup"), all in one transaction; devices' `offering` and `handed` rows become `unknown`; a late Offer from before is `Declined{EpochChanged}` | The restored store may not know what it accepted, sent or gave back, so it sends nothing it held at backup time |
| `/data` rolled back by the host (volume or VM snapshot) | Caught when a device saw a higher `seq`; otherwise an `offering` row may be requeued and sent twice | Residual: the docs say to restore only with `restore` |
| Server refuses (4xx/5xx, bad password) | Same handling as on a device (`Outcome::Waiting` / `Refused`), reported to devices | Same code (`outbox::send_one`) |
| Clock skew between device and companion | `send_at` is absolute (Unix seconds); the companion uses its own clock; the device shows the time it asked for. The authority of `NotFound` uses no clock at all | NTP on the host is a documented requirement; the watermark is in the companion's `seq` |
| Companion unlinked with messages handed or offering | Unlinking asks first ("2 scheduled messages are on this server: take them back?"); a forced unlink turns them `unknown` on the device | Never silently dropped |
| A replayed Offer (network, proxy retry) | The companion keeps the nonces it has seen; a replay gets the answer `Status` would give, never `Declined` | Nonce + device signature on the request |
| Two devices take back the same row | Only the device that offered holds the row; other devices don't see handed rows in the first version | Outbox rows are per device today |

## Webmail

### The app on the web

The Flutter app already separates drawing from data: `MailSource` (`app/lib/mail/mail_source.dart`)
is implemented by `EngineMailSource` (`app/lib/mail/engine_source.dart:54`, through
flutter_rust_bridge) and by `DemoMailSource` (`app/lib/mail/demo_source.dart:16`). The webmail adds a
third, `CompanionMailSource`, which calls the companion's JSON API and listens to one WebSocket for
the events the watchers already emit (`SyncEvent`). The API mirrors the bridge functions in
`app/rust/src/api/` closely, so the companion's handlers are thin wrappers around the same engine
calls.

Constraints of Flutter web, and how each is handled:

- **`dart:io` and `dart:ffi`.** About 22 files under `app/lib` import them (files, paths, platform
  checks, notifications, updates, the bridge's IO side). Each needs a conditional import with a web
  stub, or a check of `kIsWeb`. A CI job running `flutter build web` keeps this from regressing once
  started.
- **Features with no web equivalent** (hidden on the web build): on-device AI and translation
  (`translator.dart`, `on_device_model.dart`), tray and window behaviour, the default mail handler and
  `.eml` arrivals (`app/lib/outside/`), Android background service, self-update, app lock (replaced by
  the session and re-authentication). Saving and opening files use browser downloads and uploads.
- **Renderer: CanvasKit, chosen explicitly.** skwasm's multi-threaded mode needs cross-origin
  isolation (COOP + COEP), which this design doesn't set. CanvasKit is several megabytes on first load
  (cached afterwards), draws text in a canvas (browser find-in-page and some extensions don't see it;
  the app's own search covers it), and needs `'wasm-unsafe-eval'` in the CSP. Accepted for a personal
  tool.
- **No service worker.** The build ships none (`--pwa-strategy=none`, or the equivalent of the Flutter
  version in use), so no cached copy of the app or its data outlives a logout or an update; logout
  answers with `Clear-Site-Data: "cache", "cookies", "storage"`.
- **No inline script.** The app's `web/index.html` (there is no `app/web/` yet; PR 0.6 adds a minimal
  one) loads `flutter_bootstrap.js` as a file, so `script-src 'self' 'wasm-unsafe-eval'` holds without
  `'unsafe-inline'`. A test checks the built `index.html` for inline scripts.
- **No third-party requests.** Flutter web by default fetches CanvasKit and fallback fonts from Google
  servers. The build must set a local `canvasKitBaseUrl` and bundle the fonts, so a browser talks only
  to the companion; `connect-src 'self'` then also blocks a fetch that was missed. A test checks the
  built `index.html` and bootstrap for external URLs.
- **Phone and desktop parity** (`AGENTS.md`): the web build uses the same responsive layouts; phone
  browsers get the phone layout.

### Isolating email HTML

Default reading on the web is the engine's **native reading view** (`core/src/reading.rs`): mail is
redrawn as Flutter widgets, no email HTML reaches the browser's DOM at all. This is the main defence and
is why the webmail can be safer than a classic one.

The "original layout" view needs HTML. On the devices it is the engine's cleaned document
(`core/src/original.rs`: scripts, frames, forms, SVG, handlers removed; `default-src 'none'` CSP at
`original.rs:212`) in a system web view (`app/lib/inbox/original_view.dart`). On the web:

1. The engine cleans the message with the same function and tests, in a **web variant**: the device
   document sets `overflow-y:hidden` (`original.rs:215`) because the native web view is resized to its
   content by script, and a scriptless opaque iframe can't be measured. The web variant scrolls itself
   (`overflow-y:auto`) inside a frame bounded by the viewport.
2. The browser shows it in an `<iframe sandbox="allow-popups allow-popups-to-escape-sandbox">`:
   **without** `allow-scripts` and **without** `allow-same-origin`, so the document has an opaque
   origin: no script runs, and it can't read the session cookie, the app's storage or the API, even if
   the sanitizer missed something.
3. The document is served from `GET /content/{one-time id}` with its own response headers:

   ```
   Content-Security-Policy: default-src 'none'; img-src data:; font-src data:;
     style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'self';
     sandbox allow-popups allow-popups-to-escape-sandbox
   X-Content-Type-Options: nosniff
   Cross-Origin-Resource-Policy: same-origin
   Referrer-Policy: no-referrer
   Cache-Control: no-store
   ```

   The CSP's `sandbox` carries the same two flags as the iframe: sandbox flags from the header and the
   frame combine, so a bare `sandbox` would block the link popups. The header also sandboxes the document
   when it is opened outside the frame. The route requires `Sec-Fetch-Dest: iframe` (and a session), so
   it can't be opened as a top-level page of the app's origin. The id is random (128 bits), single-use,
   short-lived and bound to the session.
4. **Remote images** stay placeholders until the person loads them; then the companion fetches them
   ([Remote images on the server](#remote-images-on-the-server)), re-encodes them and inlines them as
   `data:`. The browser never contacts a sender's server, so no tracking pixel sees the reader's IP.
5. **Links**: with no scripts in the frame, the engine rewrites every `href` to `/link/{opaque id}` with
   `target="_blank"` and `rel="noopener noreferrer"`. Ids are made by the server (128-bit, bound to the
   session and to the message), so a message can only point at interstitials for its own links. The
   interstitial page:
   - accepts only `http`, `https` and `mailto` destinations (`mailto` opens compose in the app);
     anything else is shown as text and not followed;
   - shows the full destination and, when the link text names another host, the warning the app shows
     today (`reading::suspicious`, `core/src/reading.rs:538`);
   - never redirects by itself: the person clicks "Continue", a plain link with
     `rel="noopener noreferrer"` under `Referrer-Policy: no-referrer`.
6. The content path lives on the companion's own hostname
   ([D6](#d6-email-html-in-a-sandboxed-iframe-on-the-same-hostname)): no second DNS name or
   certificate. **This is not equivalent to a second hostname.** An opaque origin cuts the document off
   from the app's cookies, storage and API, but the browser still treats it as the same *site*: no
   site-level process isolation (a renderer bug in the frame shares the app's process), and the
   protection depends on the content headers reaching the browser intact (a proxy that strips or
   rewrites the CSP removes the header sandbox; the iframe attribute and the `Sec-Fetch-Dest` check
   remain). The trade-off was accepted in D6; it is listed among the residual risks.

### Remote images on the server

Remote images are not the only request a message can cause. Three places in `core` fetch URLs that a
sender chooses: remote images (`core/src/images.rs`), sender logos and icons (`core/src/pictures.rs`)
and the RFC 8058 one-click unsubscribe (`core/src/newsletter.rs`).

On a server any outbound request a message can steer is a request forgery (SSRF) risk: a message could
point the companion at a cloud metadata endpoint, the Docker bridge, the home LAN or the Tailscale
range, and large remote images are also a memory problem. All three therefore go through one shared
safe client (PR 0.7), and on the companion they stay off until it exists.

**One safe client for every mail-driven fetch** (PR 0.7): a module in `core` that images, pictures and
the newsletter one-click all go through on the companion. It:

- resolves the name itself and **pins the connection to the checked address** (no second lookup, so DNS
  rebinding can't swap it);
- refuses loopback, private (RFC 1918), link-local, CGNAT (`100.64.0.0/10`), IPv6 ULA and link-local,
  multicast, unspecified, documentation and other reserved ranges, and IPv4-mapped or -embedded IPv6
  forms of any of these;
- follows redirects itself, at most **5** (3 for pictures), re-checking scheme (`https` only for
  pictures and one-click), host and address at every hop, and never re-sends a `POST` to another host;
- ignores proxy settings from the environment (`.no_proxy()`), so a proxy can't do the connecting
  for it;
- keeps today's size and time limits.

If it is not in place, the companion turns sender pictures and one-click unsubscribe off (both are
conveniences) and refuses to fetch remote images. It must land before Phase 3 step 10, the first step
that serves mail to a browser.

On top, the server:

- caps bytes per image (the existing 8 MiB), **per message** (for example 32 MiB) and the number of
  images per message (for example 100), with a few fetches at a time per session and globally;
- **bounds decoding memory**: the devices' decode limits allow about 140 MiB per decode. The server runs decodes (images, icons,
  attachment previews) behind a global semaphore of 2 and uses a lower pixel limit (16 million, about
  80 MiB per decode), so a message full of large pictures can't take more than a few hundred MiB;
- re-encodes what it fetched before inlining (today `images.rs` only decodes; re-encoding is new in
  Phase 3).

### Attachments

- Downloaded from `GET /attachment/{message}/{part}`, always with `Content-Type:
  application/octet-stream`, `Content-Disposition: attachment; filename*=UTF-8''…` (RFC 5987, the name
  cleaned of path and control characters), `X-Content-Type-Options: nosniff` and
  `Content-Security-Policy: sandbox`. Never rendered inline on the app's origin, whatever the type.
- The route requires the session and `Sec-Fetch-Site: same-origin` (or a one-time download token made by
  the API), so another site can't make the browser fetch an attachment.
- Image previews: decoded within the server's decode limits (16 million pixels, behind the global
  semaphore of 2, [Remote images on the server](#remote-images-on-the-server)), not the devices' larger
  ones, and re-encoded (new in Phase 3), shown as `data:` or blob URLs.
- PDF and other previews: not in the first version (or only inside the sandboxed content path).
- Uploads (compose): the only state-changing route that is not JSON (a streamed body); it still needs
  `X-Piuma: 1` and the Origin check. Streamed to `/data/tmp`, size limit equal to the account's SMTP
  limit or a configured cap (default 50 MB), removed when the message is sent or discarded; files older
  than a day are swept at start and hourly, and `/data/tmp` as a whole has a disk cap.
- The engine's "can run, ask first" warning carries over as a confirmation before download.

## Security

The companion holds the same assets as a device (mail, credentials, the space key) but is **reachable
from the internet** and **unattended**. Everything below is about that difference.

### Users (D1)

One companion serves **one person**, the owner of one sync space. Several people run several
containers (a compose file can hold more than one). This keeps the authorization model trivial (logged
in = owner), avoids cross-user isolation bugs, and matches the app (one person, many accounts). See
[D1](#d1-one-person-per-companion).

### Authentication (D2)

- **First run.** The container prints a one-time setup token to its log: 128 random bits or more,
  compared in constant time (only its hash is stored), valid for 24 hours (a restart prints a new one), throttled like a login.
  The setup page refuses to run without it, so a companion exposed before setup can't be claimed by the
  first visitor.
- **Primary: passkeys** (WebAuthn, resident keys, user verification required). Phishing-resistant and
  nothing to guess.
- **Fallback: password + TOTP**, both required. Passwords at least 12 characters, checked against a
  local list of common passwords, kept as Argon2id (same parameters as the app lock PIN,
  `core/src/app_lock.rs:19`: 19 MiB per hash). The last accepted TOTP time step is stored, so a code
  can't be used twice.
- **Recovery codes**: 10, each at least 128 bits with a short id prefix (the server finds the row by
  the id, then checks the Argon2id hash of the rest), single-use, shown once.
- **Reverse-proxy login** (an identity provider in front, through forward auth or OIDC) is an advanced
  option, offered next to the built-in login and never as its only one. When it is on, the companion
  accepts the identity header **only** on connections from the configured proxy addresses, and still
  requires its own session cookie afterwards.

### Sessions

- Opaque 256-bit random id, stored server-side (hashed) with creation time, last use, user agent and
  coarse IP; the cookie is `__Host-piuma_session`, `Secure`, `HttpOnly`, `SameSite=Lax`, `Path=/`.
  **Lax, not Strict**, because two top-level navigations must carry it: the OAuth redirect back from
  Google or Microsoft ([D4](#d4-oauth-the-companion-signs-in-on-its-own)), and `/link/{id}` opened from
  the opaque-origin content frame, which the browser treats as cross-site. CSRF is still stopped by the
  checks below, which don't depend on the cookie's SameSite mode. No `GET` changes state, with two
  narrow exceptions: using up a one-time id (`/content`, `/link`), and the **OAuth callback**, which
  stores a grant and so must defend itself:
  - when the person starts a sign-in (a JSON `POST`, re-authenticated), the companion makes `state` and
    a PKCE verifier and keeps them **server-side**, bound to that session and to the target account,
    for 10 minutes;
  - the callback is accepted only with a `state` that exists, belongs to the calling session and was
    not used (it is deleted on first use, success or not); the code is exchanged with that verifier;
  - the granted identity (the ID token's or userinfo's address, then the IMAP/SMTP login) must match
    the account the sign-in was started for, or the grant is discarded and revoked;
  - a callback without a valid `state` changes nothing and shows an error page.
- Idle timeout 12 hours, absolute lifetime 30 days, both configurable; new id on every login.
- **Re-authentication** (passkey, or password + TOTP, within the last 10 minutes) for sensitive
  actions: adding or removing a mail account, changing an account's credentials or OAuth grant, export,
  changing login methods (passkeys, password, TOTP, recovery codes), revoking sessions.
- There is **no membership action** in the web UI or API (no approving, unlinking or phrase,
  [D5](#d5-the-companion-is-a-full-member-of-the-sync-space)) and **no endpoint that returns a stored
  secret** (mail passwords, refresh tokens, the device key): they can be replaced, never read back.
- A Sessions page lists them and revokes any; "log out everywhere". Revoking a session, or its expiry,
  also closes its webmail WebSocket at once.

### Device API authentication

Devices talk to the companion (handoffs, and later the space transport) through a separate API with no
cookies and no browser sessions. There is no credential issued at pairing: a device signs each request
with its **space signing key** (Ed25519), and the companion checks it against the signing keys of the
current members of the membership log (`core/src/space_log.rs`, `Member::sign`). A removed device is
refused at its next request.

- Signed bytes: a domain-separation prefix (`piuma-companion-request-v1\0`), then one unambiguous
  encoding of the fields (a JSON array, as `Entry::message` does in `core/src/space_log.rs:140`, or
  length-prefixed fields; never plain concatenation): method, path, the canonical query, SHA-256 of the
  body, a timestamp, a random 128-bit nonce, the device id, and the **target**: the companion's device
  id and the host of its public URL. A request signed for one companion can't be replayed to another.
- Answers are not signed: they travel over the TLS connection the device opened to the companion's
  `https://` address. Nothing in the handoff trusts an answer beyond what that connection does.
- The timestamp must be within ±5 minutes of the companion's clock; nonces are remembered for that
  window, so a request can't be replayed.
- Rate limited per device id, and failed signatures per IP.
- The wake-up WebSocket of the space transport (`/api/space/changes`) is opened with a signed upgrade
  request (same scheme, empty body) and has no cookie. The companion closes it as soon as the log no
  longer lists the device as a member, not only at its next request.

### CSRF and cross-origin

- Every state-changing request must be JSON (`Content-Type: application/json`; the upload route is the
  one exception, see [Attachments](#attachments)), carry a custom header (`X-Piuma: 1`) and pass an
  **Origin / `Sec-Fetch-Site`** check against the configured public URL; anything else is refused before
  routing. HTML forms can't produce such requests cross-site, whatever the cookie's SameSite mode.
- No CORS: the API answers no cross-origin request.
- The webmail's WebSocket checks `Origin` at the handshake and authenticates with the session cookie.
  (The devices' wake-up socket is a different one: no cookie, a signed upgrade, [Device API
  authentication](#device-api-authentication).)

### Rate limiting

- Login: per account and per client IP, free for 5 tries, then growing waits (30 s, 1 min, 5 min,
  15 min, then an hour each), kept on disk so a restart doesn't reset them; the same schedule as the
  app lock. The same applies to TOTP codes, recovery codes and the setup token.
- **No owner lockout.** The waits apply to the password route only: a passkey login is never blocked by
  password failures, so someone hammering the password can't lock the owner out. Passkey ceremonies are
  limited per IP (nothing to guess).
- **Argon2id is bounded.** At most a few hashes run at once (for example 2, each 19 MiB) behind a global
  queue with a short timeout, so a flood of login attempts can't exhaust memory or CPU.
- API: a generous token bucket per session; the content and attachment endpoints per session too.
- Client IP: taken from `X-Forwarded-For` / `Forwarded` **only** when the connection comes from the
  configured trusted proxy network, reading the list right to left and taking the first address that is
  not a trusted proxy; otherwise the socket address.
- Failed logins are logged (time, coarse IP, method) and shown on the Sessions page.

### Security headers (app shell and API)

```
Content-Security-Policy: default-src 'self'; script-src 'self' 'wasm-unsafe-eval';
  style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self';
  connect-src 'self'; frame-src 'self'; worker-src 'self'; frame-ancestors 'none';
  object-src 'none'; base-uri 'none'; form-action 'self'
Strict-Transport-Security: max-age=31536000; includeSubDomains
X-Content-Type-Options: nosniff
Referrer-Policy: no-referrer
Permissions-Policy: camera=(), microphone=(), geolocation=(), payment=(), usb=()
Cross-Origin-Opener-Policy: same-origin
Cross-Origin-Resource-Policy: same-origin
Cache-Control: no-store            (API and content; static assets get hashed names and long caching)
```

The companion sets them itself, so they hold whatever the reverse proxy does. A startup check refuses
to serve over plain HTTP unless `PIUMA_INSECURE_HTTP=1` is set (local testing only); HSTS is sent only
when the public URL is `https://`.

### Secrets at rest (D3)

What the companion keeps that is secret: account passwords (from the space's `secret` pseudo-table,
`space_merge.rs`, `SECRETS`), OAuth refresh tokens it obtained, its space device key, session and
login data.

Decided ([D3](#d3-server-secrets-sealed-with-a-key-from-a-docker-secret)): a **key-encryption key** read at start from a file (`/run/secrets/piuma_kek`, a Docker or
compose secret, 32 random bytes; the companion refuses to start if the file is missing, unreadable or
not exactly 32 bytes), used to seal the secrets in `secrets.db` in `/data`: each row on its own with
XChaCha20-Poly1305 (the same primitive as the space), a random nonce, and the row's kind and id as
associated data, so a sealed value can't be moved to another row. Sessions, login counters and other
data that is not a secret live in ordinary SQLite tables (session ids are stored hashed). The mail store itself is not encrypted separately, as on devices; the
host's disk encryption is the protection for it. A backup of `/data` without the key file opens no
credential. Unattended sending after a restart works because the key is there without anyone logging
in.

Honest limit, stated in the docs: whoever controls the host (root on it, or the Docker socket) can read
everything the companion can, the same way someone with an unlocked device can.

### Network

- The container listens on one HTTP port on an internal network; TLS ends at the reverse proxy.
- Outbound: to the person's mail, CardDAV and CalDAV servers and the OAuth providers; and to addresses
  chosen by senders of mail: remote images the person loads, sender pictures (BIMI logos and site
  icons, looked up when a message is opened) and one-click unsubscribe requests. Every request of the
  second kind goes through the safe client of
  [Remote images on the server](#remote-images-on-the-server), or the feature is off. No telemetry, no
  update checks, no report relay unless the person sends a report.
- The docs recommend private access first (a VPN or Tailscale-style overlay) and describe public
  exposure behind a proxy as supported.

### Updates

- Images built by the same "Release" workflow as the apps, from `main` after CI, multi-arch, with a
  build provenance attestation and a signature; verified with `gh attestation verify
  oci://ghcr.io/piuma-mail/companion:<version>` like the other files (`SECURITY.md`). Tags: `vX.Y.Z`,
  `beta`, and digests; the docs pin by version.
- **How operators hear about security fixes**: GitHub security advisories and releases of the
  repository (watch "Releases" and "Security"); release notes mark companion security fixes. The
  companion itself makes no update checks.
- No self-update inside the container. The person updates the image (by hand or with a tool of their
  choice).
- Store migrations are forward-only, as on devices. Before migrating, the companion writes a snapshot
  of the store to `/data/backups/pre-<version>.sqlite`; it refuses to open a store written by a newer
  version. The space's `FORMAT`/`SCHEMA` rules (`space_merge.rs`) already let a companion one version
  behind the devices read what it understands and never write a newer schema.
- A companion too old for the space (format or schema) shows a banner in the webmail and keeps
  serving read-only.

### Threat model additions

To be merged into `docs/threat-model.md` when the first companion PR lands:

- **Assets**: the companion's store, `secrets.db` and KEK, its space device key, sessions and login
  methods, backups.
- **New attackers**: internet scanners and credential stuffers; a sender of mail aiming at the web
  origin (XSS through mail content) or at the server's network (request forgery through remote image,
  sender picture and one-click unsubscribe URLs, [Remote images on the server](#remote-images-on-the-server)); a malicious website (CSRF, clickjacking, WebSocket hijacking); a
  network attacker between proxy and container on a shared host; a compromised host; a misconfigured
  proxy (stripped headers, forged `X-Forwarded-For`, plain HTTP).
- **Trust boundaries**: browser ↔ companion (sessions, CSRF, CSP); email HTML ↔ web origin (sandboxed
  iframe, opaque origin, content path); device ↔ companion (signed, sealed notes; the companion as a
  full space member, [D5](#d5-the-companion-is-a-full-member-of-the-sync-space)); companion ↔ mail
  servers (as devices).
- **A compromised companion** (code running on the host, or its device key and KEK stolen together) can:
  - read and send mail of every account it holds, and read the passwords synced through the space;
  - change synced settings (rules, signatures, accounts) for every device;
  - because it is a full member: **approve a device of the attacker's** (an `Add`), which keeps access
    to the space after the companion itself is unlinked; **replace the recovery phrase** (a `Phrase`);
    and **remove the person's other devices** (a `Remove`), each of which rotates the content key.

  This is the trade-off of [D5](#d5-the-companion-is-a-full-member-of-the-sync-space), accepted to keep
  the membership log unchanged. A stolen *webmail session* is not enough for these: the companion's UI
  and API offer no membership action.
- **Mitigations that remain** for the membership powers:
  - **Notices on every device.** Each device shows a notice when the log gains an `Add`, `Remove` or
    `Phrase` entry, naming the member that signed it ("Your server approved a new device: Pixel 9")
    and offering to unlink both from there (PR 0.5). Names come from the device's own directory of
    first-seen names, not from the space, which a full member can rewrite
    ([Pairing](#pairing-and-device-keys)). An approval made by the companion is the unusual case and is
    worded as such.
  - **Membership history.** Settings › Devices & sync lists the signed log entries (who added,
    removed or changed what, and when this device first saw it: entries carry no signed time), so a
    change made while every device was off is visible the next time one opens.
  - **Revocation from any device.** Unlinking the companion, and any device it approved, works from
    any linked device: a `Remove` plus a new content key, so the companion's copy of the key opens
    nothing new. Mail passwords it held must then be changed at the provider, and the companion's
    OAuth grants revoked in the Google and Microsoft account settings (its refresh tokens stay valid
    otherwise); the docs say so next to the unlink action. This works only from a device the companion
    has not already removed: if it removed them all, see the next point.
  - **If the phrase was replaced or the person's devices were removed**: the mail accounts on the
    devices keep working (their credentials are in each device's keychain, not only in the space);
    the person starts a new space from a device, re-pairs the others and changes the mail passwords.
    Settings synced before the attack are still on the devices that had them.
  - **Hardening guidance** in the operator docs: private access first (VPN or overlay network);
    passkey login, with the password fallback disabled when not needed; the KEK kept outside the
    `/data` volume and its backups; host and Docker socket access limited to the owner; updates
    pinned by version and verified.
- **Residual risks**: host compromise (with the full membership powers above, until the person notices
  and revokes); Flutter web's renderer and the browser itself; the content frame sharing the app's site
  and renderer process (no site isolation, [D6](#d6-email-html-in-a-sandboxed-iframe-on-the-same-hostname));
  a reverse proxy that strips or rewrites the content path's headers; gaps in the safe client's address
  checks (images, pictures, one-click unsubscribe); a person who exposes the companion without TLS or with a weak fallback
  login.

## Operations

### The image

- Multi-stage build: Rust (`cargo build --release -p piuma-companion`), Flutter web
  (`flutter build web --release` with local CanvasKit and fonts), then a minimal runtime image
  (distroless or Debian slim with CA certificates and tzdata).
- Runs as a non-root user (uid 10001), read-only root filesystem, one writable volume `/data`, no
  capabilities, a `HEALTHCHECK` on `/healthz`.
- `linux/amd64` and `linux/arm64` (NAS boxes and Raspberry Pi 4/5).
- `/healthz` answers without a session and says only "ok" or "starting"; no versions, no account data.
- **Stopping**: on `SIGTERM` the companion stops taking requests, lets running sends finish or reach a
  safe point (an outbox claim left behind becomes `unknown`, as on a device), closes the store and
  exits within the compose stop timeout.
- **`piuma-companion reset-auth`** (run with `docker compose exec`, next to the live server): in one
  transaction it removes every login method and session, stores the hash of a new setup token and
  raises an auth generation counter; it then prints the token. The running server checks the
  generation on every request, and every open webmail WebSocket re-checks it before each push and on a
  timer (every few seconds), so it drops every session and socket and serves the setup page at once,
  with no restart. For an owner who lost every passkey, the TOTP device and the recovery codes.
  Whoever can run it already controls the host.
- Settings by environment: `PIUMA_PUBLIC_URL` (required, e.g. `https://mail.example.com`),
  `PIUMA_TRUSTED_PROXIES` (CIDRs), `PIUMA_KEK_FILE`, `PIUMA_LOG` (level), `TZ`.

### Compose example

```yaml
services:
  piuma:
    image: ghcr.io/piuma-mail/companion:1.0.0   # pin a version
    restart: unless-stopped
    read_only: true
    user: "10001:10001"
    cap_drop: [ALL]
    security_opt: ["no-new-privileges:true"]
    environment:
      PIUMA_PUBLIC_URL: https://mail.example.com
      PIUMA_TRUSTED_PROXIES: 172.30.0.0/24
      TZ: Europe/Rome
    secrets: [piuma_kek]
    volumes:
      - piuma-data:/data
    networks: [proxy]
    tmpfs: [/tmp]

  caddy:
    image: caddy:2
    restart: unless-stopped
    ports: ["443:443", "80:80"]
    volumes:
      - ./Caddyfile:/etc/caddy/Caddyfile:ro
      - caddy-data:/data
    networks: [proxy]

secrets:
  piuma_kek:
    file: ./piuma_kek
    # head -c 32 /dev/urandom > piuma_kek
    # sudo chown 10001:10001 piuma_kek && sudo chmod 400 piuma_kek
    # (compose bind-mounts the file as is: the container user must be able to read it)

volumes:
  piuma-data:
  caddy-data:

networks:
  proxy:
    ipam:
      config: [{ subnet: 172.30.0.0/24 }]
```

```
# Caddyfile
mail.example.com {
    reverse_proxy piuma:8080
}
```

The docs also give the equivalent for Traefik and nginx (WebSocket upgrade, no response buffering for
the event stream, body size limit at least the upload cap).

### Backups and restore

- `piuma-companion backup /data/backups` (also on a schedule, daily by default, keeping 7): an online
  SQLite backup of the store (`VACUUM INTO`), `secrets.db`, and a manifest with versions and checksums.
  The KEK is **not** in the backup; the docs say to keep it separately (password manager).
- **Backups hold readable mail.** Only `secrets.db` is sealed; the store copy is the plain mailbox, as on
  the host's disk. The docs say so, and `backup --encrypt` (with a key or passphrase of the operator's)
  is offered for copies that leave the host.
- Restore: stop, `piuma-companion restore <backup>` into an empty `/data`, start with the same KEK.
  Before the store serves anything, `restore` in one transaction rotates `store_epoch`, deletes the
  handed rows and the handoff history it brought back, and moves the companion's own `queued`,
  `sending` and `unknown` rows to `unknown` ("restored from backup", never requeued automatically)
  ([NotFound needs authority](#notfound-needs-authority)). Nothing the backup held is sent again by
  itself: devices see their handed messages as `unknown` with the "check Sent" flow, and the webmail
  shows its own as "restored from backup" with **Send again** or **Delete**. Putting back a raw copy of
  the volume skips all of this and is not supported.
- What a lost companion costs, if there is no backup: the mail cache (re-synced from the servers), the
  webmail login (set up again), handed messages (taken back from a device as described above). The sync
  space lives on in the folder and on the devices. This is the reason handoffs keep the device's copy.

### Upgrades

Pull the new image, `docker compose up -d`. The companion snapshots before migrating; a failed
migration (one transaction, before anything is served) leaves the old store in place and exits with
the reason; nothing was sent in between, so no epoch change is needed. Downgrade = restore the
pre-upgrade snapshot with the older image, through `restore`, with all of its steps above: anything
the newer version accepted, sent, gave back or cancelled since the snapshot is unknown to the old
store, so handed rows go `unknown` on the devices and its own pending rows `unknown` in the webmail.

### Resources

Estimates to be confirmed by a benchmark PR:

- **RAM**: about 100 MB idle plus about 10 MB per watched account (IMAP IDLE connections) and SQLite
  page cache; 512 MB is comfortable for a person with a few accounts.
- **CPU**: idle most of the time; the first sync of a large mailbox and search indexing are the peaks.
- **Disk**: the mail cache, like a device that keeps everything (bodies and attachments on demand),
  plus backups: with seven daily full copies, budget about **8× the store** (or keep fewer, or move
  backups off the volume), plus the upload cap for `/data/tmp`.
- **Logs**: the engine's redaction rules (`core/src/feedback.rs`) apply: no message content,
  addresses redacted. Requests are logged by **route template** (`/api/messages/{id}`), never the full
  URL. No personal data or token ever goes in a URL: search is a `POST` with a JSON body, and the
  one-time ids of `/content` and `/link` are worthless once used.

## Privacy and licensing

- **Who handles the data**: the person who runs the companion. The project runs nothing, receives
  nothing and has no access. `PRIVACY.md` gets a short section saying so. Someone who runs a companion
  for others is their data controller or processor; the project's notice doesn't cover that.
- **No third-party requests** from the webmail (fonts, CanvasKit, analytics) and no telemetry from the
  server.
- **Remote content** is fetched by the server, never the browser: images only after the person asks,
  sender pictures when a message is opened (as on devices). Senders see the server's IP, not the
  reader's.
- **License**: the companion is part of the repository and GPL-3.0-or-later like everything else.
  GPL doesn't require someone who offers a modified companion over the network to share its source
  (AGPL would). This document does not propose a change; it is noted because the companion is the
  first network service of the project. `LICENSE-APPSTORE.md` is not relevant to a container image.
- **Dependencies**: the HTTP stack (for example `axum`/`hyper`/`tower`), WebAuthn and TOTP crates go
  through `deny.toml` and the usual review like any dependency.
- **OAuth provider terms**: an OAuth client used by a server that stores mail is, for Google's
  restricted `https://mail.google.com/` scope, an app that may need verification and a security
  assessment if used by others. A person who registers their own client for their own use is in a
  different position than the project's shared client. This needs checking against Google's and
  Microsoft's current policies before [D4](#d4-oauth-the-companion-signs-in-on-its-own) is implemented.
  The operator docs then walk the person through registering their own client.

## Roadmap

Each step is one pull request (or a few small ones), with tests, and leaves `main` working. The
maintainer has taken the decisions in the last section; nothing in phases 1–6 starts before this
document is approved.

**Phase 0: make room in the current code** (useful on its own, no companion yet)
See [What to change now](#what-to-change-now): PRs 0.1–0.7.

**Phase 1: an empty, secure companion**
1. `companion/` crate in this workspace: HTTP server, config, `/healthz`, security headers, static
   files, graceful shutdown.
2. `secrets.db` and the KEK: loading `/run/secrets/piuma_kek` (refusing to start without a valid one),
   per-row sealing with kind and id as associated data, with tests. Step 3's TOTP secrets are its first
   rows.
3. Setup token, passkeys (primary), password + TOTP (fallback), recovery codes, sessions,
   re-authentication, rate limits (including the Argon2id bound), CSRF checks, `reset-auth`; tests for
   each (including header and cookie snapshots).
4. Dockerfile, compose example, image in the Release workflow (multi-arch, attested); the image serves
   only a placeholder page until the web build exists (step 9). `docs/companion/` for operators,
   including the hardening guidance; threat model section filled in and reviewed.

**Phase 2: the engine on the server**
5. Credentials backend for the server: the `Credentials` trait of PR 0.1 implemented on top of
   `secrets.db` (step 2): mail passwords, OAuth refresh tokens, the device key.
6. Pairing into the space as `kind = "companion"`, a full member; accounts and passwords arrive
   through the space; watchers run; backups and restore commands. The web UI and API expose no
   membership action (approve, remove, phrase) and no secret-read endpoint. Needs PR 0.5 merged first.
7. OAuth sign-in on the companion with the person's own client, after checking Google's and
   Microsoft's rules ([D4](#d4-oauth-the-companion-signs-in-on-its-own)); `state` and PKCE bound to
   session and account, granted address checked ([Sessions](#sessions)); app passwords as the
   fallback; operator docs for registering the client.
8. The signed device API ([Device API authentication](#device-api-authentication)): request signing in
   the engine, verification against the log's members, nonce cache, with tests. Phases 5 and 6 build on
   it.

**Phase 3: webmail, reading**
9. Finish what PR 0.6 started: local CanvasKit and fonts, stub or replace every plugin without a web
   implementation, the tests for inline scripts and external URLs, and make the `flutter build web` CI
   job blocking.
10. JSON API + WebSocket for reading: folders, lists, the native reading view, search (as `POST`).
    `CompanionMailSource`. Needs PR 0.7 (the safe client) merged.
11. Original layout through the sandboxed content path (web variant of `original.rs`); link
    interstitial; remote images through the server fetcher with its address checks and caps
    ([Remote images on the server](#remote-images-on-the-server)) and re-encoding; attachment
    downloads.

**Phase 4: webmail, acting** (completes the first webmail release,
[D9](#d9-first-webmail-release-read-search-organise-compose-and-reply))
12. Flags, move, archive, delete, labels (through `pending.rs`, as on devices).
13. Compose, reply, forward, upload attachments, the companion's own outbox, drafts.

**Phase 5: scheduled send handoff** (needs step 8 and PR 0.4)
14. Handoff messages (the watermark `GET`, `Offer`, `Accepted`, `Declined`, `Status`, `NotFound`, `TakeBack`, `Released`,
    `ReleasedUnknown`, `TooLate`, reports) on the device API, in the engine, with property tests for
    "never twice" under every interleaving, lost answers and replays included, and for `NotFound` after pruning, restore and
    rollback; the handoff history with `created_seq` and `pruned_up_to_seq`, the per-companion
    watermark on devices, `restore`'s single transaction, and terminal outcomes written with their
    history record in one transaction.
15. App: automatic handoff of every Send later beyond the Undo window, "Send from this device" in the
    schedule sheet, "Scheduled on your server" in the outbox, take back, unlink warnings (phone and
    desktop layouts, mockup first).

**Phase 6: the companion as a space transport** (needs step 8 and PR 0.3)
16. `Companion` transport on the device API; multiple transports per space; wake-up signal.

**Later, separate designs**: notifications while devices are off (UnifiedPush/ntfy), calendars and
contacts on the web, Vault and rules on the web. Several people keep being served by several
companions ([D1](#d1-one-person-per-companion)).

## What to change now

Small, independent PRs that keep the app as it is and remove later rework. Each is worth doing even if
the companion never comes.

| PR | Change | Where | Why now |
|---|---|---|---|
| 0.1 | A `Credentials` trait in `core` with the keychain implementation behind it | `app/rust/src/credentials.rs` → `core` trait + bridge impl | The runtime of PR 0.2 needs credentials without the bridge; a server backend becomes a new impl, not a fork |
| 0.2 | Move the engine runtime (opened store, watcher registry, event sink, sender name) from statics in the bridge into a `piuma_core::runtime::Runtime` type that takes a `Credentials`; the bridge keeps one instance | `app/rust/src/api/engine.rs` (`ENGINE`, `WATCHERS`, `SYNC_SINK`, `outbox_sender`) → `core/src/` | The companion links `piuma-core`, not the FRB crate; also makes watchers testable without the bridge |
| 0.3 | `Transport` gains an optional `changes()` (default: none); a space can have more than one transport: reads take the union, writes go to all; note ids namespaced per transport and `remove()` sent only to the issuer; the folder is primary, others best-effort; `relocate()` only on the folder | `core/src/space_sync.rs:93`, the pruning at `:634` and `:942` | Keeps the folder the transport of record while allowing a second one; tests with two `Memory` transports |
| 0.4 | Outbox: an `owner` column (null = this device), `offer_nonce` and `keep_local` columns, and the `offering` and `handed` states. Old builds already read an unknown state as waiting (`State::from_column`) and never claim it (`claim_outgoing`/`due_outgoing` take only `queued`); the real work is giving the new states their own answers in `send_one`'s refusal match (`outbox.rs:216-223`, today they would read as "not yet") and in the bridge's deliver loop (`engine.rs:4241-4271`, today they would wait out the deadline); `Store::settle_unknown` never requeues (`sent == false`) a row with `owner` or `offer_nonce` set (nor one marked "restored from backup"); `Store::take_outgoing` (`store.rs:6039`) and the bridge's `take_outgoing` (`engine.rs:4357-4369`, today it would answer "already sent") get their own answer for `offering`/`handed` ("on your server: take it back first"); so does the bridge's `retry_outgoing` (`engine.rs:4437-4448`, today the store's refusal reads as "being sent"), and `Store::retry_outgoing` (any retry, whatever the state) clears `owner`, `offer_nonce`, `offer_epoch`, `offered_after_seq` and the "restored from backup" marker (a fresh local row), as does a refusal; `Store::settle_unknown` with `sent == true` reports whether its `DELETE` removed the row, and `outbox::settle_unknown` returns `Vec<outbox::Sent>` (with `saved` and `message_id`) for those only, so the caller runs `after_sent` for them; `UNSENT_STATES` (`store.rs:1764`, what account removal waits on) gains `offering` and `handed`. The row columns of the watermark (`offer_epoch`, `offered_after_seq`) land here too, unused until Phase 5; the per-companion watermark and the companion's history tables come with Phase 5 | `core/src/outbox.rs`, `core/src/store.rs` migration, `app/rust/src/api/engine.rs` | A migration now costs less than later; tests that no local sender, settle or take ever moves an `offering` or `handed` row, or an `unknown` one that was offered |
| 0.5 | Membership notices and history: every device keeps a local append-only device directory (id, first-seen name, kind and time); shows a notice when the log gains an `Add`, `Remove` or `Phrase` entry, naming the signer from that directory, with "unlink" from the notice; Settings › Devices & sync lists the log's entries with first-seen times. Mockup first (`CONTRIBUTING.md`). (Replaces the member-roles PR of the first draft, dropped with [D5](#d5-the-companion-is-a-full-member-of-the-sync-space).) | `core/src/space_log.rs` (reading entries and signers), `core/src/store.rs` (directory), `app/lib/settings/sync_page.dart` | The main mitigation for a full-member companion must exist before one joins any space; it also helps today against a lost or stolen device |
| 0.6 | Start web-readiness of `app/`: conditional imports for the ~22 files using `dart:io`/`dart:ffi`; a minimal `app/web/` scaffold (an `index.html` that loads `flutter_bootstrap.js` as a file, no inline script, built with no service worker) so the build can run; a non-blocking CI job `flutter build web` (Phase 3 step 9 finishes it) | `app/lib/**`, `app/web/`, `.github/workflows/` | Stops new code from adding web blockers; no behaviour change on devices |
| 0.7 | One safe HTTP client for every fetch a message can cause: images, sender pictures, one-click unsubscribe ([Remote images on the server](#remote-images-on-the-server)): resolve and pin, refuse private and reserved ranges, redirects re-checked per hop, `.no_proxy()` | new module in `core/src/`, `images.rs`, `pictures.rs`, `newsletter.rs` | Required before Phase 3 step 10 |

Also, from now on: new code in the bridge stays a thin wrapper over `piuma-core`, so the companion's
API can wrap the same functions.

## Decisions (2026-12-07)

The maintainer answered the open questions of the first draft. Each decision below is reflected in the
sections above; the options that were not taken are kept in one line so the reasoning stays visible.

### D1. One person per companion

One companion serves one person, the owner of one sync space. Several people run several containers
(one compose file can hold more than one). Logged in means owner: no user table, no admin role, no
cross-user isolation to get wrong. *Not taken*: multi-user from the start; a reserved `user` segment in
the store layout and API.

### D2. Login: passkeys, with password + TOTP and recovery codes

Passkeys (WebAuthn) are the primary login. Password + TOTP, both required, is the fallback for browsers
or machines without a passkey, and ten single-use recovery codes cover a lost authenticator. Details in
[Authentication](#authentication-d2). Reverse-proxy or OIDC login stays an advanced option, never the
only one. *Not taken*: password + TOTP only (phishable); passkeys only (locks out people without a
synced passkey provider); proxy login only (security depends on each setup).

### D3. Server secrets sealed with a key from a Docker secret

Account passwords, OAuth refresh tokens, the companion's device key and login data are sealed in
`secrets.db` with a key-encryption key read at start from a Docker or compose secret file. Unattended
sync and sends work after a restart; a backup without the key opens no credential; root on the host can
read everything (stated in the docs). Details in [Secrets at rest](#secrets-at-rest-d3). *Not taken*: a
key derived at login (nothing would sync or send after a restart until the owner logs in, which defeats
scheduled send); plaintext protected by file permissions.

### D4. OAuth: the companion signs in on its own

Refresh tokens still never travel through the space (`CONTRIBUTING.md`, "Sign-in with Microsoft and
Google"). For an OAuth account the companion runs its own sign-in in the browser, redirecting to its own
domain, with an OAuth client registered by the person who installs the companion (the operator docs walk
through the registration for Google and Microsoft). Each grant belongs to the companion alone. App
passwords, where the provider offers them, are the fallback for people who don't want to register a
client.

**Before implementing**: Google's and Microsoft's current rules for an OAuth client that stores mail on
a server must be checked (for Google, the restricted `https://mail.google.com/` scope, verification
and the security assessment; for Microsoft, the app registration and consent rules for a confidential
client). See [Privacy and licensing](#privacy-and-licensing). *Not taken*: a device handing its refresh
token to the companion (changes a security rule, shares one grant between two machines); password
accounts only; the device authorization grant (Google doesn't allow the mail scope in it).

### D5. The companion is a full member of the sync space

The companion joins the space as a member like any device, with no role restriction. No change to the
membership log is needed (the earlier roles proposal is dropped), and the companion can do everything a
device can, including approving devices, removing them and replacing the recovery phrase.

This is the riskier option, and it was chosen knowingly: a server reachable from the internet holds the
same power over the space as a phone in a pocket. [Threat model additions](#threat-model-additions)
lists what this means and the mitigations that remain: membership notices on every device, the
membership history in Settings, revocation from any device, no membership actions in the companion's
own UI or API, and hardening guidance. *Not taken*: a restricted member (needed a role in the log and a
`FORMAT` change); not a member at all (passwords and settings typed on the companion by hand).

### D6. Email HTML in a sandboxed iframe on the same hostname

The "original layout" view is shown in an `<iframe sandbox>` without scripts and without
`allow-same-origin`, loaded from a single-use path (`/content/{one-time id}`) on the companion's own
hostname, with its own Content Security Policy. No second hostname or certificate is needed. Details in
[Isolating email HTML](#isolating-email-html). *Not taken*: a mandatory second hostname for the content
path; no original layout on the web.

### D7. Scheduled send: automatic handoff

When a companion is linked, every Send later whose time is beyond the Undo window is handed to it
automatically. The schedule sheet has a per-message **Send from this device** choice that keeps the
message on the device. Undo send always stays local. Details in
[Scheduled send](#scheduled-send-handing-the-outbox-to-the-companion). *Not taken*: opt-in per message;
asking every time.

### D8. Code in this repository

The companion is a `companion/` crate in this Cargo workspace, and its images are built by the existing
"Release" workflow, with the same attestations as the apps. One engine version, one CI, one release
chain. *Not taken*: a separate repository depending on `piuma-core` by tag (version skew).

### D9. First webmail release: read, search, organise, compose and reply

The first webmail release reads, searches, organises (flags, move, archive, delete, labels), composes
and replies (and forwards). Vault, rules editing, calendars and contacts on the web come later. *Not taken*: read and search only; full parity with the native app.
