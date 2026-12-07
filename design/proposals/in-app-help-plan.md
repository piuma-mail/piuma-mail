# In-app help: technical plan

Companion to [in-app-help.html](in-app-help.html) (boards H1–H8, *Mockup only*). Nothing here is
built yet; the open decisions are at the end. The recommended option is assumed throughout and
marked where it matters.

## Goals and limits

- Answer the questions people actually hit: the error states the app already shows
  (`AddAccountError`, `CertificateIssue`, account notices, the Contacts card, send and sync errors)
  and the few things that are hard to discover (⌘K, swipes, notifications, app lock).
- Works offline, on the first start, with no account and no request to any server
  (principle 3, `PRIVACY.md` unchanged).
- Nothing is counted: no read statistics, no "Was this helpful?" that sends anything.
- Desktop and phone at parity (H1–H7 show both). Keyboard-only parts (`?` sheet) have a phone
  equivalent (Help & feedback, the "Swipes and long presses" article).
- No new dependency.

## Content format and location (option A, recommended)

One Markdown file per article and locale, in the app's assets:

```
app/assets/help/
  en/signin.app-password.md
  en/signin.wrong-password.md
  it/signin.app-password.md
  ...
  index.json            # generated, never edited
```

`app/pubspec.yaml` lists `assets/help/` and each locale folder. GitHub renders the same files, so
they are readable on the web without a site; a docs site can later be generated from them.

Front matter, YAML subset (flat keys only, parsed by the generator, not by the app):

```markdown
---
id: signin.app-password
title: Create an app password
summary: Gmail, iCloud, Yahoo and others that ask for one
section: accounts            # accounts | contacts | sending | security | device
keywords: [app password, app-specific password, 2-step, two-factor, gmail, icloud, yahoo]
platforms: [all]             # all | desktop | android | ios
featured: [desktop, phone]   # optional: shown under Common questions (3 per platform)
related: [signin.wrong-password, signin.oauth]
aliases: []                  # old ids that must keep working
source: 3f2a9c1e             # translations only: hash of the English file they follow
---

Some providers don't let mail apps use your usual password. You make a second one just for Piuma.

:::tabs
::tab[Gmail]{provider=gmail}
1. Turn on 2-Step Verification in your Google Account.
2. Open App passwords and create one named “Piuma”.
3. Paste the 16 letters in Piuma, where it asks for the password.

[Open App passwords](https://myaccount.google.com/apppasswords){.button}
::tab[iCloud]{provider=icloud}
...
:::

> Your usual Google password still works everywhere else.
```

Supported Markdown (a deliberate subset, checked by the generator): `##` and `###` headings,
paragraphs, `1.` steps, `-` bullets, `**bold**`, `` `code` ``, `>` callout, links, `{.button}` on a
link, `:::tabs` blocks, and `{{key:palette}}`-style key placeholders that render as
<kbd>Ctrl K</kbd> or <kbd>⌘K</kbd> per platform. No images, tables or raw HTML in v1.

Links:

| Form | Does |
| --- | --- |
| `help:signin.oauth` or `help:security.certificates#changed` | Opens another article (at a section) |
| `https://…` | Opens the browser through `openExternalLink`, host shown first as in mail |
| `piuma:settings/accounts`, `piuma:settings/notifications`, `piuma:account/signin` … | Opens a place in Piuma from a fixed allowlist in Dart; unknown targets fail the generator check |

Article ids are `area.topic`, lowercase, dots and hyphens. **An id is never renamed or reused**: a
rename keeps the old one in `aliases`. Section anchors (`#changed`) are the heading's explicit
`{#changed}` id, not generated from the (translated) text.

## Generator and bundling

`tools/gen_help.py`, in the style of `gen_tokens.py`:

