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
the project changes its policy. RSA in rPGP goes through the `rsa` crate, which carries
RUSTSEC-2023-0071 (Marvin: timing of RSA *decryption*). Mitigation: new keys made in Piuma are
Ed25519/X25519 (no RSA decryption at all); for imported RSA keys, decrypt the session key with
aws-lc-rs (constant time) through rPGP's session-key hook, or accept the advisory with a reason in
`deny.toml` after the spike measures it. Decided in PR 2, not now.

### S/MIME

| Need | Recommended | Notes |
| --- | --- | --- |
| Parse and build CMS (SignedData, EnvelopedData, AuthEnvelopedData) | RustCrypto **`cms`** + `der` + `x509-cert` + `spki` (Apache-2.0 OR MIT) | Has builders for SignedData and EnvelopedData. Alternative: grow today's hand-written `core/src/smime.rs` (DER-only, PEC receipts). Recommendation: move `smime.rs` onto `cms` in PR 1 and keep its tests, so there is one CMS parser. BER (indefinite lengths) must be read: Outlook and many gateways send it. |
| Signature and key arithmetic | **aws-lc-rs** (already shipped) | RSA PKCS #1 v1.5 and PSS, ECDSA P-256/P-384, RSA-OAEP decryption, ECDH. RSA PKCS #1 v1.5 *decryption* (still what most S/MIME mail uses for key transport) must be confirmed in the aws-lc-rs API during the spike; never via the `rsa` crate (Marvin). |
| Content encryption | `aes` + `cbc` (read: AES-CBC, legacy 3DES read-only), `aes-gcm` (AuthEnvelopedData, RFC 5083/5084) | Write AES-256-GCM AuthEnvelopedData when every recipient's certificate advertises it (S/MIME Capabilities), else AES-256-CBC (RFC 8551 still requires CBC support). |
| Certificate chains | `rustls-webpki` (already shipped) with the `emailProtection` EKU, plus our own checks of the rfc822Name SAN | If webpki's custom-EKU path doesn't fit, `smime.rs` already walks chains for PEC. |
| Trust anchors | Mozilla's roots with the **email** trust bit (CCADB), built in like `webpki-roots` for TLS; plus certificates the person marks trusted | The system stores mix TLS and email trust inconsistently across platforms (decision 10: built-in roots plus marked certificates). |
| PKCS #12 import | RustCrypto `pkcs12` + `pbkdf2`/`des`/`rc2` for legacy files | Maturity to check in the spike; a small hand-written PFX reader on top of `der` is the fallback. Only import: we export new `.p12` with AES-256-CBC + PBKDF2. |

New crates must each pass `cargo deny check` and `tools/gen_rust_licenses.py`; none needs a new
license in the allow list.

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

- **Raw bytes.** A signature covers the signed part exactly as sent (CRLF, transfer encoding).
  The engine keeps the raw message body (as it does for `.eml` export); verification hashes the raw
  byte range of the part that `mail-parser` reports, never a re-serialised copy.
- **Nesting.** Decrypt, then parse the inner MIME again with the same limits as any mail
  (`guard.rs`): at most 3 cryptographic layers, a decrypted size cap (the 64 MiB message cap), and
  no decompression bombs (OpenPGP compressed packets capped at 10x and the size cap).
- **One protected root.** Only the outermost cryptographic part that covers the whole body counts as
  "the message is encrypted/signed". Anything outside it is "unprotected parts" (E2 state 3),
  shown separately, as plain text, never merged into the protected view.
- **Header protection (RFC 9788).** On write, with Encrypt on: the inner message carries the real
  Subject, From, To, Cc, Date, Message-ID, References; the outer Subject is `...`; `hp="cipher"` on
  the inner part. On read, protected inner headers win over outer ones for display only; outer
  headers still drive threading until the message is opened (so the list never needs the
  plaintext, E9). Signed-only mail gets `hp="clear"` inner headers so tampering with the outer
  Subject is detected (shown as E1 state 3 for the subject).
