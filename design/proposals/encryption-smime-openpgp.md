# Signing and encryption (S/MIME and OpenPGP): technical plan

Companion to [encryption-smime-openpgp.html](encryption-smime-openpgp.html) (boards E1 to E10).
**Approved by Matteo on December 7, 2026** (decisions at the end); nothing is built yet, and the
boards stay *Mockup only* until the app PRs.

## Goal and limits

- Read signed and encrypted mail in both systems people actually meet: **S/MIME** (companies,
  public administration, PEC providers, certificates from a CA) and **OpenPGP** (PGP/MIME,
  Autocrypt apps such as Thunderbird, Delta Chat, K-9/Thunderbird for Android, Proton's exports).
- Write signed and encrypted mail with one key per account and kind, chosen per account.
- No servers of ours: keys come from mail, from files, or (only when the person asks) from the
  recipient's provider or a public directory.
- Encryption must never make Piuma leak more than it does today: no remote content in decrypted mail,
  no decryption in the background, no lookups that reveal recipients without consent.
- Out of scope for now: smart cards and hardware tokens (OpenPGP card, PIV, PKCS #11), LDAP
  directories, S/MIME certificate enrolment (ACME for S/MIME, CA portals), encrypting the local
  database as a whole, Autocrypt group/"chat" semantics beyond Gossip headers, Web of Trust
  calculations.

## 1. Libraries

The license rule (`deny.toml`, `LICENSE-APPSTORE.md`): every crate that ships must be permissive or
MPL-2.0, so the app store permission can apply to the whole program. `openssl`, `openssl-sys` and
`native-tls` are banned; TLS and the PEC signature check already use **aws-lc-rs**.

### OpenPGP

| | rPGP (`pgp`) | Sequoia (`sequoia-openpgp`) |
| --- | --- | --- |
| License | MIT OR Apache-2.0: allowed | LGPL-2.0-or-later: **not in the allow list**, and a third-party copyleft crate can't take the app store permission (the same reason `deny.toml` keeps third-party GPL crates out). LGPL also asks that users can relink the program, which store distribution makes hard. |
| Crypto | Pure Rust (RustCrypto: `ed25519-dalek`, `x25519-dalek`, `rsa`, `aes`, `sha2`, …), many already in our tree | Nettle by default (C, LGPL/GPL); a RustCrypto backend exists but is marked experimental |
| Spec | RFC 4880 and RFC 9580 (v6 keys, SEIPDv2/AEAD) in recent releases; confirm the exact version in the spike | RFC 4880 and RFC 9580 |
| Used by | Delta Chat (in production on millions of devices, with Autocrypt), independently audited (Include Security, 2019) | Thunderbird's experimental backend, `sq` |
| What we write ourselves | Certificate store, TOFU, Autocrypt peer state, WKD | Same: Sequoia's cert-d and policy layers would still need adapting |

**Chosen: rPGP** (decision 1). Sequoia is the more complete library, but its license rules it out unless
the project changes its policy.

What adding `pgp` does to `cargo deny` (all handled in PR 1, which is the first PR that adds it):

- **`rsa` and RUSTSEC-2023-0071** (Marvin: timing of RSA *decryption*). rPGP depends on `rsa`, so the
  advisory fails `cargo deny check` from PR 1 on. PR 1 only *verifies* signatures (no secret keys, no
  decryption), so it adds the advisory to `deny.toml` with the reason "rsa through pgp, used only
  to verify signatures; RSA decryption goes through aws-lc-rs". PR 2 keeps that reason true: new
  keys made in Piuma are Ed25519/X25519 (no RSA decryption at all), and for imported RSA keys the
  session key is decrypted with aws-lc-rs (constant time, PKCS #1 v1.5 decryption; the exact type is
  confirmed in the spike) through rPGP's session-key hook, never through `rsa`. If that hook can't be
  used, PR 2 refuses RSA decryption keys rather than weakening the reason.
- **bzip2.** rPGP's default features read BZip2-compressed packets through `libbz2-rs-sys`, whose
  `bzip2-1.0.6` license is not in the allow list. `pgp` is used with `default-features = false`
  and without the `bzip2` feature: BZip2 packets (rare; GnuPG and Thunderbird write ZLIB/ZIP or
  nothing) are refused with "compressed in a way Piuma can't read". No license is added.
- **curve25519-dalek 4.x.** If `pgp` pulls the 4.x line that `spake2` already pulls, the existing
  RUSTSEC-2026-0620 entry's reason is updated to name both (built on stable, no AVX-512 backend).

### S/MIME

| Need | Recommended | Notes |
| --- | --- | --- |
| Parse and build CMS (SignedData, EnvelopedData, AuthEnvelopedData) | RustCrypto **`cms`** + `der` + `x509-cert` + `spki` (Apache-2.0 OR MIT) | Has builders for SignedData and EnvelopedData. Alternative: grow today's hand-written `core/src/smime.rs` (DER-only, PEC receipts). Recommendation: move `smime.rs` onto `cms` in PR 1 and keep its tests, so there is one CMS parser. **BER**: `der` (and so `cms` and `pkcs12`) rejects indefinite lengths and constructed OCTET STRINGs, which Outlook, Apple Mail, many gateways and old `.p12` files write. PR 1 adds a small, bounded **BER-to-DER normalizer** (`core/src/ber.rs`: depth 32, output never larger than the input plus a fixed margin, total size under the message cap, fuzzed) that runs before `cms`/`pkcs12`. A signature over BER content is verified over the bytes as sent (eContent is hashed as its octets, not re-encoded). |
| Signature and key arithmetic | **aws-lc-rs** (already shipped) | RSA PKCS #1 v1.5 and PSS, ECDSA P-256/P-384, RSA-OAEP decryption, ECDH. RSA PKCS #1 v1.5 *decryption* (still what most S/MIME mail uses for key transport) must be confirmed in the aws-lc-rs API during the spike; never via the `rsa` crate (Marvin). |
| Content encryption | `aes` + `cbc` (read: AES-CBC, legacy 3DES read-only), `aes-gcm` (AuthEnvelopedData, RFC 5083/5084) | Write AES-256-GCM AuthEnvelopedData when every recipient's certificate advertises it (S/MIME Capabilities), else AES-256-CBC (RFC 8551 still requires CBC support). |
| Certificate chains | `rustls-webpki` (already shipped, 0.103) with the `emailProtection` EKU, plus our own checks | If webpki's custom-EKU path doesn't fit, `smime.rs` (which today walks PEC chains) grows the missing checks. Either way the chain check covers what `smime.rs` lacks today: EKU on intermediates (if present, it must allow `emailProtection` or `anyExtendedKeyUsage`), NameConstraints (rfc822Name and directoryName), pathLenConstraint and basicConstraints. Leaf rules: a signing certificate needs KeyUsage `digitalSignature` or `contentCommitment` (when KeyUsage is present); an encryption certificate needs `keyEncipherment` (RSA) or `keyAgreement` (ECDH). The address is matched against rfc822Name SANs; the Subject DN `emailAddress` counts only when the certificate has no SAN at all (RFC 8550). |
| Trust anchors | Mozilla's roots with the **email** trust bit (CCADB), built in; plus certificates the person marks trusted | `webpki-roots` carries only the TLS (websites) bit, so it is not reused. A generator, `tools/gen_email_roots.py` (like `tools/gen_pec_trust.py`), reads Mozilla's CCADB email list (`certdata.txt`, MPL-2.0) and writes `core/src/email_roots.rs`; `THIRD_PARTY.md` credits it under MPL-2.0 (already in the allow list). Refreshed with each release from a pinned CCADB revision, the diff reviewed in the PR. The system stores mix TLS and email trust inconsistently across platforms (decision 10: built-in roots plus marked certificates). |
| PKCS #12 import | RustCrypto `pkcs12` + `pbkdf2`/`des`/`rc2` for legacy files | Through the BER normalizer above (legacy `.p12` files are BER). Maturity to check in the spike; a small hand-written PFX reader on top of `der` is the fallback. Only import: we export new `.p12` with AES-256-CBC + PBKDF2. |

New crates must each pass `cargo deny check` and `tools/gen_rust_licenses.py`; none needs a new
license in the allow list (bzip2 is left out, above).

## 2. MIME structures

| Structure | Read | Write |
| --- | --- | --- |
| `multipart/signed; protocol="application/pkcs7-signature"` (RFC 8551) | yes | yes (default when signing with S/MIME: readable by clients without S/MIME) |
| `application/pkcs7-mime; smime-type=signed-data` (opaque signed) | yes | no |
| `application/pkcs7-mime; smime-type=enveloped-data` / `authEnveloped-data` | yes | yes (signed-then-encrypted: the signature inside) |
| `multipart/signed; protocol="application/pgp-signature"` (RFC 3156) | yes | yes |
| `multipart/encrypted; protocol="application/pgp-encrypted"` (RFC 3156) | yes | yes (sign-then-encrypt in one OpenPGP message) |
| Inline PGP (`BEGIN PGP MESSAGE`, `BEGIN PGP SIGNED MESSAGE`) | yes, read-only, only the armored block is protected (E1, E2 state 3) | never |
| `application/pgp-keys` attachments, `Autocrypt:` and `Autocrypt-Gossip:` headers | yes (E5) | yes (Autocrypt header; Gossip in encrypted mail to several people) |
| PEC `smime.p7m` envelopes | unchanged (`pec.rs`) | n/a |

Engine details:

- **Detection at sync.** Today sync parses every body (`parse_body` in `imap.rs` and `jmap.rs`) and
  `set_full_body` writes it to `message_body` (indexed by the FTS5 trigger), `inline_image`, the
  preview, `message_asks` and `found_dates`. Before `set_full_body`, the engine looks at the root:
  - an **encrypted** root (`application/pkcs7-mime` enveloped/authEnveloped, `multipart/encrypted`
    with `application/pgp-encrypted`, or an inline `BEGIN PGP MESSAGE` body) stores no body at all:
    preview "Encrypted message", no `message_body` row, no inline images, no asks or dates, no
    attachment rows for parts inside or beside the ciphertext; only a `crypto_result` row
    (`encrypted = 'pending'`) for the list's lock icon (E9). Unprotected parts beside it are never
    indexed either, since they are the attacker's channel;
  - a **signed** root (`multipart/signed`, opaque `signed-data`) is indexed as today (it is plain
    text), and verified when opened.
- **Raw bytes.** The engine does **not** keep raw MIME today: `.eml` export, View source and Forward as
  attachment fetch it again from the server (`raw_message` in `app/rust/src/api/reply.rs`). Signed and
  encrypted mail needs the exact bytes, so PR 1 adds a **raw cache for crypto mail only**:
  `message_raw (account, mailbox, uid, raw BLOB)`, foreign key to `message` with `ON DELETE CASCADE`,
  filled at sync for messages detected above (each up to 16 MiB; larger ones are fetched again when
  opened, like `.eml` export) and capped at 512 MiB per device, oldest-opened first out. It holds
  ciphertext or signed plain text, never decrypted text, so it doesn't conflict with E9. Opening a
  crypto message offline without a cached copy says "Not downloaded yet" as for any body.
- **Byte ranges.** Verification hashes the signed part exactly as sent (CRLF, transfer encoding),
  never a re-serialised copy: the range comes from the raw bytes, by boundary, with the rule
  `pec.rs` already uses in `detached()` (the CRLF before the closing boundary belongs to the
  boundary, RFC 1847/2046), generalised and shared. `mail-parser`'s offsets are only a cross-check.
- **Nesting.** Decrypt, then parse the inner MIME again with the same limits as any mail
  (`guard.rs`): at most 3 cryptographic layers, a dedicated cap `DECRYPTED_MAX = 64 MiB` for
  decrypted content (`guard::MESSAGE_MAX` is 160 MiB and `eml::EML_MAX` 50 MiB; neither fits), and no
  decompression bombs (OpenPGP compressed packets capped at 10x and `DECRYPTED_MAX`).
- **One protected root.** Only the outermost cryptographic part that covers the whole body counts as
  "the message is encrypted/signed". Anything outside it is "unprotected parts" (E2 state 3),
  shown separately, as plain text, never merged into the protected view. A `multipart/signed` nested
  inside `multipart/mixed`, `message/rfc822` or any other container is never promoted to the
  message's signature (it is at most an attachment's signature, shown on that attachment).
- **Where a signature counts on encrypted mail.** "Signed by" on an encrypted message comes only from
  a signature *inside* the encryption (S/MIME signed-then-enveloped, OpenPGP sign-then-encrypt in one
  message, or a `multipart/signed` that is the decrypted root). A signature *over* the ciphertext
  (encrypted-then-signed) proves nothing about the content's author and is shown as "Signed" on the
  envelope only, never as the signer of the decrypted text.
- **Senders.** A message with more than one `From` header, or a `From` with more than one address,
  never gets a green pill. With header protection, the signer is checked against the single inner
  (protected) `From`; if it differs from the outer `From`, the reader shows the inner one and the
  details say the outer one differed (E1 state 3b wording). The protected inner `To`/`Cc` are shown
  in the details, so a signed message forwarded to someone else as if new (surreptitious forwarding)
  shows who it was really written to.
- **Several signers.** Every signature on the protected root is checked. Green only if every one is
  valid and names `From`; one valid signature never hides an invalid or mismatching one (the pill
  takes the worst state; details list each signer).
- **Header protection (RFC 9788).** On write, with Encrypt on: the inner message carries the real
  Subject, From, To, Cc, Date, Message-ID, References; the outer Subject is `...`; `hp="cipher"` on
  the inner part. On read, protected inner headers win over outer ones for display only; outer
  headers still drive threading until the message is opened (so the list never needs the
  plaintext, E9). Signed-only mail gets `hp="clear"` inner headers so tampering with the outer
  Subject is detected (shown as E1 state 3 for the subject).
- **Sent copy and drafts.** Encrypted to the recipients and to the sender's own key, so Sent and
  Drafts on the server stay readable on every device that has the key.
- **Nothing in plain text on the device while it waits.** Today `queue_draft`
  (`app/rust/src/api/engine.rs`) writes the `Draft` and the built message into `outbox` (subject,
  body, lists), `outbox_file` and `outbox_image` (attachments), and drafts saved offline into
  `draft_waiting.raw`. For a message with Encrypt on, those rows hold only the **encrypted** message
  (`raw`, encrypted to the recipients and the sender) and the envelope (`mail_from`, `recipients`,
  which the server sees anyway); `subject` is `...`, `body` empty, and no `outbox_file`/`outbox_image`
  rows are written (the attachments are inside `raw`). Undo, "Edit" from the outbox and reopening an
  offline draft decrypt `raw` with the sender's own key, in memory, into the compose screen. A
  draft with Encrypt on is encrypted before it is saved anywhere, `draft_waiting` included.
- **Bcc** (E4, decision 8). One message for To and Cc, plus one message per Bcc recipient encrypted
  to that recipient and the sender only. **This is new work**: today `smtp::Ready` is one message
  sent to every recipient (Bcc included in the envelope), and every sent message is filed in Sent
  (`outbox::deliver`, and JMAP moves the submitted email to Sent). The plan:
  - the outbox gets a `batch` column: the To/Cc copy and each Bcc copy are separate `outbox` rows
    with the same `batch`; Undo, Cancel, Send later, retries and the companion handoff act on the
    batch as a whole (all or none);
  - a `file_in_sent` flag per row: only the To/Cc copy is filed in Sent. On JMAP, Bcc copies are
    submitted with `onSuccessDestroyEmail`, so they don't stay in Sent. Gmail's SMTP files every
    message it sends by itself; Piuma can't prevent that, so on Gmail each Bcc copy also appears in
    Sent (each one readable, being encrypted to the sender too); written in the E4 help text, not
    hidden;
  - each copy gets its own `Message-ID`; none of the copies carries a `Bcc` header, outer or in the
    protected inner headers (RFC 9788), and the To/Cc copy's encryption recipients never include a
    Bcc key.
  - With only To/Cc recipients nothing changes: one row, filed as today.
- **Date and redating.** `outbox::send_one_beating` redates a message just before sending
  (`smtp::redate`). On signed or encrypted mail it may only rewrite the **outer** `Date`: the
  protected inner `Date` is written when the message is built (the Send later time when one is set,
  else the queue time), and the signed part is never touched. The reader shows the inner `Date`;
  a difference of up to the Undo window or the Send later delay is expected and not flagged. Signing
  again at send time is not possible in general (the companion handoff carries no secret key).

## 3. Key storage on the device

Constraints: credentials live in the system keychain (`keyring` crate on desktop, Android Keystore
through the app), never in the database. Secret keys are bigger than passwords: Windows Credential
Manager caps a credential blob at 2,560 bytes, which an RSA-4096 key with its certificate chain
exceeds.

**Chosen (decision 9, option A): wrap key in the keychain, sealed blobs in the database.**

- One random 256-bit *key-wrapping key* per device, kept with `credentials::save_key`/`load_key`
  under the kebab-case name `keys-wrap` (like `app-lock` and `space-device`).
- **Android.** `credentials::save_key` only holds the value in memory there; the app keeps it in the
  Android Keystore and hands it over at start, exactly as `sync_identity` does for the space secret
  (`app/rust/src/api/sync.rs`): made once by the engine, returned to the app to store, handed back
  before the engine opens keys. It is **never** handed to the background service
  (`background.rs`), which has no use for it (no background decryption), and "remove Piuma's data"
  deletes the Keystore entry.
- Each secret key (OpenPGP transferable secret key, or PKCS #8 + certificate chain) is stored in a
  new table, sealed with XChaCha20-Poly1305 (already in the engine for the sync space).
- **Sealed blob format:** `version (1) || flags (1) || argon2 m, t, p (12) || salt (16) || nonce (24)
  || ciphertext`. The sealing key is HKDF-SHA256 over the wrapping key alone, or over the wrapping key
  and the Argon2id key when the key has a passphrase (so neither alone opens it). The associated data
  binds `version, account, kind, fingerprint, passphrase flag`, so a blob can't be moved to another
  row or have its passphrase flag cleared.
- Optional passphrase per key (E7): Argon2id with at least the app lock's parameters and the same
  bounds check on read (`core/src/app_lock.rs`: minimum 19 MiB, 2 passes, 1 lane; refuses absurd
  values). Unlocked keys stay in memory (`zeroize` on drop) until the app quits, the app lock locks,
  or the key is removed, revoked or its passphrase changed, which all wipe it.
- **Removal leaves nothing behind.** The database runs in WAL mode (`store.rs`), so a deleted row
  survives in `-wal`, free pages and `piuma.db.before-update` (the copy made before an update,
  `engine.rs`). The keys migration turns on `PRAGMA secure_delete = ON`; removing a key overwrites
  `sealed` with a `zeroblob` of the same length, deletes the row, then runs
  `wal_checkpoint(TRUNCATE)`. `piuma.db.before-update` (kept for a failed update) can still hold a
  removed key's sealed row until the next update replaces the copy; it stays sealed under `keys-wrap`,
  an accepted residual risk (section 8). "Remove Piuma's data" deletes the copy and the wrapping
  key together.
- Removing the wrapping key makes every blob unreadable (used by "remove Piuma's data").
- Not chosen: option B (each key whole in the keychain) works on macOS, Linux and Android but not
  on Windows for large keys; option C (passphrase every time) remains possible through the optional
  passphrase above, never as the default.

New tables (one migration):

```sql
CREATE TABLE crypto_secret_key (
  id INTEGER PRIMARY KEY,
  account INTEGER NOT NULL REFERENCES account(id) ON DELETE CASCADE,
  kind TEXT NOT NULL,              -- 'openpgp' | 'smime'
  fingerprint TEXT NOT NULL,       -- OpenPGP v4/v6 fingerprint, or SHA-256 of the certificate
  addresses TEXT NOT NULL,         -- JSON list of e-mail addresses in the key or certificate
  created INTEGER, expires INTEGER, revoked INTEGER,
  is_default INTEGER NOT NULL DEFAULT 0,
  passphrase INTEGER NOT NULL DEFAULT 0,
  sealed BLOB NOT NULL,            -- versioned header + XChaCha20-Poly1305 (format above)
  backed_up INTEGER,               -- unix seconds of the last backup Piuma saved
  UNIQUE (account, kind, fingerprint)
);
CREATE UNIQUE INDEX crypto_secret_key_default
  ON crypto_secret_key(account, kind) WHERE is_default = 1;

CREATE TABLE crypto_peer_key (     -- other people's public keys and certificates
  address TEXT NOT NULL,           -- lowercased, IDNA
  kind TEXT NOT NULL,
  fingerprint TEXT NOT NULL,
  public BLOB NOT NULL,            -- the key or certificate as received
  source TEXT NOT NULL,            -- 'signed_mail' | 'autocrypt' | 'wkd' | 'keyserver' | 'file'
  first_seen INTEGER NOT NULL, last_seen INTEGER NOT NULL,
  state TEXT NOT NULL,             -- 'current' | 'previous' | 'offered' | 'forgotten'
  checked INTEGER NOT NULL DEFAULT 0,   -- OpenPGP: fingerprint compared by the person
  trusted INTEGER NOT NULL DEFAULT 0,   -- S/MIME: this leaf certificate marked trusted (E1 2b),
                                        -- for this address and fingerprint only
  prefer_encrypt TEXT,             -- Autocrypt 'mutual' | 'nopreference'
  autocrypt_ts INTEGER,            -- Autocrypt peer-state timestamps
  PRIMARY KEY (address, kind, fingerprint)
) WITHOUT ROWID;

CREATE TABLE crypto_gossip_key (   -- keys learned from Autocrypt-Gossip, kept apart (section 5)
  address TEXT NOT NULL, fingerprint TEXT NOT NULL,
  public BLOB NOT NULL, seen INTEGER NOT NULL,
  PRIMARY KEY (address, fingerprint)
) WITHOUT ROWID;

CREATE TABLE crypto_result (       -- what was found when a message was first checked
  account INTEGER NOT NULL, mailbox TEXT NOT NULL, uid INTEGER NOT NULL,
  signed TEXT, encrypted TEXT,     -- states of E1 and E2
  signer TEXT, signer_fpr TEXT,
  checked_at INTEGER NOT NULL,     -- local time of the first check
  reference_at INTEGER NOT NULL,   -- time validity was judged at (section 4)
  PRIMARY KEY (account, mailbox, uid),
  FOREIGN KEY (account, mailbox, uid) REFERENCES message(account, mailbox, uid) ON DELETE CASCADE
) WITHOUT ROWID;
```

`crypto_result` holds no plaintext: only states and fingerprints (the list's lock icon, E9). Its
`mailbox` is the folder name, like `message`, and it goes with the message (`clear_mailbox` after a
UIDVALIDITY change relies on the cascade, so a reused UID never inherits an old pill). It is a cache,
not a verdict: when a message is opened, its kept result is re-checked against the signer's current
row in `crypto_peer_key` (revoked, forgotten, replaced, checked or trusted since), and any change of
a peer key's state clears the results that name its fingerprint. A key revoked since shows E1 state 3
("the key was withdrawn"), as the approved E1 rules say.

## 4. Trust model

- **OpenPGP: TOFU per address.** The first key seen for an address from signed mail or Autocrypt
  becomes `current` (Gossip never does: section 5). A different one later: from a *valid
  signature* it raises E1 state 4 and is kept as `offered` until the person accepts it; from Autocrypt with a newer timestamp it
  follows Autocrypt's rules for encryption choice but still shows E1 state 4 on the next signed
  message. A key the person `checked` (fingerprint or QR, E5) is never replaced without a warning.
  Lookups (WKD, keyserver) only ever *offer*.
- **S/MIME: CA chain plus continuity.** Valid means: the chain reaches a trusted anchor, the leaf
  has `emailProtection` (or no EKU), the key usages and the address rules of section 1, and every
  certificate was valid at the reference time below. A new certificate from the same issuer for the
  same address is a quiet renewal; a different issuer raises E1 state 4. Untrusted issuer: E1 state
  2b, never green; the person can mark *that leaf certificate* trusted (`trusted`, scoped to the
  address and fingerprint; a renewal from the same untrusted issuer asks again). This is separate
  from OpenPGP's `checked`.
- **Which time validity is judged at.** The signature's own time (CMS `signingTime`, the OpenPGP
  signature creation time) is chosen by the signer, so it is never used to *accept* a key that is
  expired now; it can only make a signature invalid (a time more than a day after the reference
  time, or before the key's creation). The **reference time** is the earlier of the server's arrival
  time (`message.received_at`, from IMAP `INTERNALDATE` or JMAP `receivedAt`) and the first local
  check (`checked_at`). Mail checked when it arrives is therefore judged at "now", as
  `smime.rs` already does for PEC (valid now and at signing). Older mail opened later (a new device,
  an old folder) is judged at its arrival time, so "a key that expired after it signed still
  verifies (state 1)", as the approved E1 rules say, without trusting the signer's clock. A key not
  valid at the reference time gives E1 state 3 ("the key had expired when this email arrived");
  no new state is added. Residual: a hostile mail server can backdate `INTERNALDATE`, which only
  helps someone who also holds an expired key (section 8).
- **Signer vs From.** Green only if the signing key or certificate names the `From` address, the
  message has a single `From` with a single address, and (with header protection) the signer matches
  the protected inner `From` (E1 state 3b otherwise; section 2 for the details).
- **Revocation.** OpenPGP revocation signatures are honoured from any source. S/MIME OCSP/CRL is not
  fetched (decision 11): it would tell the CA, at the moment of reading, who wrote to you. The
  certificate's expiry is shown instead.
- **Never weaker than today.** DKIM/DMARC, impostor and sender warnings keep running on the outer
  message; an encrypted-but-unsigned email gets no extra trust.

## 5. Autocrypt and key discovery

- **Autocrypt Level 1.** Outgoing: `Autocrypt: addr=…; prefer-encrypt=mutual; keydata=…` when
  the account's "Share my key" is on (E6), with a minimal public key (primary + encryption subkey +
  one user ID). Incoming: peer state per address, updated only from mail whose `From` matches
  `addr=`, that isn't a mailing list (`List-Id`) or an automated sender, and whose sender check
  didn't fail DMARC (`sender_check.dmarc_failed`: an `Autocrypt:` header in such mail is ignored).
  "Encrypt when possible" uses the peer state; `prefer-encrypt=mutual` on both sides turns Encrypt on
  by default.
- **Autocrypt-Gossip** is a weaker source and is kept apart (`crypto_gossip_key`):
  - accepted only from the protected inner headers of a message that is both encrypted and validly
    signed (E1 state 1), and only for an `addr=` that is in that message's protected `To` or `Cc`;
  - never becomes `current`, never turns Encrypt on by itself (it can only fill in a key for a
    recipient who has none, when the person turns Encrypt on), and never raises E1 state 4 against a
    key later seen directly (signed mail or the person's own `Autocrypt:` header), which always wins.
- **Imported and looked-up keys** (files, WKD, keys.openpgp.org) are kept only if they contain a
  valid, non-revoked, non-expired key with an encryption-capable subkey and a self-signed User ID
  whose address is the one asked for (or, for files, a listed address); anything else in the key
  (other User IDs, photo IDs, third-party certifications) is dropped on import.
- **Autocrypt Setup Message.** Read (import a key sent from another Autocrypt app, with its
  36-digit code). Our backups use the same format (E7), so they import in other apps.
- **WKD** (`openpgpkey.<domain>` and direct method): only on tap by default (E5, decision 6), https
  only, no redirects to another domain, through the system proxy, no cookies, a generic user agent,
  never from background tasks. The domain asked is the one that will receive the email anyway, but
  the lookup happens before sending (it reveals intent and timing) and goes through the DNS
  resolver.
- **keys.openpgp.org (VKS API)**: off unless tapped; email-verified identities only; the result is
  checked like a WKD result.
- **S/MIME** has no lookup: certificates come from signed mail (they ride in every signature) and
  files.

## 6. Search, previews, notifications, watch, Vault (E9)

Chosen (decision 7, option A): **no decrypted text is ever written to the database.**

- The list preview is "Encrypted message"; the subject is the outer one (`...` with header
  protection). Sync never stores the body of encrypted mail (section 2, "Detection at sync").
- FTS indexes the outer headers only; `search.rs` gains `is:encrypted` and `is:signed` (local
  only), from `crypto_result`.
- **Reading never writes.** Today `message_readable` (`app/rust/src/api/engine.rs`) loads the body
  with `full_body`, which on a miss fetches it and calls `set_full_body` (`message_body` and its FTS
  trigger, `inline_image`, the preview, `message_asks`, `found_dates`); `attachment_thumb` keeps
  thumbnails. For encrypted mail the engine takes a separate, **memory-only** path: raw ciphertext
  (from `message_raw` or fetched) → decrypt → parse → the reader's `Readable`, with no call to
  `set_full_body`, no thumbnail written, no `inline_image` row; `cid:` images are resolved only from
  the decrypted inner MIME tree, never from parts outside the protected root. Attachments are
  decrypted again when opened or saved, into the system's share/save flow only.
- **Remote content is stripped in Rust, not in the UI.** Today the reader loads remote images when
  `_loadOnce || r.trusted || !r.blockImages` (`app/lib/inbox/reader.dart`), so a trusted sender or the
  images setting would fetch them. For decrypted content `core/src/reading.rs` drops every remote
  `http(s)` image, CSS URL and preload, and the returned `Readable` has `remote_images = 0`,
  `trusted = false` and the original layout off, whatever the settings and the sender's trust; the
  Dart rule above can then never fire.
- **Every other entry point refuses.** `message_original` (the original-layout web view's HTML)
  returns an error for encrypted mail at the Rust boundary; `watch::text` (`app/rust/src/watch.rs`,
  which calls `message_readable` for Wear OS) returns "Open on phone" for encrypted mail without
  decrypting; `notify.rs` and Android's background service never call the decryptor. Notices read
  "Encrypted message" and carry no Reply action.
- The Vault scanner (`vault.rs`), "In brief", translation and on-device AI skip encrypted mail; the
  open reader can still run translation or "In brief" on request, in memory.
- In-app reports never attach encrypted mail, keys or decrypted text.
- **Replies.** The quote in a reply comes only from the protected root as shown: unprotected sibling
  parts are never quoted, and a message refused for missing integrity (section 8) can't be replied
  to with a quote. Replying to S/MIME CBC mail that is not signed (no integrity) quotes as usual, as
  in the approved E4; see the question in section 8 (reply oracle).
- Option B (a per-device switch that indexes decrypted text like any mail) is not chosen, and no PR
  builds it.

## 7. The sync space and other devices (E10)

Chosen (decision 5, option A):

- Sync (space tables, merged like other settings): `crypto_peer_key` rows (public data and
  decisions), the account switches of E6, the Finding keys settings. The PR that adds them bumps
  `space_merge::SCHEMA`.
- **Keeping the space small.** Space notes are capped at 16 MiB each and 64 MiB in all
  (`SPACE_NOTE_MAX`, `SPACE_NOTES_BUDGET` in `imap.rs` and `jmap.rs`), and keys come from mail anyone
  can send. So: keys are stripped on import (section 5), a synced key is at most 64 KiB (larger ones
  stay on the device that saw them), and only keys of people the person dealt with are synced
  (`checked`, `trusted`, written to, or in the address book), at most 2,000 rows, least recently seen
  first out. Gossip keys never sync.
- **A checked key is never overwritten by a merge.** If the space brings a different `current` key
  for an address this device has `checked` or `trusted`, it arrives as `offered` and shows E1 state 4
  on the next signed message, whichever device (the companion included) wrote it.
- Never sync: secret keys, passphrases, the wrapping key, decrypted text. This matches OAuth refresh
  tokens, which never travel through the space, and keeps the space's recovery phrase from becoming
  a key to all encrypted mail.
- **Copy to another device**: a one-off transfer between two linked devices, the code shown on both
  screens (decision 5). A 6-digit code compared over a channel the mail server controls is only safe
  with a commitment; without one, a hostile server (or a hostile member of the space) could try about
  a thousand ephemeral keys per side until the codes match. Device linking is different (both sides
  run SPAKE2 on a code the person *types*, `core/src/space.rs`) and is not reused here, since E10
  shows the code on both screens. The transfer is a commit-then-reveal exchange (as in Bluetooth
  numeric comparison):
  1. the receiving device R makes a fresh X25519 key pair and a 32-byte nonce, and posts a note with
     `commit = SHA-256(pk_R || n_R)`;
  2. the sending device S answers with its fresh X25519 public key `pk_S` and nonce `n_S`;
  3. R then reveals `pk_R` and `n_R`; S checks them against `commit`;
  4. both show `SAS = 6 digits of SHA-256("piuma key copy" || id_S || id_R || pk_S || pk_R || n_S ||
     n_R || fingerprint of the key copied)`; the person confirms on both;
  5. S seals the secret key (its sealed-blob plaintext, not the blob) with XChaCha20-Poly1305 under
     HKDF of the X25519 shared secret and the transcript hash, posts it once; R imports it and deletes
     every note of the exchange.
  Every note is signed with the sending device's space signing key (`space::sign`) and checked
  against the current membership (`space_trust`), so only linked devices can take part, and the
  commitment leaves a hostile member a single one-in-a-million guess. Ephemeral keys and the shared
  secret are zeroized after use. The device names on both screens come from the local **device
  directory** (first-seen names, `docs/design/companion.md`), never from `Content.devices`, which any
  member can rewrite. A device of kind `companion` is never offered as a target (decision 5: secret
  keys stay on the person's devices; see the question at the end). The sender asks for device unlock
  first. A note older than 5 minutes is ignored and deleted.
- `crypto_secret_key` rows can say which linked devices hold a key (fingerprint only, synced), so
  E2's "on Alex's laptop" hint is possible without moving the key.
- **The companion** (`docs/design/companion.md`, a full space member) holds no secret keys and never
  decrypts: its webmail shows encrypted mail as "Encrypted message" (to open on a device), offers no
  "copy a key here", and keeps no decrypted text. Scheduled encrypted or signed mail is handed to it
  already built (the companion design already hands messages with S/MIME and PEC options applied on
  the device): it redates only the outer `Date` (section 2) and sends the batch of Bcc copies as one.
  What a compromised companion can do as a member (write peer keys, rename devices) is bounded by
  the two rules above: checked keys only become `offered`, and names come from the device
  directory.

## 8. Threat-model additions

To add to `docs/threat-model.md` in PR 1 (the first PR that moves a trust boundary):

- **Assets:** "Signing and encryption secret keys: each device's database, sealed with a key in the
  keychain; backups the person saved. Whoever holds one can read past encrypted mail and sign as the
  person." "Recipients' public keys and trust decisions: the database and the sync space; an
  attacker who swaps one can read future mail to that person."
- **Mail content → app (EFAIL and friends):**
  - Decrypted content is drawn only by the native reader; the original-layout web view is never
    given decrypted HTML; remote images, CSS URLs and links that load content are never fetched for
    encrypted mail, and "Load images" is not offered.
  - Only one protected root; unprotected parts are shown apart, as plain text, never concatenated
    with decrypted parts (defeats direct exfiltration).
  - OpenPGP: messages without integrity protection (SED, or SEIPDv1 without MDC) are refused, not
    shown; AEAD (SEIPDv2) preferred when writing to v6 keys. S/MIME CBC has no integrity: the rules
    above are what stops CBC gadgets; AuthEnvelopedData (GCM) when every recipient supports it.
  - No decryption oracle: no automatic read receipts, away replies, rules or Sieve actions depend on
    decrypted content; errors don't differ in timing in a way a sender can observe (no network
    activity follows a decryption).
  - Decrypted content never reaches the database, the FTS index, thumbnails, the watch or the
    original-layout view (section 6), and is never quoted from outside the protected root.
  - Signature spoofing: the signer must match the single `From` (the protected inner one with
    header protection); only signatures inside the encryption name the author of encrypted mail;
    nested `multipart/signed` is never promoted; one valid signature never masks an invalid one;
    inline-PGP and partially signed mail never get the green pill for the whole message; signed
    headers (RFC 9788) win over outer ones on display. Validity is judged at the reference time of
    section 4, never at the signer's claimed time.
  - Key poisoning: Autocrypt headers in mail that failed DMARC are ignored; Gossip is accepted only
    from signed and encrypted mail for its own recipients, kept apart and never replaces a direct
    key; looked-up keys must carry a self-signed User ID for the address.
  - Parsers of keys, certificates, CMS and OpenPGP packets are untrusted input with size, depth and
    compression limits, fuzzed.
- **Engine → key discovery (new boundary):** WKD and keys.openpgp.org learn the recipient address
  and when the person writes to it; only on tap by default, https only, no redirects off-domain, no
  identifying headers, never from the background. S/MIME revocation servers are not contacted by
  default for the same reason.
- **Device-sync space:** public keys and trust decisions travel signed by the devices like other
  settings, size-capped; a key the person checked is never replaced by a merge; secret keys never
  travel; the copy-a-key transfer is signed by both members, bound by a commit-then-reveal code to
  both devices and the key, sealed to one device, never to the companion, and leaves nothing in the
  space.
- **Device storage:** secret keys are sealed under `keys-wrap` (on Android in the Keystore, never in
  the background service); removal overwrites, deletes and checkpoints the WAL.
- **Notifications and the watch:** never show decrypted content, regardless of the app lock.
- **Accepted residual risks:** a person who imports an untrusted key and ignores E1 state 4;
  metadata (sender, recipients, date, size, outer subject when not protected) stays visible to
  servers; the database is not separately encrypted (which is why E9's option B, keeping
  decrypted text for search, was not chosen); a removed key's sealed row can survive in
  `piuma.db.before-update` until the next update; a hostile mail server that backdates arrival
  times helps someone holding an expired key; on Gmail each Bcc copy also appears in Sent; replying
  with a quote to unsigned S/MIME CBC mail can return text an attacker altered (EFAIL reply oracle),
  pending the maintainer's answer below.

## 9. Tests

- **Vectors and interop corpus** (committed fixtures, no network): messages signed and encrypted by
  Thunderbird (OpenPGP and S/MIME), GnuPG + Mutt, Outlook (S/MIME, BER and opaque signed), Apple
  Mail (S/MIME), Delta Chat (Autocrypt, Gossip, header protection), Proton exports. Fixtures for
  S/MIME made with OpenSSL *as a tool* (not a dependency) by a script in `tools/`, committed with
  the script.
- **RFC 9580 test vectors** (v6 keys, SEIPDv2), the **Autocrypt** examples, the **RFC 9788**
  examples, **RFC 4134** CMS examples.
- **EFAIL corpus:** direct exfiltration (unclosed `<img src="` in an unprotected part around an
  encrypted one), CBC and CFB gadget messages, SEIPDv1 without MDC: each must be shown as the
  protected part only or refused, and must not cause a single network request (a test transport
  that fails on any request), with the sender marked trusted and "Block images" off.
- **Hostile tests** in `core/src/hostile_tests.rs`: deep nesting, huge compressed packets, BER bombs,
  malformed PKCS #12, certificates with 10,000 SANs, signatures by `From`-mismatching keys, two
  `From` headers, inner/outer `From` mismatch, a valid and an invalid signer together, nested
  `multipart/signed` inside `multipart/mixed` and `message/rfc822`, a signature over ciphertext,
  backdated `signingTime` with an expired key, Gossip for an address outside To/Cc, Autocrypt in
  mail failing DMARC, a 1 MiB key with photo IDs.
- **Fuzzing** (`cargo fuzz`, CI weekly): CMS parser, PGP packet parser, Autocrypt header parser.
- **Trust state machine** unit tests: every transition of TOFU and S/MIME continuity, with time
  travel (expiry before/after signing).
- **Storage:** sealed blobs round trip, wrong wrap key fails closed, a blob moved to another row or
  with its passphrase flag cleared fails closed, Windows keychain entry stays under 2,560 bytes,
  removal leaves no secret in the database file or its `-wal` (scan the bytes of both).
- **No plaintext at rest:** after syncing, opening, replying to and queueing (Undo, Send later, Bcc)
  an encrypted message whose body holds a marker string, scan `piuma.db` and `-wal` for the marker:
  it must not appear (covers `message_body`/FTS, `inline_image`, thumbnails, `outbox`,
  `outbox_file`, `outbox_image`, `draft_waiting`).
- **Background guards:** a test that `notify`, `watch::text`, `message_original`, the Vault scanner
  and sync's `set_full_body` never reach the decryptor (the decryptor panics in those test builds),
  and that `message_original` and `watch::text` refuse encrypted mail.
- **Bcc and outbox:** a batch is undone, cancelled and handed over as a whole; only the To/Cc copy is
  filed; no copy carries `Bcc` or a Bcc recipient's key; redating leaves the signed part and inner
  `Date` untouched.
- **Key copy:** a wrong commitment, an unsigned or non-member note, a companion target and a
  stale note are all refused; the SAS changes with each of its inputs.
- **App:** golden screenshots of every E-board state, light and dark, phone and desktop
  (`app/test/goldens/`), widget tests for compose's Encrypt rules (mixed recipients, Bcc, reply).
- **Manual interop matrix** before release: Thunderbird, Outlook, Apple Mail, Delta Chat,
  K-9/Thunderbird for Android, Proton (import/export), both directions.

## 10. Pull requests

Each PR ships phone and desktop together (project rule), with goldens.

1. **Threat model + reading signatures.** `docs/threat-model.md` additions; BER normalizer and
   `cms`-based CMS parsing (PEC moves onto it); rPGP (`deny.toml`: RUSTSEC-2023-0071 with its reason,
   no bzip2, the curve25519 reason); email roots generator; `message_raw`; verify multipart/signed
   and opaque signed; `crypto_peer_key` (from signed mail), `crypto_result`; E1 in the reader. E1
   actions that ship in PR 1: the pill and its details sheet, *Compare* (mark the fingerprint
   checked), *It's their new key*, and marking an S/MIME certificate trusted (2b). Anything that
   needs a later PR (*Look for a key*, QR) is not shown until that PR. No secret keys yet.
2. **Secret keys and decryption.** Storage (`keys-wrap`, Android Keystore handoff, sealed blobs,
   secure delete), import `.p12`/`.pfx` and OpenPGP secret keys, E6 card (read-only parts), detection
   at sync, the memory-only reading path and the refusals of section 6, decrypt S/MIME and PGP/MIME,
   EFAIL rules, E2, E9 list and notification behaviour.
3. **Key management.** Make an OpenPGP key, backup/export, extend, revoke, remove (E6, E7, E8).
4. **Writing: sign.** multipart/signed for both kinds, account default "Sign every email".
5. **Writing: encrypt.** Compose rules (E3/E4: mixed recipients, Bcc copies as outbox batches,
   replies, drafts and Sent encrypted to self, nothing in plain text in the outbox), header
   protection RFC 9788, redating rule.
6. **Autocrypt.** Header out and in, peer state, Gossip, Setup Message import.
7. **Lookups.** Settings › Privacy & security › Finding keys, WKD and keys.openpgp.org on tap (E5).
8. **Devices.** Public keys and decisions in the sync space (size caps, `space_merge::SCHEMA` bump);
   copy a key between linked devices with the commit-then-reveal code (E10); companion behaviour.

PRs 1 and 2 are the security-critical ones: Antigravity review at high, plus a second read of the
EFAIL and storage parts.

## Decisions (2026-12-07)

Matteo approved the mockup and chose the recommended option every time:

1. **OpenPGP library**: **rPGP** (`pgp`, MIT OR Apache-2.0, pure Rust). Sequoia (LGPL, outside the
   `deny.toml` allow list) and "S/MIME only for now" are not chosen.
2. **Order of work**: **read both kinds first** (PRs 1-2: verify and decrypt, S/MIME and OpenPGP
   together), **then write** (key management in PR 3, signing and encrypting in PRs 4-5). OpenPGP-first and S/MIME-first are not chosen.
3. **Compose control** (E3/E4): **A**, two toggles next to Send; *Encrypt* turns itself on when every
   recipient has a key and the account says "Encrypt when possible", and always on replies to
   encrypted mail. B (one shield menu) is not chosen; it stays on E4, dimmed.
4. **Making keys in Piuma** (E7): **yes**, OpenPGP Ed25519/X25519 (v4; v6 later), expiring in 2 years,
   with the backup offered right after. Import stays available.
5. **Secret keys and other devices** (E10): **A**, secret keys stay on the device; copying one to
   another linked device happens only on purpose, confirmed with a code on both screens. B (keys in
   the sync space, dimmed on E10) and C (backup files only) are not chosen.
6. **Key lookups** (E5): **A**, recipients' keys are learned from mail automatically (signed mail,
   Autocrypt, Gossip); WKD and keys.openpgp.org are asked only when the person taps *Look for a key*.
7. **Search of encrypted mail** (E9): **A**, no decrypted text is stored; search finds encrypted
   mail by sender, date and outer subject. B (opt-in index, dimmed on E9) is not chosen, so there is
   no PR for it.
8. **Bcc while encrypting** (E4): **a separate encrypted copy for each Bcc recipient**, encrypted to
   that recipient and the sender only.
9. **Where secret keys are kept** (section 3): **A**, a wrapping key in the OS keychain, keys sealed
   in the database, optional passphrase per key.
10. **S/MIME trust anchors**: **Mozilla's roots trusted for email, built in, plus certificates the
    person marks trusted**. The system's store is not used.
11. **S/MIME revocation checks**: **no OCSP or CRL requests**; the certificate's expiry is shown and
    results are kept.
12. **Subject of encrypted mail**: **protected** (`...` outside, real subject inside, RFC 9788).

## Open questions after the first review (2026-12-08)

The review fixes above keep every decision and the approved boards. Three points touch them and
are left for Matteo; the plan follows the option marked *(recommended)* until he answers.

1. **The companion as a target of "Copy to another device".** Decision 5 keeps secret keys on the
   person's devices; the companion (a server, `docs/design/companion.md`) is technically a linked
   device. *(recommended)* Never offered as a target, and it never decrypts. Alternative: allowed
   on purpose, so its webmail can open encrypted mail (a new decision and a new threat-model entry).
2. **Quoting in replies to unsigned S/MIME CBC mail** (EFAIL reply oracle). The approved E4 quotes
   as usual. *(recommended)* Keep the quote as approved and accept the risk (section 8); a later
   change could leave the quote out by default for that case only, with a "Quote the original"
   button in compose, which would be a new state on E4.
3. **Wording for a key that had expired when the mail arrived.** Shown as E1 state 3 with the reason
   "the key had expired when this email arrived", like "the key was withdrawn"; no new state on E1.
   *(recommended)* Keep it in state 3. Alternative: a neutral state of its own (a new E1 board).