- Reads every `app/assets/help/<locale>/*.md`, validates front matter and the Markdown subset.
- Writes `app/assets/help/index.json`: for each locale and id, title, summary, section, keywords,
  headings, platforms, featured, related, aliases, the file path, and whether the translation is
  missing (falls back to English) or stale (`source` differs from the English file's hash).
- Writes `app/lib/help/help_ids.g.dart`: a `HelpArticle` enum (`signinAppPassword`, …) with the
  string ids, so error states link with a compile-time name, not a string.
- `--check` (in CI, next to `gen_tokens.py --check`) fails when the generated files are out of date,
  or on any error listed under Tests. Stale and missing translations are listed as warnings.

The app loads `index.json` once (lazily, on first use of help or ⌘K with 2+ letters) and an
article's Markdown when it opens. Both come from `rootBundle`: no file system, no network.

## Rendering

`app/lib/help/` (new): `help_index.dart` (loading, fallback, search), `help_article.dart` (the
view), `help_markdown.dart` (the renderer), `help_links.dart` (error → article map, `piuma:`
allowlist), `help_sheet.dart` (desktop side panel and phone bottom sheet, H4).

The renderer grows from `ReleaseNotes` in `app/lib/updates/whats_new.dart`, which already draws
Markdown headings and bullets with the app's type: extract its line parser into
`help_markdown.dart`, add steps, callouts, tabs, buttons and links, and make What's new use the
shared one. Only `PiumaColors`, `PiumaType`, `PiumaRadius`, `PiumaSpace`, `PiumaMotion`; the article
opens with `PiumaOrigin` from the tapped row, instant with reduce motion.

Places:

- Settings › Help & feedback (`app/lib/feedback/help_page.dart`): search field and Common questions
  above the existing rows (H1); search results and All topics in place (H2); article in the
  content pane on the desktop, pushed full screen on the phone (H3).
- Contextual: `HelpLink(HelpArticle.x, section: …)` under existing error texts (H4), opening
  `showHelpSheet`. The form underneath is not rebuilt, so what was typed stays.
- ⌘K (`inbox_screen.dart` palette): up to 3 articles under the existing `paletteHelp` meta, only
  with 2+ letters typed (H5).
- `?` outside text fields opens the shortcuts sheet, built from the same list as
  `shortcuts_page.dart` (move the list into one shared function) (H5).
- First-run tip (H6, if kept): one line in the crash line's place, stored as a flag by the engine
  like other settings, gone after ✕ or 3 days.

## Contextual links: error → article

Kept in one Dart map in `help_links.dart` so a test can walk every enum value.

| Where | Error | Article |
| --- | --- | --- |
| Add account, sign in again | `AddAccountError.wrongPassword` | `signin.wrong-password` |
| | `.unreachable`, `.insecure` | `setup.server-settings` (`#reach`, `#security`) |
| | `.keychain`, `.noKeyring` | `device.keyring` |
| | `.certificate` | `security.certificates` |
| | `.signInUnavailable`, `.signInDenied`, `.oauthServers` | `signin.oauth` |
| | `.signInCancelled` | none (the message is enough) |
| | `.untrusted` | `contacts.carddav-address#redirect` |
| | Microsoft password notice (`oauthMicrosoftNoClient`) | `signin.microsoft` |
| | Provider needs an app password (`needsAppPassword`) | `signin.app-password` (tab of the provider) |
| | Autoconfig lists only POP3 | `setup.pop3` |
| | PEC step | `setup.pec` |
| Certificate card | each `CertificateIssue` | `security.certificates#<issue>` |
| Account notices | `noticeSignInTitle`, `accountPasswordRefused`, `passwordChanged` | `signin.password-again` |
| | `accountCantConnect` | `setup.server-settings#reach` |
| | `accountCertificateRefused` | `security.certificates` |
| Contacts card | `contactsCantSignIn`, `contactsWrongPassword` | `contacts.carddav-address#sign-in` |
| | `contactsCantReach`, `contactsNoBookThere`, `contactsInsecure` | `contacts.carddav-address` |
| | Google / Microsoft "allow" states | `contacts.google-microsoft` |
| Outbox and send | `sendError*`, `outboxRefused` | `sending.outbox` |
| Devices & sync | `syncFail*` | `sync.devices` |
| Lock screen | `lockForgot` | `device.app-lock` |
| Sender warning | `senderDmarcFailed` | `security.sender-checks` |

## First articles (English, v1)

| Id | Section | Summary |
| --- | --- | --- |
| `signin.wrong-password` | accounts | The server refused the address and password: typos, the user name, app passwords, IMAP turned off at the provider. |
| `signin.app-password` | accounts | Create an app password for Gmail, iCloud, Yahoo, and a Fastmail API token (tabs per provider, from the existing `gmailStep*`, `icloudStep*`, `fastmailStep*` texts). |
| `signin.oauth` | accounts | Sign in with Google or Microsoft: the browser page, closing it too soon, a denied sign-in, your own client ID under Advanced. |
| `signin.microsoft` | accounts | Microsoft doesn't accept your usual password from mail apps: what works instead, and the Android limit on own client IDs. |
| `signin.password-again` | accounts | An account needs its password again: what changed, Sign in again, the mail already here stays readable. |
| `setup.server-settings` | accounts | Find the server name, port and security for IMAP, SMTP or JMAP; what "can't reach" and "not secure" mean. |
| `setup.pop3` | accounts | Accounts that only offer POP3: Piuma reads mail over IMAP or JMAP; how to check whether your provider has IMAP. |
| `setup.pec` | accounts | PEC (certified mail) accounts: picking the provider, receipts, and "Not delivered". |
| `contacts.carddav-address` | contacts | Find your CardDAV address (Nextcloud, Radicale, Baïkal, mailbox.org), https only, sign-in, redirects not followed. |
| `contacts.google-microsoft` | contacts | Contacts from Google or Microsoft 365: allowing them once, the box left unticked, organizations that decide for you. |
| `sending.outbox` | sending | "Your message is still here": the Outbox, retries, a refused message and what the server's reason means. |
| `security.certificates` | security | Server certificates: untrusted, expired, another name, changed; comparing the fingerprint; trusting one for one account. |
| `security.sender-checks` | security | "Says it's from … but … didn't send it": what the sender checks mean and what to do. |
| `privacy.reports` | security | What a report sends, how it is cleaned, and how to delete one or ask for it to be erased. |
| `device.notifications-android` | device | Notifications don't arrive on Android: battery restrictions, People only, the system's per-app switches. |
| `device.notifications-desktop` | device | Notifications on the desktop and keeping Piuma running in the tray when closed. |
| `device.keyring` | device | Passwords and the system keychain; on Linux, starting GNOME Keyring or KWallet when none runs. |
| `device.app-lock` | device | Lock Piuma: PIN, biometrics, "Lock after", and what forgetting the PIN means. |
| `sync.devices` | device | Devices & sync: pairing a device, the space in your mailbox, and each sync error. |
| `basics.shortcuts` | device | Keyboard shortcuts and ⌘K (desktop; featured there). |
| `basics.gestures` | device | Swipes and long presses (phone; featured there). |

21 articles, each 150–400 words.

## Search

On the device, in Dart, over `index.json` (no full-text engine: 20–60 articles):

- Normalize: lowercase, strip diacritics (same folding as the engine's search where possible), split
  on non-letters.
- Fields and weights: title 4, keywords 3, headings 2, summary 1. A query word matches a field word
  by prefix ("pass" matches "password"); all query words must match somewhere.
- Look in the app's locale **and** English, so English terms people copy from providers' pages work
  in every language; a match in both counts once.
- Filter by `platforms`. Sort by score, then title.
- Under 1 ms for this size; runs on every keystroke, no debounce needed.
- ⌘K uses the same function, top 3.

## Languages and translation

- Six locales, as the ARB files: `en` (source), `it`, `de`, `es`, `fr`, `pt`. The article locale is
  the app's locale (Appearance › Language), falling back to `en` per article.
- English is written first, in the PR that adds or changes the feature, like ARB strings.
- Translations follow the same path as ARB translations today (in the same PR, or a follow-up for a
  large batch); each carries `source:` = hash of the English file it was made from.
- `gen_help.py --check` warns (not fails) on a missing or stale translation and prints the list, so
  translations never block a fix in English. A stale translation is still shown; a missing one shows
  English with the line on H7, and the article text gets `lang="en"` semantics.
- UI strings around help (Search help, Common questions, All topics, Still stuck?, the fallback line)
  are ARB strings like any other.

## Accessibility

- Headings carry `Semantics(header: true)`; steps read "Step 1 of 3".
- Every help link is a word ("Help", "Why this happens"), never a lone "?" icon.
- Text scales with the system and the app's text size; goldens at 200%.
- Tabs are a radio group; the provider's tab is preselected when known.
- Keyboard: search field reachable by Tab, ↑ ↓ Enter in results, Esc closes the panel or sheet, focus
  returns to the link that opened it.
- Contrast: only token colors; the `mark` highlight uses `sel`.
- The first-run tip is announced once, politely.

## Tests

`tools/gen_help.py --check` (CI):

- front matter valid; ids unique and well formed; `section`, `platforms` known;
- every `help:` link and `related` id resolves in English (aliases included), and its `#anchor` exists;
- every `piuma:` link is on the allowlist;
- only the supported Markdown subset;
- every non-English file has an English original with the same id;
- total size of `app/assets/help/` within the budget.

Flutter (`app/test/help/`):

- every `AddAccountError`, `CertificateIssue` and the other mapped states has an article in
  `HelpArticle`, and it loads in each of the six locales (falling back to English where missing);
- the generated enum matches `index.json`;
- search: diacritics, prefix, English keywords in an Italian UI, platform filter;
- renderer: each element; links dispatch to the right handler;
- goldens: `help_home_{desktop,phone}_{light,dark}`, `help_search_*`, `help_article_*`,
  `help_sheet_{desktop,phone}_*`, `help_keys_desktop_*`, at 1× and 200% text for the article;
- widget: a help link under the add-account error opens the sheet and leaves the form's text.

## Size budget

About 3 KB of Markdown per article and locale: 21 × 6 × 3 KB ≈ 380 KB raw, roughly 120 KB in the
compressed APK and installers. Budget: **512 KB raw for `app/assets/help/`**, checked in CI. No
images in v1.

## PR split

1. **This PR**: design boards and this plan.
2. **Content pipeline**: `tools/gen_help.py` (+ `--check` in CI), front-matter schema,
   `index.json`, `help_ids.g.dart`, three English articles. No UI.
3. **Help in Settings**: renderer (shared with What's new), index loading and fallback, search,
   Help & feedback changes, article view; desktop and phone, goldens. Mockup → *In progress*.
4. **Contextual links**: `HelpLink`, help sheet/panel, the error → article map, links under every
   mapped error; desktop and phone.
5. **Keyboard and ⌘K**: `?` sheet, articles in the palette; first-run tip if kept.
6. **All English articles** (the 21 above).
7. **Translations**: `it`, then `de`, `es`, `fr`, `pt` (one PR, or one per locale).

PRs 2–5 each carry the screen map update and the "Mockup" item of the PR template.

## Open decisions

1. **Where the articles come from** (H8)
   - **A. In the app (recommended)**: offline, private, always matches the installed version; fixes
     wait for a release.
   - B. Fetched from a website with the bundled copy as fallback: fixes without a release; needs a
     site, a privacy note and an off switch, and is strictly more work.
2. **Where the source files live**
   - **A. `app/assets/help/<locale>/<id>.md` (recommended)**: one copy, bundled as is, readable on
     GitHub.
   - B. `docs/help/<locale>/<id>.md`, copied into the app's assets by the generator: a cleaner docs
     tree, but two copies to keep in sync.
3. **Translations at launch**
   - **A. English plus Italian at launch, the other four in a follow-up PR (recommended)**: the
     fallback line covers the gap for a short time.
   - B. All six before help ships: no fallback seen, but help waits for the translations.
   - C. English only for now: least work, the fallback line on most screens for non-English users.
4. **First-run tip** (H6)
   - **A. One line, once, dismissible (recommended)**: tells new people that ⌘K and Help exist.
   - B. No tip at all: help only when asked or when an error links to it.
5. **The `?` key** (H5)
   - **A. `?` opens the shortcuts sheet with a way into help (recommended)**: what most mail apps do.
   - B. `?` opens Help & feedback directly; shortcuts stay only in Settings › Shortcuts.
   - C. No `?` key: ⌘K only.
6. **Report a problem from an article** (H3)
   - **A. Add "Help read: <id>" to Device and app info (recommended)**: the maintainer sees what
     was tried; visible in See what's sent.
   - B. Don't add it: the report is exactly as today.
