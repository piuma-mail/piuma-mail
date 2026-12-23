//! The preview line under a message in the lists.

/// Length of the stored preview, in characters.
pub(super) const PREVIEW_CHARS: usize = 200;

/// A message's preview: what the reader shows first. Its HTML wins, as
/// in the reader: the text parts senders make from it run its blocks
/// together ("accountIf this") and keep its markup.
pub(super) fn preview_of(m: &mail_parser::Message) -> String {
    match first_html(m) {
        Some(h) => reader_preview("", Some(&h)),
        // Whole, not cut by the parser: its cut ends in "...", which
        // would show as a word.
        None => m
            .body_preview(usize::MAX)
            .map(|p| clean_preview(&p))
            .unwrap_or_default(),
    }
}

/// The message's HTML, when its start reached it.
pub(super) fn first_html(m: &mail_parser::Message) -> Option<String> {
    m.html_body()
        .find(|p| matches!(p.kind(), mail_parser::PartKind::Html))
        .and_then(|p| p.text())
        .map(|t| t.into_owned())
}

/// The preview of a body as the reader draws it.
pub(crate) fn reader_preview(text: &str, html: Option<&str>) -> String {
    crate::guard::shielded("preview", String::new, || {
        clean_preview(&crate::reading::plain_text(&crate::reading::readable(
            text, html,
        )))
    })
}

/// One line of plain words: no quoted replies, no runs of spaces, no
/// style sheet and no invisible padding.
pub(crate) fn clean_preview(text: &str) -> String {
    let words = skip_style_sheet(text)
        .lines()
        .filter(|l| !l.trim_start().starts_with('>'))
        .flat_map(str::split_whitespace)
        .map(|w| w.chars().filter(|&c| !invisible(c)).collect::<String>())
        .filter(|w| !w.is_empty() && !rule_line(w) && !bare_link(w));
    let mut out = String::new();
    for w in words {
        if out.chars().count() + w.chars().count() + 1 > PREVIEW_CHARS {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&w);
    }
    out
}

/// A line drawn with one sign ("=====", "-----"), as text parts set off
/// their sections: nothing to read.
fn rule_line(word: &str) -> bool {
    let mut chars = word.chars();
    let first = chars.next().unwrap_or(' ');
    word.chars().count() >= 3 && !first.is_alphanumeric() && chars.all(|c| c == first)
}

/// A web address written out: text parts spell their links like this,
/// and a line of one says nothing.
fn bare_link(word: &str) -> bool {
    let w = word
        .trim_start_matches(['(', '<', '['])
        .to_ascii_lowercase();
    w.starts_with("http://") || w.starts_with("https://") || w.starts_with("www.")
}

/// Characters that take no room: marketing mail pads its hidden first
/// line with them, so the preview would wrap onto an empty line.
fn invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{17B4}'
            | '\u{17B5}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{3164}'
            | '\u{FEFF}'
    )
}

/// Text parts some senders make by stripping the tags off their HTML keep
/// its style sheet (WordPress does): CSS rules at the start are skipped.
fn skip_style_sheet(text: &str) -> &str {
    let mut rest = text.trim_start();
    let mut skipped = false;
    loop {
        if let Some(comment) = rest.strip_prefix("/*") {
            match comment.find("*/") {
                Some(end) => rest = comment[end + 2..].trim_start(),
                None => return "",
            }
            continue;
        }
        let Some(open) = rest.find('{') else {
            // A selector cut where the text stopped, like "q:befor".
            let cut = skipped
                && rest.contains(':')
                && !rest.contains(char::is_whitespace)
                && looks_like_selector(rest);
            return if cut { "" } else { rest };
        };
        if !looks_like_selector(&rest[..open]) {
            return rest;
        }
        let mut depth = 0;
        let mut close = None;
        for (i, c) in rest[open..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(open + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        // A rule cut where the fetch stopped: no words came yet.
        let Some(close) = close else {
            return "";
        };
        let inside = &rest[open + 1..close];
        let nested = rest.starts_with('@') && inside.contains('{');
        if !nested && !declarations(inside) {
            return rest;
        }
        rest = rest[close + 1..].trim_start();
        skipped = true;
    }
}

/// Whether the inside of a rule reads as `property: value;` pairs.
fn declarations(s: &str) -> bool {
    s.split(';')
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .all(|d| {
            d.split_once(':').is_some_and(|(name, _)| {
                let name = name.trim();
                !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            })
        })
}

/// Whether text before a `{` reads as CSS selectors (or an @ rule).
fn looks_like_selector(s: &str) -> bool {
    let s = s.trim();
    !s.is_empty()
        && s.len() <= 300
        && s.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || c.is_ascii_whitespace()
                || ".#:,>*-_[]=\"'()@%+~/".contains(c)
        })
}
