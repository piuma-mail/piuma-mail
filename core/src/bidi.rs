//! Direction controls in text that comes from outside.
//!
//! A sender's name, a subject or a link's text can carry the characters
//! that steer Unicode's bidirectional algorithm: an override shows
//! "Bank\u{202E}gro.evil" as "Bank live.org", a stray POP DIRECTIONAL
//! ISOLATE closes the isolate the app puts around a name early. The app
//! does the same in Dart (`app/lib/widgets/bidi.dart`, `safeBidi`): the two
//! must agree.
//!
//! It also tells which way the person's own text reads, so the mail they
//! send carries that direction (`smtp`), by the same rule and the same
//! table (`bidi_table.rs`) the app uses in the composer.

/// Embeddings, overrides and isolates: they reorder what follows.
pub fn is_bidi_override(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// The invisible marks: LEFT-TO-RIGHT, RIGHT-TO-LEFT and ARABIC LETTER MARK.
pub fn is_bidi_mark(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}')
}

/// [text] with its direction controls made harmless: an embedding,
/// override or isolate becomes a visible U+FFFD, a mark an invisible WORD
/// JOINER (which the bidi algorithm ignores). One character for one, so
/// character and UTF-16 offsets into the text still hold.
pub fn neutralize(text: &str) -> String {
    if !text.chars().any(|c| is_bidi_override(c) || is_bidi_mark(c)) {
        return text.to_owned();
    }
    text.chars()
        .map(|c| {
            if is_bidi_override(c) {
                '\u{FFFD}'
            } else if is_bidi_mark(c) {
                '\u{2060}'
            } else {
                c
            }
        })
        .collect()
}

/// Whether [c] is strong for the bidi algorithm: `Some(true)` for R or
/// AL, `Some(false)` for L, None for everything else. From the table the
/// app reads too (`tools/gen_bidi_table.py`).
fn strength(c: char) -> Option<bool> {
    let cp = c as u32;
    if cp < 0x80 {
        return c.is_ascii_alphabetic().then_some(false);
    }
    let run = crate::bidi_table::RUN_STARTS.partition_point(|&s| s <= cp) - 1;
    match crate::bidi_table::KINDS[run] {
        b'R' => Some(true),
        b'L' => Some(false),
        _ => None,
    }
}

/// Whether [text] reads right to left by its first strong character
/// (Unicode's rule P2): None when it has none (digits, punctuation,
/// emoji, empty). The same rule as the app's `firstStrongDirection`, which
/// sets the direction the composer shows: text inside an isolate doesn't
/// decide, and the marks (LRM, RLM, ALM) do. So a message goes out the way
/// it was written.
pub fn first_strong_rtl(text: &str) -> Option<bool> {
    let mut isolates = 0usize;
    for c in text.chars() {
        match c {
            '\u{2066}'..='\u{2068}' => isolates += 1,
            '\u{2069}' => isolates = isolates.saturating_sub(1),
            _ if isolates > 0 => {}
            _ => {
                if let Some(rtl) = strength(c) {
                    return Some(rtl);
                }
            }
        }
    }
    None
}

/// RIGHT-TO-LEFT MARK.
pub const RLM: char = '\u{200F}';

