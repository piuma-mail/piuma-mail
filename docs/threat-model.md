# Threat model

What Piuma Mail protects, from whom, and where the lines of trust run. It covers the app and engine
(`app/`, `core/`, `app/rust/`), the report relay (`relay/`), the release chain
(`.github/workflows/`, `tools/`) and the planned self-hosted companion. Keep it current: a pull request
that moves a trust boundary or adds a network service updates this file. Reporting a problem:
[SECURITY.md](../SECURITY.md). What to do when something goes wrong:
[incident-runbook.md](incident-runbook.md).

## Assets

| Asset | Where it lives | Why it matters |
|---|---|---|
| Mail, contacts, calendars, drafts, attachments | Each device's SQLite database (app support folder); the user's mail servers | The user's private correspondence |
| Account credentials (passwords, app passwords, future OAuth tokens) | The system keychain (Keychain, Credential Manager, Secret Service, Android Keystore), never the database | Full access to the mailbox |
| Sync space key and device list | The device keychain; the encrypted space folder on the user's IMAP server | Settings and state shared between the user's devices |
| The release signing keys: Android key, Windows Authenticode certificate, Apple Developer ID | The `signing` environment's secrets in GitHub Actions (deployment from `main` only, read only by the signing jobs); the maintainer's offline backup | Whoever holds one can ship code that users' devices accept as Piuma Mail |
| The release feed | GitHub Releases of the repository (`PIUMA_UPDATE_URL`) | Installed Windows apps install what it lists; other platforms link to it |
| The relay's GitHub token and ticket secret | Cloudflare Worker secrets | The token opens issues in the feedback repository |
| Reports sent from the app | The feedback repository (private) | May hold logs and descriptions written by users |
| The maintainer's GitHub account and the repository settings | GitHub | Control over everything above |

## Attackers

1. **A sender of mail.** Anyone can send the user a message: HTML, images, attachments, calendar
   invitations, links, forged sender names. The most common and most important attacker.
2. **A hostile or compromised mail server**, or someone on the network path when TLS is off or broken:
   can answer IMAP, SMTP, JMAP, Sieve and autoconfig requests with anything.
3. **Someone on the same network** (public Wi-Fi): can see and change traffic that is not TLS.
4. **A malicious or hijacked dependency**: a Rust crate, a Dart package, an npm package of the relay, a
   GitHub Action, a Flutter or toolchain release.
5. **Someone with a leaked token or key**: a GitHub token, a signing key, the relay's token.
6. **An abuser of the relay**: floods it, uses it to post content to the feedback repository, or tries
   to reach other repositories.
7. **Someone with the unlocked device** or a copy of its disk. Out of scope beyond what the operating
   system provides: the database is not encrypted separately, the keychain is the OS's. The optional
   app lock (see "App lock" below) keeps a person holding the unlocked device out of the app's
   screens; it is not encryption and doesn't stand against a copy of the disk.
8. **A malicious contributor**: a pull request that hides harmful code or changes a workflow.

## Trust boundaries

### Mail content → app

Everything inside a message is untrusted. Defences: the engine parses MIME, HTML and calendars in Rust
and normally redraws a message as one clean column of native widgets (`core/src/reading.rs`). The
"original layout" view hands the system web view an HTML document the engine cleaned first
(`core/src/original.rs`): scripts, frames, forms, plugins, media, SVG, `on…` handlers and
`javascript:` values removed, a `default-src 'none'` Content-Security-Policy on top, remote images
shown as placeholders until the user loads them (then fetched by the engine, with size limits, and
inlined as `data:`), and every navigation stopped and handed to the app. Links ask before opening and
warn when the text and the target differ (`reading::suspicious` in `core/src/reading.rs`; impostor senders are `core/src/impostor.rs`); attachments that can run ask
first; sender authentication results (SPF, DKIM, DMARC) are shown (`core/src/sender_auth.rs`).
On-device AI only sees messages after the user turns it on, and its output is never executed.

### Requests a message makes the app send