- **Sent copy and drafts.** Encrypted to the recipients and to the sender's own key, so Sent and
  Drafts on the server stay readable on every device that has the key.
- **Bcc** (E4, decision 8). One message for To and Cc, plus one message per Bcc recipient encrypted
  to that recipient and the sender only. The outbox already sends per-recipient envelopes; each Bcc
  copy gets its own `Message-ID` and is not filed again in Sent.

## 3. Key storage on the device

Constraints: credentials live in the system keychain (`keyring` crate on desktop, Android Keystore
through the app), never in the database. Secret keys are bigger than passwords: Windows Credential
Manager caps a credential blob at 2,560 bytes, which an RSA-4096 key with its certificate chain
exceeds.

**Chosen (decision 9, option A): wrap key in the keychain, sealed blobs in the database.**

- One random 256-bit *key-wrapping key* per device, in the keychain entry `piuma.keys.wrap`.
- Each secret key (OpenPGP transferable secret key, or PKCS #8 + certificate chain) is stored in a
  new table, sealed with XChaCha20-Poly1305 (already in the engine for the sync space) under the
  wrapping key, with the key id as associated data.
- Optional passphrase per key (E7): then the blob is sealed under an Argon2id key derived from the
  passphrase (same parameters as the app lock) and the wrapping key; unlocked keys stay in memory
  (`zeroize` on drop) until the app quits or the app lock locks.
- Removing a key overwrites and deletes its row; removing the wrapping key makes every blob
  unreadable (used by "remove Piuma's data").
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
  sealed BLOB NOT NULL,            -- XChaCha20-Poly1305(wrap key [, passphrase key], secret)
  backed_up INTEGER,               -- unix seconds of the last backup Piuma saved
  UNIQUE (account, kind, fingerprint)
);

CREATE TABLE crypto_peer_key (     -- other people's public keys and certificates
  address TEXT NOT NULL,           -- lowercased, IDNA
  kind TEXT NOT NULL,
  fingerprint TEXT NOT NULL,
  public BLOB NOT NULL,            -- the key or certificate as received
  source TEXT NOT NULL,            -- 'signed_mail' | 'autocrypt' | 'gossip' | 'wkd' | 'keyserver' | 'file'
  first_seen INTEGER NOT NULL, last_seen INTEGER NOT NULL,
  state TEXT NOT NULL,             -- 'current' | 'previous' | 'offered' | 'forgotten'
  checked INTEGER NOT NULL DEFAULT 0,   -- fingerprint compared by the person
  prefer_encrypt TEXT,             -- Autocrypt 'mutual' | 'nopreference'
  autocrypt_ts INTEGER,            -- Autocrypt peer-state timestamps
  PRIMARY KEY (address, kind, fingerprint)
) WITHOUT ROWID;

