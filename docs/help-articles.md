# Writing help articles

The in-app help is a set of short Markdown articles bundled with the app: it works offline and
never asks a server for anything. The plan is in
[design/proposals/in-app-help-plan.md](../design/proposals/in-app-help-plan.md). Help is not shown
in the app yet: it stays hidden until every first article is in all six languages.

## Where they live

```
app/assets/help/
  en/<id>.md          # English, the source
  it/<id>.md          # translations: it, de, es, fr, pt
  index.json          # generated, never edited
app/lib/help/help_ids.g.dart   # generated, never edited
tools/help_targets.json        # the piuma: links an article may use
```

After adding or changing an article, run `python3 tools/gen_help.py`. It checks every article and
rewrites `index.json` and `help_ids.g.dart`; CI runs `python3 tools/gen_help.py --check`, which
fails on any error below or when the generated files are out of date. A new locale folder also
goes under `flutter: assets:` in `app/pubspec.yaml` (the check says so).

## Writing

- Plain words, short sentences, 150–400 words. Say what to do, then why.
- Use the app's own names for buttons and places, in **bold** (**Sign in again**, **Advanced: your
  own client ID**), as the English ARB strings have them.
- Example addresses and servers use `example.com`, `example.org` or `example.net`; never a real
  person's address.
- No screenshots or images: the app is the picture.
- Links to a provider's page only where the app already sends people there, or to the provider's
  own help. Opening one is always the reader's choice: nothing is fetched to show an article.

## Front matter

Between two `---` lines at the top. Flat `key: value` lines only; lists are `[a, b, c]` on one
line, without quotes; a `#` after a space starts a comment.

| Key | In | Value |
| --- | --- | --- |
| `id` | all | `area.topic`: lowercase letters, digits and hyphens, with dots; the file is `<id>.md`. **Never renamed or reused**: a rename keeps the old id in `aliases`. |
| `title` | all | The article's title, as people would ask it. |
| `summary` | all | One line shown under the title in lists and search. |
| `keywords` | all | Words people search for, including the terms providers use. |
| `section` | English | `accounts`, `contacts`, `sending`, `security` or `device`. |
| `platforms` | English | `[all]`, or some of `desktop`, `android`, `ios`. |
| `featured` | English | Optional: `[desktop]`, `[phone]` or both, for Common questions (3 per platform at most). |
| `related` | English | Optional: ids (or aliases) of other English articles. |
| `aliases` | English | Optional: old ids that must keep opening this article. |
| `launch` | English | `true` on the first articles once all six languages are in (from the PR that turns help on); then the check fails if one misses a locale. Not set before then. |
| `source` | translations | The hash of the English text the translation follows: `python3 tools/gen_help.py --hash <id>`. |

Translations carry only `id`, `title`, `summary`, `keywords` and `source`; the rest comes from the
English article. The hash covers the English title, summary and text, not the other keys, so a new
keyword or `launch: true` doesn't make translations stale. A stale translation is listed as a
warning and still shown; a missing one shows the English article.

## Text

The supported Markdown, and nothing else:

- `## Heading` and `### Heading`, with an optional anchor at the end: `## Changed {#changed}`. Write
  the anchor in English and keep it the same in every translation (the check compares them): links
  point to it, not to the translated words.
- Paragraphs, `1.` steps and `-` bullets, one level, no indented lines.
- `**bold**` and `` `code` ``; no italics.
- `> Text` for a callout.
- Links: `[text](help:signin.oauth)` or `[text](help:security.certificates#changed)` to another
  article, `[text](https://…)` to a web page (opened in the browser, its host shown first),
  `[text](piuma:settings/accounts)` to a place in Piuma from `tools/help_targets.json`. Add
  `{.button}` right after a link to show it as a button.
- Tabs, for steps that differ by provider or platform:

  ```
  :::tabs
  ::tab[Gmail]{provider=gmail}
  1. ...
  ::tab[iCloud]{provider=icloud}
  1. ...
  :::
  ```

- `{{key:palette}}` and the other names in `KEYS` in `tools/gen_help.py`: the keys of a shortcut,
  shown as Ctrl K or ⌘K on each platform.

No images, tables, raw HTML, code blocks or `#` titles (the title comes from the front matter).

## Budget

Everything under `app/assets/help/` stays within 512 KB; the check fails above it.