Three things send a web request to an address a sender of mail chose: remote images once the user
loads them (`core/src/images.rs`), sender pictures, the BIMI logo and the site icon, looked up without
a click once a message whose DMARC check passed is opened (`core/src/pictures.rs`), and the RFC 8058
one-click unsubscribe POST after a tap (`core/src/newsletter.rs`). Account autoconfig lookups
(`core/src/autoconfig.rs`) use the same client. A sender or untrusted domain must not be able to aim
them at the user's own network (router, NAS, printer, a local development server, cloud metadata at
169.254.169.254, a VPN or Tailscale range): blind request forgery with the device as the client.

All four go through one client, `core/src/safe_http.rs`:

- It resolves names itself, through reqwest's resolver hook, and drops every address that is not
  public: loopback, private (RFC 1918), shared (100.64.0.0/10), link-local (169.254.0.0/16,
  fe80::/10), unique local (fc00::/7), multicast, unspecified, documentation, benchmarking and the
  other reserved ranges, and IPv6 forms that carry one of those inside (IPv4-mapped, IPv4-compatible,
  NAT64, 6to4). The local-use NAT64 range (64:ff9b:1::/48) is refused whole: the IPv4 address can sit
  at several places in it, so a private one could hide behind a public-looking end. The connection
  goes to the addresses that check returned, with no second lookup, so a name cannot answer
  differently for the check and the connection (DNS rebinding). An IP address written in a URL never
  reaches the resolver and is checked on its own; the address a response came from is checked again.
  A resolver rather than a custom connector keeps reqwest's own TLS and HTTP/2 handling, with
  certificates checked as everywhere else (`core/src/tls.rs`).
- Redirects are never followed by reqwest. Images, pictures and autoconfig follow them in the client
  (301, 302, 303, 307 and 308 only), at most 5 for an image or autoconfig and 3 for a picture, with
  the scheme and the address checked again at every hop: pictures are https only, and nothing goes
  from https down to http. Credentials headers are dropped when a redirect leaves the origin. The
  time limit covers the whole fetch, every redirect included.
- The one-click POST follows no redirect at all: RFC 8058 says the sender's server must not answer
  with one, and following a 307 or 308 would carry the POST to another host. A redirect is reported
  as a failure.
- No proxy from the environment, no cookies, no referrer; the size and time limits of each feature
  stay (autoconfig XML capped at 256 KiB), and the remote images of one message share a total of
  48 MiB: the reading view's and the original's together, kept by the engine per message for
  10 minutes after its first image (a file opened from outside the mailbox counts as one message).
- SVG rendering for sender pictures (`core/src/pictures.rs`) and attachment thumbnails
  (`core/src/files.rs`) disables external string `<image href>` resolution and sets no resource
  directory (`usvg`), so an untrusted SVG cannot read local file paths or trigger Windows UNC SMB
  requests.

Subscribed `.ics` calendar feeds (`core/src/calendar.rs`) are entered by the user and may live on a
self-hosted LAN server, so the initial host is not limited to public addresses (note that a feed's
own hostname can later resolve to a LAN address; redirects are what is guarded). Feeds ignore proxy
settings from the environment, extract any URL login into a same-origin `Authorization: Basic`
header (dropped on cross-origin redirects and redacted from errors), cap redirects at 5 hops within
30 s, never downgrade `https` to `http`, refuse credentials injected by a redirect target, cap the
body at 10 MiB, and hand off every further redirect to `core/src/safe_http.rs` unless the peer is
known to be in a genuine local/private LAN range (`127/8`, RFC 1918, `::1`, ULA `fc00::/7`,
link-local `fe80::/10`; absent peer addresses, VPN/CGNAT, cloud metadata, NAT64 and public hosts all
fail closed to `safe_http`).

JMAP discovery (`core/src/jmap.rs`, `discover_at`) runs only during account setup for the email
domain the user typed, stays HTTPS-only on the initial request and every redirect (up to 10 hops,
only to the address's own domain, its subdomains, or a known provider), and allows self-hosted
HTTPS JMAP servers on the user's LAN.

Tests can let loopback through and answer names themselves, for servers on 127.0.0.1; that switch is
compiled only into test builds. Images, newsletters, icons, and autoconfig endpoints hosted on a
private address on the user's local network are not loaded (manual server setup still works for LAN
mail servers).

### Mail servers → engine