CREATE TABLE crypto_result (       -- what was found when a message was first checked
  account INTEGER NOT NULL, mailbox INTEGER NOT NULL, uid INTEGER NOT NULL,
  signed TEXT, encrypted TEXT,     -- states of E1 and E2
  signer TEXT, signer_fpr TEXT, checked_at INTEGER NOT NULL,
  PRIMARY KEY (account, mailbox, uid)
) WITHOUT ROWID;
```

`crypto_result` holds no plaintext: only states and fingerprints (the list's lock icon, E9).

## 4. Trust model

- **OpenPGP: TOFU per address.** The first key seen for an address from signed mail, Autocrypt or
  Gossip becomes `current`. A different one later: from a *valid signature* it raises E1 state 4
  and is kept as `offered` until the person accepts it; from Autocrypt with a newer timestamp it
  follows Autocrypt's rules for encryption choice but still shows E1 state 4 on the next signed
  message. A key the person `checked` (fingerprint or QR, E5) is never replaced without a warning.
  Lookups (WKD, keyserver) only ever *offer*.
- **S/MIME: CA chain plus continuity.** Valid means: the chain reaches a trusted anchor, the leaf
  has `emailProtection` (or no EKU) and the sender's address in its SAN, it was valid at signing
  time. A new certificate from the same issuer for the same address is a quiet renewal; a different
  issuer raises E1 state 4. Untrusted issuer: E1 state 2b, never green, can be marked trusted per
  certificate.
- **Signer vs From.** Green only if the signing key or certificate names the `From` address
  (E1 state 3b otherwise).
- **Revocation.** OpenPGP revocation signatures are honoured from any source. S/MIME OCSP/CRL is not
  fetched (decision 11): it would tell the CA, at the moment of reading, who wrote to you. The
  certificate's expiry is shown instead.
- **Never weaker than today.** DKIM/DMARC, impostor and sender warnings keep running on the outer
  message; an encrypted-but-unsigned email gets no extra trust.

## 5. Autocrypt and key discovery

- **Autocrypt Level 1.** Outgoing: `Autocrypt: addr=…; prefer-encrypt=mutual; keydata=…` when
  the account's "Share my key" is on (E6), with a minimal public key (primary + encryption subkey +
  one user ID). Incoming: peer state per address, updated only from mail whose `From` matches
  `addr=` and that isn't a mailing list (`List-Id`) or an automated sender; Gossip headers only
  inside encrypted, signed mail. "Encrypt when possible" uses the peer state; `prefer-encrypt=mutual`
  on both sides turns Encrypt on by default.
- **Autocrypt Setup Message.** Read (import a key sent from another Autocrypt app, with its
  36-digit code). Our backups use the same format (E7), so they import in other apps.
- **WKD** (`openpgpkey.<domain>` and direct method): only on tap by default (E5, decision 6), https
  only, no redirects to another domain, through the system proxy, no cookies, a generic user agent,
  never from background tasks. The domain asked is the one that will receive the email anyway, but
  the lookup happens before sending (it reveals intent and timing) and goes through the DNS
  resolver.
- **keys.openpgp.org (VKS API)**: off unless tapped; email-verified identities only.
- **S/MIME** has no lookup: certificates come from signed mail (they ride in every signature) and
  files.

## 6. Search, previews, notifications, watch, Vault (E9)

Chosen (decision 7, option A): **no decrypted text is ever written to the database.**

- The list preview is "Encrypted message"; the subject is the outer one (`...` with header
  protection).
- FTS indexes the outer headers only; `search.rs` gains `is:encrypted` and `is:signed` (local
  only), from `crypto_result`.
- `notify.rs`, Android's background service and `app/rust/src/watch.rs` never call the decryptor;
  notices read "Encrypted message" and carry no Reply action; the watch shows "Open on phone".
- The Vault scanner (`vault.rs`), "In brief", translation and on-device AI skip encrypted mail; the
  open reader can still run translation or "In brief" on request, in memory.
- In-app reports never attach encrypted mail, keys or decrypted text.
- Option B (a per-device switch that indexes decrypted text like any mail) is not chosen, and no PR
  builds it.

## 7. The sync space and other devices (E10)

Chosen (decision 5, option A):

- Sync (space tables, merged like other settings): `crypto_peer_key` rows (public data and
  decisions), the account switches of E6, the Finding keys settings.
- Never sync: secret keys, passphrases, the wrapping key, decrypted text. This matches OAuth refresh
  tokens, which never travel through the space, and keeps the space's recovery phrase from becoming
  a key to all encrypted mail.
- **Copy to another device**: a one-off transfer between two linked devices. The receiving device
  sends a fresh X25519 public key in a space note; the sender shows a 6-digit code derived from
  both devices' keys (SAS), the person confirms on both, the sender seals the secret key to the
  receiver's key (the same construction as device linking), posts it once, and the receiver
  deletes the note after import. The sender asks for device unlock first. A note older than 5
  minutes is ignored and deleted.
- `crypto_secret_key` rows can say which linked devices hold a key (fingerprint only, synced), so
  E2's "on Alex's laptop" hint is possible without moving the key.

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
  - Signature spoofing: the signer must match `From`; inline-PGP and partially signed mail never get
    the green pill for the whole message; signed headers (RFC 9788) win over outer ones on display.
  - Parsers of keys, certificates, CMS and OpenPGP packets are untrusted input with size, depth and
    compression limits, fuzzed.
- **Engine → key discovery (new boundary):** WKD and keys.openpgp.org learn the recipient address
  and when the person writes to it; only on tap by default, https only, no redirects off-domain, no
  identifying headers, never from the background. S/MIME revocation servers are not contacted by
  default for the same reason.
- **Device-sync space:** public keys and trust decisions travel signed by the devices like other
  settings; secret keys never do; the copy-a-key transfer is sealed to one device and confirmed with
  a code, and leaves nothing in the space.
- **Notifications and the watch:** never show decrypted content, regardless of the app lock.
- **Accepted residual risks:** a person who imports an untrusted key and ignores E1 state 4;
  metadata (sender, recipients, date, size, outer subject when not protected) stays visible to
  servers; the database is not separately encrypted (which is why E9's option B, keeping
  decrypted text for search, was not chosen).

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
  that fails on any request).
- **Hostile tests** in `core/src/hostile_tests.rs`: deep nesting, huge compressed packets, BER bombs,
  malformed PKCS #12, certificates with 10,000 SANs, signatures by `From`-mismatching keys.
- **Fuzzing** (`cargo fuzz`, CI weekly): CMS parser, PGP packet parser, Autocrypt header parser.
- **Trust state machine** unit tests: every transition of TOFU and S/MIME continuity, with time
  travel (expiry before/after signing).
- **Storage:** sealed blobs round trip, wrong wrap key fails closed, Windows keychain entry stays
  under 2,560 bytes, removal leaves no secret in the database file (scan the pages).
- **Background guards:** a test that `notify`, the watch summary and the Vault scanner never reach
  the decryptor (the decryptor panics in those test builds).
- **App:** golden screenshots of every E-board state, light and dark, phone and desktop
  (`app/test/goldens/`), widget tests for compose's Encrypt rules (mixed recipients, Bcc, reply).
- **Manual interop matrix** before release: Thunderbird, Outlook, Apple Mail, Delta Chat,
  K-9/Thunderbird for Android, Proton (import/export), both directions.

## 10. Pull requests

Each PR ships phone and desktop together (project rule), with goldens.

1. **Threat model + reading signatures.** `docs/threat-model.md` additions; `cms`-based CMS parsing
   (PEC moves onto it); rPGP; verify multipart/signed and opaque signed; `crypto_peer_key` (from
   signed mail), `crypto_result`; E1 in the reader. No secret keys yet.
2. **Secret keys and decryption.** Storage (wrap key, sealed blobs), import `.p12`/`.pfx` and OpenPGP
   secret keys, E6 card (read-only parts), decrypt S/MIME and PGP/MIME, EFAIL rules, E2, E9 list and
   notification behaviour.
3. **Key management.** Make an OpenPGP key, backup/export, extend, revoke, remove (E6, E7, E8).
4. **Writing: sign.** multipart/signed for both kinds, account default "Sign every email".
5. **Writing: encrypt.** Compose rules (E3/E4: mixed recipients, Bcc copies, replies, drafts and Sent
   encrypted to self), header protection RFC 9788.
6. **Autocrypt.** Header out and in, peer state, Gossip, Setup Message import.
7. **Lookups.** Settings › Privacy & security › Finding keys, WKD and keys.openpgp.org on tap (E5).
8. **Devices.** Public keys and decisions in the sync space; copy a key between linked devices (E10).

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