/// Plain text written right to left, for a `text/plain` part: plain text
/// has no `dir`, and readers lay out each line by its own first strong
/// character, so a line that starts with a number or a Latin name would
/// turn left to right. Each such line gets a RIGHT-TO-LEFT MARK in front,
/// so every line reads right to left, as it did in the composer. Empty
/// lines and quoted lines ("> ") are left as they are, and so is a
/// signature typed by hand: from its "-- " separator on (RFC 3676 4.3),
/// nothing is marked, so readers still recognise the separator.
pub fn mark_rtl_lines(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 16);
    let mut signature = false;
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        signature |= line.strip_suffix('\r').unwrap_or(line) == "-- ";
        let keep = signature
            || line.trim().is_empty()
            || line.starts_with('>')
            || first_strong_rtl(line) == Some(true);
        if !keep {
            out.push(RLM);
        }
        out.push_str(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_strong_decides() {
        assert_eq!(first_strong_rtl("Hello שלום"), Some(false));
        assert_eq!(first_strong_rtl("12, \"مرحبا\" world"), Some(true));
        // Arabic-Indic digits and combining marks are not strong.
        assert_eq!(first_strong_rtl("\u{660}\u{64B} hi"), Some(false));
        assert_eq!(first_strong_rtl("\u{200F}abc"), Some(true));
        assert_eq!(first_strong_rtl("\u{200E}שלום"), Some(false));
        assert_eq!(first_strong_rtl("\u{61C}abc"), Some(true));
        assert_eq!(first_strong_rtl("Été"), Some(false));
        assert_eq!(first_strong_rtl("> 42 :)"), None);
        assert_eq!(first_strong_rtl(""), None);
    }

    #[test]
    fn isolates_do_not_decide() {
        assert_eq!(first_strong_rtl("\u{2068}Anna\u{2069} שלום"), Some(true));
        assert_eq!(
            first_strong_rtl("\u{2067}\u{2066}abc\u{2069}x\u{2069}مرحبا"),
            Some(true)
        );
        // A stray pop doesn't open anything.
        assert_eq!(first_strong_rtl("\u{2069}abc"), Some(false));
        assert_eq!(first_strong_rtl("\u{2066}abc"), None);
    }

    #[test]
    fn rtl_lines_get_a_mark_only_where_needed() {
        assert_eq!(
            mark_rtl_lines("שלום\n12:30 בבית\n12:30\nZoom מחר\n\n> quoted\n  "),
            "שלום\n12:30 בבית\n\u{200F}12:30\n\u{200F}Zoom מחר\n\n> quoted\n  "
        );
        // Marking twice changes nothing more.
        assert_eq!(
            mark_rtl_lines("שלום\n12:30\n-- \nMatteo\n12:30"),
            "שלום\n\u{200F}12:30\n-- \nMatteo\n12:30"
        );
        assert_eq!(
            mark_rtl_lines("שלום\r\n-- \r\nMatteo"),
            "שלום\r\n-- \r\nMatteo"
        );
        let once = mark_rtl_lines("Zoom מחר");
        assert_eq!(mark_rtl_lines(&once), once);
    }

    /// The cases `app/test/rtl_test.dart` checks the app's
    /// `firstStrongDirection` against: the composer and the sent message
    /// agree on each.
    #[test]
    fn the_shared_cases_read_as_the_app_reads_them() {
        let cases: Vec<(String, Option<String>)> =
            serde_json::from_str(include_str!("../tests/fixtures/first_strong.json")).unwrap();
        assert!(cases.len() > 20);
        for (text, want) in cases {
            let got = first_strong_rtl(&text).map(|rtl| if rtl { "rtl" } else { "ltr" });
            assert_eq!(got, want.as_deref(), "{text:?}");
        }
    }

    /// The core and the app read one table, written by one script: a
    /// regeneration that touched only one of them fails here.
    #[test]
    fn the_table_matches_the_apps() {
        let dart = include_str!("../../app/lib/widgets/bidi_table.g.dart");
        let list = dart
            .split_once("bidiRunStarts = <int>[")
            .and_then(|(_, rest)| rest.split_once("];"))
            .expect("bidiRunStarts in bidi_table.g.dart")
            .0;
        let starts: Vec<u32> = list
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap())
            .collect();
        assert_eq!(starts, crate::bidi_table::RUN_STARTS);
        let kinds: String = dart
            .split_once("bidiStrongKinds =")
            .expect("bidiStrongKinds in bidi_table.g.dart")
            .1
            .split('\'')
            .skip(1)
            .step_by(2)
            .collect();
        assert_eq!(kinds.as_bytes(), crate::bidi_table::KINDS);
        // Both name the same Unicode version.
        let version = |s: &str| s.lines().next().unwrap().to_owned();
        assert_eq!(
            version(dart),
            version(include_str!("bidi_table.rs")),
            "generated from different Unicode versions"
        );
    }

    #[test]
    fn overrides_show_and_marks_vanish() {
        assert_eq!(neutralize("Bank\u{202E}gro.evil"), "Bank\u{FFFD}gro.evil");
        assert_eq!(neutralize("a\u{2069}b\u{2066}"), "a\u{FFFD}b\u{FFFD}");
        assert_eq!(
            neutralize("\u{200F}x\u{200E}\u{061C}"),
            "\u{2060}x\u{2060}\u{2060}"
        );
        assert_eq!(neutralize("שלום Hello"), "שלום Hello");
        // One for one: offsets hold.
        let s = "\u{202D}ab\u{200F}";
        assert_eq!(
            neutralize(s).encode_utf16().count(),
            s.encode_utf16().count()
        );
    }
}