Servers are trusted with the mailbox they hold, nothing more. TLS with the platform's certificate
check (`core/src/tls.rs`; Mozilla's roots on Android); plain connections only where the user chose them.
Server answers are parsed with limits; a server cannot make the engine read or write outside the app's
folder. Autoconfig answers only fill in a form the user confirms.

What account setup finds (`core/src/autoconfig.rs`) is where the password goes, while DNS answers, plain
HTTP and a website can be forged. They only choose between servers of the address's own domain and those
of providers built into the app. A server elsewhere is taken only from an autoconfig file read over https,
and only when the domain's MX is run by the same company. The plain HTTP request never carries the
person's address (it asks for `postmaster@<domain>`).

Address books (CardDAV, `core/src/carddav.rs`) are read from the user's own server, read only, with
the account's credentials sent only over https and only to servers trusted for them (`core/src/dav.rs`).
Calendars (CalDAV, `core/src/calendar.rs`) follow the same rules, with one exception: a calendar
server the user typed explicitly as an `http://` address keeps working over plain http, at that
exact origin only (an older setting kept on purpose; nothing found by discovery, a redirect or an
href ever gets the credentials over http). Trusted are: the address the user typed (its origin, and
over https its host with its subdomains), the email's domain and its subdomains, the mail server and
its subdomains (an IP address or a one-label name only as its exact https origin), and the domains of
an explicit list of known providers (iCloud's shards, Fastmail, …), also when the user types one of
their servers. Everything but an origin the user typed is https only. No parent domain is ever
trusted by guessing: `mail.alice.duckdns.org` never makes `duckdns.org` trusted, and an email domain
of one label (`alice@com`) trusts nothing and is never guessed on (no `caldav.com`). A place discovery
tries is never trusted for being tried: it must already be trusted by the rules above. Names are
compared after IDNA and lowercasing, without the final dot. DNS SRV answers (unauthenticated) count
only on servers already trusted, and an href from a server that points elsewhere is never requested
with the credentials. A redirect out of the trusted servers is never followed: the request ends there
as an untrusted server (not a wrong password, nor an answer), even if the chain would come back to a
trusted one, so a captive portal's page, a parked domain's empty listing or a forged one never
becomes data and never deletes a calendar, its events or a card. What discovery trusted (by the
rules, not whatever the client was told later) is kept with the calendar or address book, so a later
refresh trusts the same servers (one kept before that trusts its home, its provider, its account's
email domain and mail server, and the calendars already kept); a calendar or address book left out
because its server is not trusted is reported and never makes the copy on the device be deleted, and
a refresh that fails, for whatever reason, deletes nothing and is kept on the calendar source for the
app to report. A card is read only from its address
book's own server, or the trusted one a redirect moved it to. A sync listing that is cut short never
counts as complete, and a multiget that leaves cards out fails the sync before its token moves on. Cards
are untrusted input, read by a small parser of our own (`core/src/vcard.rs`): a WebDAV answer is
capped at 64 MiB, a card at 1 MiB and its photo at 256 KiB, the photo is decoded within the image
limits and kept as a 96-pixel thumbnail, and a photo given as a link is never fetched, so a card
can't make the app call a third party. Cards are copied only to this device's database, never to the
device-sync space or a report (the log redacts their names and addresses).

A Google account's address book is read from Google's CardDAV server with the account's OAuth access
token (`Authorization: Bearer`), only once the user granted the separate contacts scope on Google's
page. That token is restricted to the single origin `https://www.googleapis.com`, over https: none of
the rules above widen it (not the email's domain, which for Google Workspace is the user's own web
server, not the mail server, not DNS, not the address book's own origin). Discovery starts at Google's
documented well-known address on that origin; a redirect or href elsewhere is untrusted, and an
address book kept on another server is reported and never requested with the token
(`CardDav::trust_provider`, which also makes a sync or listing refuse any address not trusted
already). An address typed by hand never gets the token, only a sign-in the user typed for it. A
token the server refuses is renewed once with the refresh token, and the contacts scope is checked
again before it is used.

### Device-sync space

Devices share settings through a folder on the user's own IMAP server, end-to-end encrypted with a key
that pairing passes between devices (`core/src/space.rs`, `core/src/space_sync.rs`). The server sees
only ciphertext and timing; a device removed from the space stops receiving the key on the next round.
A hostile server can delete or replay space messages: sync must stay safe (never decrypt to something
the key did not sign) and only become stale.
A copy older than the newest one a device took counts only when a linked device signed it and wrote it
after the last that was seen of that device: a slow writer, not an old copy put back. Rows removed long
enough ago for their removal to be forgotten don't come back with it. Any other older copy is refused, with
a warning.
A space moved to another of the user's mailboxes leaves a note in the old one. The note is not signed, so
it only says where to look: while the old mailbox still holds a copy, a device leaves it only once it has
opened, in the new one, a copy it takes.

### App → report relay

The app sends bug reports and ideas to the relay (`relay/`, a Cloudflare Worker), which opens issues
in the feedback repository; no GitHub credential ships in the app. Reports carry only what the user
saw and confirmed in the report sheet. The relay holds the only token, scoped to the feedback
repository (issues and contents), and signs short-lived tickets so a client cannot replay or forge
another's. Issue text is untrusted data for maintainers and their tools, never instructions. The relay
itself is hardened in its own branch; its abuse runbook is in
[incident-runbook.md](incident-runbook.md#relay-abuse).

### Release chain

From a commit on `main` to code running on users' devices:

1. **Source**: changes reach `main` only through reviewed pull requests with required checks
   (protected branch; [CODEOWNERS](../.github/CODEOWNERS) on workflows, tools and dependency policy).
   Every commit is signed off (DCO).
2. **Dependencies**: Cargo.lock, pubspec.lock and package-lock.json pin every version; cargo-deny
   checks advisories, licenses, banned crates and registries on every pull request and every push to
   `main`, with no path filter (the release gate needs its result on the exact commit); OSV checks the
   Dart packages; `npm audit` the relay's; Dependabot proposes updates after a 14-day cooldown and security
   fixes at once; the vendored fxtranslate is watched by a weekly job. Every GitHub Action in our
   workflow files is pinned by commit. The repository setting that would enforce it ("Require actions to
   be pinned to a full-length commit SHA") stays off: it also covers the actions those actions call, and
   `subosito/flutter-action` calls `actions/cache` by tag (see CONTRIBUTING.md › Actions policy).
3. **Build**: the "Release" workflow runs from `main` only, after CI passed on that commit. Jobs that
   compile anything (build scripts, cargokit, Gradle, native hooks) get a read-only token and no
   signing secret.
4. **Signing**: separate jobs that compile nothing sign the packages: Velopack with Authenticode on
   Windows, `apksigner` with the project key on Android, `codesign` and notarisation on macOS. The
   keys never reach a build step. Without a Developer ID the macOS app gets an ad-hoc signature, in a
   job with no key that also compiles nothing; its attestation is then the only proof of origin.
5. **Provenance**: each signing or packaging job reports the SHA-256 of its files as a job output;
   the attest job downloads only those jobs' artifacts, by exact name, and refuses any file they did
   not report, so an artifact uploaded by a compromised build job is never shipped. Every file, and
   the `SHA256SUMS` list of their checksums, gets a build provenance attestation; verify it with
   `gh attestation verify` naming `--signer-workflow` (the release workflow) and
   `--source-ref refs/heads/main`, as in [SECURITY.md](../SECURITY.md).
6. **Publication**: one job with write access uploads the files to a **draft** release, removes any
   file an earlier run left there, and runs nothing from the repository; a final job un-drafts it once
   every platform is there, the draft's `SHA256SUMS` is the one this run's attest job made (its hash is
   a job output), the draft holds exactly the files it lists and each file's attestation names this
   commit. Both wait for a reviewer in the `release` environment. Apps never see drafts.
7. **Update**: installed Windows apps follow Velopack's feed in the release, check package hashes from
   that feed and, once releases are signed, run only Authenticode-signed code; other platforms only
   show a notice that links to the release page. Android refuses an update signed with another key.

Residual risks, accepted for now: the feed's hashes come from the same release as the packages, so
whoever can publish a release can ship an update (hence the environment, the draft step and the
attestations); someone with write access could swap a draft's file between the final check and the
un-draft: the job checks every file again once the release is published (release immutability then
locks them) and fails loudly, to be handled as a bad release ([incident runbook](incident-runbook.md)); until a Windows certificate exists, Windows packages are unsigned; GitHub itself, its
runners and the Actions pinned by commit are trusted; a compromised maintainer account defeats the
environment's review (use a hardware security key and keep admin rights to as few accounts as possible).

### App lock

Settings › Privacy & security › Lock Piuma, off by default (`app/lib/lock/`, `core/src/app_lock.rs`).

- **What it stops:** someone picking up the unlocked phone or computer and reading mail in Piuma,
  or seeing it in the recent apps (Android `FLAG_SECURE`, iOS app switcher cover), or in
  notifications.
- **The PIN** (4 to 12 digits) is kept only as an Argon2id hash (19 MiB, 2 passes, random 16-byte
  salt) in the system keychain, or the Android Keystore through the app, never in the database or a
  file. A kept hash weaker than these parameters is refused, so editing it down doesn't speed up
  guessing. Wrong PINs wait longer and longer (free for 5, then 30 s, 1, 5, 15 minutes, then an hour
  each); the count is kept with the hash, so restarting the app doesn't reset it. Each try is counted
  in the keychain before the PIN is checked, so closing the app mid-check doesn't give a free try,
  and when the keychain can't record it the PIN isn't checked at all until it can (the lock screen
  says so). Device unlock (BiometricPrompt with the screen lock as fallback, Windows Hello, Touch
  ID/Face ID with the device password) clears it. There is no reset: forgetting the PIN means the
  device unlock or removing Piuma's data.
- **The wait's clock:** never the time of day. While the app runs, the wait counts on a monotonic
  clock, so setting the device's clock forward doesn't end it. What is left is kept with the count;
  on Android (`elapsedRealtime` with the boot count) and Linux (`CLOCK_BOOTTIME` with the kernel's
  boot id) the end on the boot clock is kept too, so time spent closed or asleep counts within the
  same boot. After a reboot, and on Windows, macOS and iOS after a restart of the app, the wait left
  starts over: it is never shortened. Android without a boot count (missing, or -1) gets no boot
  clock at all, so two boots can't be mistaken for one. Accepted: the boot count is a global setting
  an authorized ADB shell can write, and `/proc/uptime` follows the process's time namespace on
  Linux, so either can shorten a wait kept across closing the app; both need code running on the
  unlocked device (or a debugging session it allowed), which is outside what the lock stops. The
  wait within one run of the app stays on the process's own monotonic clock.
- **Counting a try:** the try is written to the keychain before the PIN is checked, and the check
  waits for the write: on Android the Keystore-sealed value is committed to disk synchronously and a
  failed commit refuses the try (`PinNotKept`), never an asynchronous write that could be lost.
- **Locking while away:** the app counts as away when its main window is hidden or paused and no
  reader window is in front. A timer locks it once away for the chosen time, whether or not a window
  comes back, and the time of day and the monotonic clock both count, so setting the clock back
  doesn't keep it open. Locking hides every desktop reader window at once; a reader window that
  finishes starting while locked asks the main window to show it and stays hidden until unlocked;
  the windows the lock hid come back when it opens. On Linux the original-layout web view is a GTK
  view the runner lays over the Flutter view, so it is hidden in the runner itself the moment the
  lock closes and kept hidden until it opens. Elsewhere the web views are drawn by Flutter (Windows'
  WebView2 as a texture, the platform views of macOS, iOS and Android only where Flutter paints
  them), so the lock screen covering the app hides them.
- **Settings file:** `app-lock.json` next to the database says the lock is on, how long after leaving
  it locks and the notice text. It is not secret; deleting it turns the lock off, which needs the same
  access to the device's files that would read the database anyway. A file that is there but empty,
  damaged or unreadable still means on: the app starts locked with the default settings. Only "not
  found" means off: any other failure to look at or read the file (permissions, I/O, a folder in its
  place) counts as on, in the app and in Android's background service. If the
  keychain can't give the hash back, the app stays locked and only the device unlock opens it; if
  the keychain answers without one, the lock screen says so (the device unlock, or removing Piuma's
  data, is the way back in).
- **Notifications:** while the lock is turned on in Settings, notices
  never show mail, locked or not: the decision follows the setting (`app-lock.json`, read by the app
  and by Android's background service), never whether the app happens to be locked at that moment,
  so there is no window between unlocking and locking for mail to slip out. Every path (the app's
  notifier on each system, Android's background service) shows new mail as one stand-in that says
  only "New messages", with no sender, subject, preview or buttons (the buttons would act on mail
  without unlocking), and that only opens the app; it is always the same notice (one id, and on
  Android one tag and id shared by both paths, `LockedNotices.kt`), however many senders wrote. On
  Android the stand-in's channel is made before it is posted, since the system drops a notice whose
  channel isn't there. When the lock is turned on, the mail notices already shown are cancelled
  once: on Android the background service's and the Flutter plugin's, on a thread of its own, never
  the main one, and taking turns with the background service's posting (one lock), which checks the
  setting again right before each notice goes; elsewhere those the system lists. They are cancelled,
  not updated in place: Android drops updates to a shown notice beyond five a second per app without
  a word, but not cancels. A mail notice the system was still taking in as the lock was turned on
  goes with the next stand-in, which cancels any left. Turning the lock off brings no old notice
  back; new ones show mail again. A button pressed on an older notice does nothing on Android while
  the lock is on (the receiver refuses and cancels what is left); in the app it does nothing while
  locked. A paired watch mirrors the notices, so only the stand-in reaches it. Sign-in problem notices from
  Android's background service still name the account, not any mail.
- **Not covered:** window thumbnails of the desktop systems depend on the system (Windows and
  macOS window previews are not blanked); notices an earlier run left on a desktop system that
  can't list them stay until dismissed (their buttons don't act while locked); the lock guards the
  app's screens only while it runs, not the data at rest.

### Self-hosted companion (planned)

An optional server the user runs themselves, which will also serve the mailbox as webmail. It changes
the model and must not ship before this section is filled in with its own review. The proposed design,
with its threat model additions, is in [design/companion.md](design/companion.md). What is known now:

- It is the user's server, not ours: "no servers of ours in the data path" still holds.
- It will hold mail and probably credentials or tokens to the mail servers: the same assets as a
  device, but reachable from the internet. Its authentication (passkeys, with password + TOTP and
  recovery codes as fallback, rate limits, sessions), its TLS and its updates become part of the user's attack surface.
- Webmail renders mail content in a browser on the companion's origin: the "mail content → app"
  defences must be redone for the web (strict Content Security Policy, sandboxed iframes without
  scripts and with an opaque origin, served from a throwaway path with their own CSP, remote content
  blocked), and cross-site request forgery and session theft become relevant. Sharing the companion's
  hostname (no second domain) leaves the frame in the app's site and renderer process: the isolation
  rests on the frame's sandbox and on content headers that a reverse proxy must not strip.
- Remote images, sender pictures (BIMI logos and site icons, fetched when a message is opened) and
  one-click unsubscribe requests are made by the server, not the browser, which makes it a
  request-forgery target: a message could aim it at a cloud metadata endpoint, the Docker network, the
  LAN or an overlay network. All of them must go through one safe client in `core` that pins the
  resolved address, refuses private, loopback, link-local, CGNAT, ULA, multicast and reserved ranges
  (IPv4-mapped forms included), re-checks scheme and address at every redirect (at most 5), ignores
  proxy settings, and caps bytes per image and per message and the number of images; without it those
  features stay off on the server. Picture decoding is bounded globally, so large images can't exhaust
  memory.
- Scheduled messages handed to the companion are never resent automatically on either side when the
  outcome is uncertain: an answer of "not found" from a companion that may have forgotten (pruned
  history, restore, downgrade) turns the device's copy `unknown`, not queued. Whether "not found" can be
  trusted is decided by the companion's own sequence numbers, not by comparing clocks. A restore (or
  downgrade) drops the handed messages and handoff history it brought back and marks the companion's
  own pending messages as possibly sent, in one step, so a backup never sends anything twice by itself.
  A raw rollback of its volume by the host is a residual risk.
- It will join the device-sync space as a full member, like a device: a compromised companion could
  approve a device, remove others or replace the recovery phrase. The design limits this with notices
  of membership changes on every device, a visible membership history, revocation from any device and
  no membership actions in its web interface (see the design's threat model additions). Device names
  in the space are not signed, so notices use names each device first saw. Revocation works only from
  a device the companion has not removed; after it, the companion's OAuth grants must also be revoked
  at the provider, since its refresh tokens stay valid.
- Its releases go through the same chain as the app (container images built, signed and attested the
  same way).

## Out of scope

The security of the user's mail provider and its servers; malware already on the device; physical
attacks beyond what the operating system defends; denial of service against GitHub, Cloudflare or a
mail provider.
