//! Reads the little of a vCard that Piuma uses: names, organization,
//! email addresses with their labels, the photo inside the card, and
//! whether it is a group. vCard 2.1 (quoted-printable, `CHARSET`), 3.0
//! (RFC 2426) and 4.0 (RFC 6350); Apple's `itemN.X-ABLabel` labels.
//! Everything else is ignored.
//!
//! Cards come from a server and are untrusted: a card larger than
//! [`MAX_CARD`] is not read, a photo larger than [`MAX_PHOTO`] is
//! dropped, and a photo given as a link is never fetched.

use std::collections::{HashMap, HashSet};

use crate::contacts::{Card, CardEmail, MAX_CARD, MAX_PHOTO};

/// One content line, unfolded: `group.NAME;PARAM=value:VALUE`.
#[derive(Debug, PartialEq, Eq)]
struct Line {
    group: Option<String>,
    /// Uppercase.
    name: String,
    /// Parameter names uppercase; vCard 2.1's bare `WORK` is `TYPE=WORK`.
    params: Vec<(String, String)>,
    value: String,
}

impl Line {
    fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// Every TYPE, lowercase, whether given once with commas or many
    /// times.
    fn types(&self) -> Vec<String> {
        self.params
            .iter()
            .filter(|(k, _)| k == "TYPE")
            .flat_map(|(_, v)| v.split(','))
            .map(|t| t.trim().trim_matches('"').to_ascii_lowercase())
            .filter(|t| !t.is_empty())
            .collect()
    }

    fn encoding(&self) -> Option<String> {
        self.param("ENCODING")
            .map(str::to_ascii_lowercase)
            .or_else(|| {
                // vCard 2.1 also writes the encoding bare: `PHOTO;BASE64:`.
                self.types()
                    .into_iter()
                    .find(|t| matches!(t.as_str(), "base64" | "b" | "quoted-printable"))
            })
    }

    /// The value as text: quoted-printable decoded (in its charset), not
    /// yet unescaped.
    fn raw_text(&self) -> String {
        if self.encoding().as_deref() != Some("quoted-printable") {
            return self.value.clone();
        }
        let Ok(bytes) = encodify::qp::BODY.decode(self.value.as_bytes()) else {
            return self.value.clone();
        };
        match String::from_utf8(bytes.to_vec()) {
            Ok(text) => text,
            // Not UTF-8: vCard 2.1 cards are most often Latin-1 or
            // Windows-1252, whose letters are Latin-1's.
            Err(_) => bytes.iter().map(|&b| b as char).collect(),
        }
    }

    /// The value as text, unescaped.
    fn text(&self) -> String {
        unescape(&self.raw_text()).trim().to_owned()
    }

    /// The value's parts split at `;` (as N and ORG have them), each
    /// unescaped.
    fn parts(&self) -> Vec<String> {
        split_unescaped(&self.raw_text(), ';')
            .into_iter()
            .map(|p| unescape(&p).trim().to_owned())
            .collect()
    }
}

/// The first card in `text`; None when there is none or it is too large.
pub fn parse(text: &str) -> Option<Card> {
    if text.len() > MAX_CARD {
        return None;
    }
    let lines = unfold(text.trim_start_matches('\u{feff}'));
    let start = lines
        .iter()
        .position(|l| l.name == "BEGIN" && l.value.trim().eq_ignore_ascii_case("vcard"))?;
    let lines: Vec<&Line> = lines[start + 1..]
        .iter()
        .take_while(|l| !(l.name == "END" && l.value.trim().eq_ignore_ascii_case("vcard")))
        .collect();
    let mut card = Card::default();
    let mut formatted = String::new();
    let mut structured = String::new();
    let mut nickname = String::new();
    // Labels Apple keeps beside an address, by its group ("item1",
    // lowercase), the first of each.
    let mut labels: HashMap<String, String> = HashMap::new();
    for l in lines.iter().filter(|l| l.name == "X-ABLABEL") {
        if let Some(group) = l.group.as_deref() {
            labels
                .entry(group.to_ascii_lowercase())
                .or_insert_with(|| label(&l.text()));
        }
    }
    let mut seen: HashSet<String> = HashSet::new();
    for l in &lines {
        match l.name.as_str() {
            "UID" => card.uid = Some(l.text()).filter(|u| !u.is_empty()),
            "FN" => formatted = l.text(),
            "N" => {
                let p = l.parts();
                let at = |i: usize| p.get(i).map(String::as_str).unwrap_or("");
                // Prefix, given, additional, family, suffix.
                structured = [at(3), at(1), at(2), at(0), at(4)]
                    .iter()
                    .flat_map(|s| s.split(','))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
            }
            "NICKNAME" => {
                nickname = split_unescaped(&l.raw_text(), ',')
                    .first()
                    .map(|n| unescape(n).trim().to_owned())
                    .unwrap_or_default();
            }
            "ORG" => card.org = l.parts().into_iter().next().unwrap_or_default(),
            "KIND" | "X-ADDRESSBOOKSERVER-KIND" => {
                card.group = l.text().eq_ignore_ascii_case("group");
            }
            "EMAIL" => {
                let Some(email) = address(&l.text()) else {
                    continue;
                };
                if !seen.insert(email.clone()) {
                    continue;
                }
                let types = l.types();
                let pref = types.iter().any(|t| t == "pref")
                    || l.param("PREF").is_some_and(|p| p.trim() == "1");
                let from_group = l
                    .group
                    .as_deref()
                    .and_then(|g| labels.get(&g.to_ascii_lowercase()))
                    .cloned();
                let label = from_group.unwrap_or_else(|| {
                    types
                        .iter()
                        .find(|t| {
                            !matches!(t.as_str(), "internet" | "pref" | "x400")
                                && !t.starts_with("x-")
                        })
                        .cloned()
                        .unwrap_or_default()
                });
                card.emails.push(CardEmail { email, label, pref });
            }
            "PHOTO" if card.photo.is_none() => card.photo = photo(l),
            _ => {}
        }
    }
    card.name = [formatted, structured, nickname, card.org.clone()]
        .into_iter()
        .find(|n| !n.is_empty())
        .or_else(|| card.emails.first().map(|e| e.email.clone()))
        .unwrap_or_default();
    Some(card)
}

/// The lines of a vCard, unfolded: a line that starts with a space or a
/// tab goes on the one before, and so does the line after a
/// quoted-printable value that ends in "=" (vCard 2.1's soft breaks).
/// Linear in the size of the card, however many pieces a line is in.
fn unfold(text: &str) -> Vec<Line> {
    // Each logical line, and whether its value is quoted-printable
    // (known from its first physical line, which holds its name).
    let mut logical: Vec<(String, bool)> = Vec::new();
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some((last, qp)) = logical.last_mut() {
            // First: a soft break keeps the next line whole, even when it
            // starts with a space.
            if *qp && last.ends_with('=') {
                last.push_str("\r\n");
                last.push_str(raw);
                continue;
            }
            if raw.starts_with([' ', '\t']) {
                last.push_str(&raw[1..]);
                continue;
            }
        }
        if !raw.trim().is_empty() {
            logical.push((raw.to_owned(), soft_break(raw)));
        }
    }
    logical.iter().filter_map(|(l, _)| line(l)).collect()
}

/// Whether a line's value is quoted-printable, so a final "=" carries on:
/// read once, from the line's first piece.
fn soft_break(line: &str) -> bool {
    let head = &line[..colon(line).unwrap_or(line.len())];
    head.to_ascii_uppercase().contains("QUOTED-PRINTABLE")
}

/// Where the name and parameters end: the first ":" outside quotes.
fn colon(line: &str) -> Option<usize> {
    let mut quoted = false;
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ':' if !quoted => return Some(i),
            _ => {}
        }
    }
    None
}

fn line(raw: &str) -> Option<Line> {
    let at = colon(raw)?;
    let (head, value) = (&raw[..at], &raw[at + 1..]);
    let mut pieces = split_quoted(head, ';').into_iter();
    let full = pieces.next()?;
    let (group, name) = match full.rsplit_once('.') {
        Some((g, n)) => (Some(g.trim().to_owned()), n),
        None => (None, full.as_str()),
    };
    let name = name.trim().to_ascii_uppercase();
    if name.is_empty() {
        return None;
    }
    let params = pieces
        .filter(|p| !p.trim().is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (
                k.trim().to_ascii_uppercase(),
                v.trim().trim_matches('"').to_owned(),
            ),
            None => ("TYPE".to_owned(), p.trim().to_owned()),
        })
        .collect();
    Some(Line {
        group,
        name,
        params,
        value: value.to_owned(),
    })
}

/// Splits at `sep` outside double quotes.
fn split_quoted(text: &str, sep: char) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut quoted = false;
    for c in text.chars() {
        if c == '"' {
            quoted = !quoted;
        }
        if c == sep && !quoted {
            out.push(String::new());
        } else {
            out.last_mut().expect("never empty").push(c);
        }
    }
    out
}

/// Splits at `sep` unless escaped with a backslash; escapes are kept for
/// [`unescape`].
fn split_unescaped(text: &str, sep: char) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        let current = out.last_mut().expect("never empty");
        if c == '\\' {
            current.push(c);
            if let Some(next) = chars.next() {
                current.push(next);
            }
        } else if c == sep {
            out.push(String::new());
        } else {
            current.push(c);
        }
    }
    out
}

/// `\n`, `\,`, `\;` and `\\` as the characters they stand for.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// An email address as the card gives it, lowercase; None when it isn't
/// one.
pub(crate) fn address(value: &str) -> Option<String> {
    let value = value.trim();
    let value = match value.get(..7) {
        Some(p) if p.eq_ignore_ascii_case("mailto:") => &value[7..],
        _ => value,
    };
    let email = value.trim().to_lowercase();
    let (local, domain) = email.split_once('@')?;
    let bad = |c: char| c.is_whitespace() || c.is_control() || "<>,;:\"()[]\\".contains(c);
    (!local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && !email.chars().any(bad)
        && email.len() <= 320)
        .then_some(email)
}

/// Apple's labels: "_$!<Work>!$_" is "work", a label of one's own stays.
fn label(raw: &str) -> String {
    match raw
        .strip_prefix("_$!<")
        .and_then(|r| r.strip_suffix(">!$_"))
    {
        Some(standard) => standard.to_lowercase(),
        None => raw.trim().to_owned(),
    }
}

/// The photo inside a card: base64 (`ENCODING=b`, 2.1's `BASE64`) or a
/// `data:` URI. A photo behind a link is never fetched; one larger than
/// [`MAX_PHOTO`] is dropped.
fn photo(l: &Line) -> Option<Vec<u8>> {
    let value = l.value.trim();
    let payload = if let Some(data) = value.strip_prefix("data:") {
        let (meta, payload) = data.split_once(',')?;
        if !meta.to_ascii_lowercase().ends_with(";base64") {
            return None;
        }
        payload
    } else {
        match l.encoding().as_deref() {
            Some("b" | "base64") => value,
            _ => return None,
        }
    };
    // A quick bound before decoding: four characters make three bytes.
    if payload.len() / 4 * 3 > MAX_PHOTO + 3 {
        return None;
    }
    let compact: Vec<u8> = payload
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    let bytes = encodify::base64::MIME.decode(&compact).ok()?;
    (!bytes.is_empty() && bytes.len() <= MAX_PHOTO).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emails(card: &Card) -> Vec<(&str, &str, bool)> {
        card.emails
            .iter()
            .map(|e| (e.email.as_str(), e.label.as_str(), e.pref))
            .collect()
    }

    #[test]
    fn reads_a_vcard_3_from_apple() {
        let card = parse(
            "BEGIN:VCARD\r\nVERSION:3.0\r\nPRODID:-//Apple Inc.//iPhone OS 18.0//EN\r\n\
N:Ferraro;Gianni;;;\r\nFN:Gianni Ferraro\r\nORG:Studio Lumen;Design\r\n\
EMAIL;type=INTERNET;type=WORK;type=pref:Gianni@Ferraro.example\r\n\
item1.EMAIL;type=INTERNET:gianni.ferraro@example.net\r\n\
item1.X-ABLabel:_$!<Home>!$_\r\n\
item2.EMAIL;type=INTERNET:g@club.example\r\nitem2.X-ABLabel:Climbing club\r\n\
UID:4C1D-AB\r\nEND:VCARD\r\n",
        )
        .unwrap();
        assert_eq!(card.name, "Gianni Ferraro");
        assert_eq!(card.org, "Studio Lumen");
        assert_eq!(card.uid.as_deref(), Some("4C1D-AB"));
        assert_eq!(
            emails(&card),
            [
                ("gianni@ferraro.example", "work", true),
                ("gianni.ferraro@example.net", "home", false),
                ("g@club.example", "Climbing club", false),
            ]
        );
        assert!(!card.group);
    }

    #[test]
    fn reads_a_vcard_4_with_a_data_photo_and_folded_lines() {
        use base64::Engine;
        let png = base64::engine::general_purpose::STANDARD.encode([137u8, 80, 78, 71, 1, 2, 3]);
        let (a, b) = png.split_at(4);
        let text = format!(
            "BEGIN:VCARD\nVERSION:4.0\nFN:Giulia\n  Romano\nN:Romano;Giulia;;;\n\
EMAIL;TYPE=home;PREF=1:giulia.romano@example.org\n\
EMAIL;TYPE=work:mailto:G.Romano@Studio.example\n\
PHOTO:data:image/png;base64,{a}\n {b}\nNOTE:Met at the fair\\, 2026\nEND:VCARD\n"
        );
        let card = parse(&text).unwrap();
        assert_eq!(card.name, "Giulia Romano");
        assert_eq!(
            emails(&card),
            [
                ("giulia.romano@example.org", "home", true),
                ("g.romano@studio.example", "work", false),
            ]
        );
        assert_eq!(
            card.photo.as_deref(),
            Some(&[137u8, 80, 78, 71, 1, 2, 3][..])
        );
    }

    #[test]
    fn reads_a_vcard_2_1_in_quoted_printable() {
        let card = parse(
            "BEGIN:VCARD\r\nVERSION:2.1\r\n\
N;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:Ni=C3=A8vre;Ren=C3=A9e;;;\r\n\
FN;CHARSET=ISO-8859-1;ENCODING=QUOTED-PRINTABLE:Ren=E9e Ni=E8vre, the long=\r\n\
\x20name\r\n\
EMAIL;INTERNET;WORK;PREF:renee@example.com\r\n\
EMAIL;HOME:renee.home@example.com\r\n\
PHOTO;ENCODING=BASE64;JPEG:/9j/\r\n\
\x204AA=\r\n\
END:VCARD\r\n",
        )
        .unwrap();
        assert_eq!(card.name, "Renée Nièvre, the long name");
        assert_eq!(
            emails(&card),
            [
                ("renee@example.com", "work", true),
                ("renee.home@example.com", "home", false),
            ]
        );
        assert_eq!(
            card.photo.as_deref(),
            Some(&[0xFF, 0xD8, 0xFF, 0xE0, 0][..])
        );
    }

    #[test]
    fn falls_back_to_the_parts_of_the_name_then_the_rest() {
        let name = |body: &str| {
            parse(&format!("BEGIN:VCARD\n{body}\nEND:VCARD"))
                .unwrap()
                .name
        };
        assert_eq!(
            name("N:Bassi;Giorgio;Maria;Dr.;Jr."),
            "Dr. Giorgio Maria Bassi Jr."
        );
        assert_eq!(name("NICKNAME:Gio,G"), "Gio");
        assert_eq!(name("ORG:Studio\\; Lumen;Design"), "Studio; Lumen");
        assert_eq!(name("EMAIL:x@example.com"), "x@example.com");
        assert_eq!(name("NOTE:nothing"), "");
    }

    #[test]
    fn escapes_are_read() {
        let card = parse("BEGIN:VCARD\nFN:Rossi\\, Mario\\nSecond\\\\line\nEND:VCARD").unwrap();
        assert_eq!(card.name, "Rossi, Mario\nSecond\\line");
    }

    #[test]
    fn groups_are_recognized() {
        for kind in ["KIND:group", "X-ADDRESSBOOKSERVER-KIND:group"] {
            let card = parse(&format!("BEGIN:VCARD\nFN:Family\n{kind}\nEND:VCARD")).unwrap();
            assert!(card.group, "{kind}");
        }
    }

    #[test]
    fn photos_behind_links_are_never_taken_and_large_ones_are_dropped() {
        for line in [
            "PHOTO;VALUE=uri:https://tracker.example/p.jpg",
            "PHOTO:https://tracker.example/p.jpg",
            "PHOTO;VALUE=URL;TYPE=JPEG:http://tracker.example/p.jpg",
            "PHOTO:data:image/png,%89PNG",
        ] {
            let card = parse(&format!("BEGIN:VCARD\nFN:X\n{line}\nEND:VCARD")).unwrap();
            assert_eq!(card.photo, None, "{line}");
        }
        let large = "A".repeat(MAX_PHOTO / 3 * 4 + 400);
        let card = parse(&format!(
            "BEGIN:VCARD\nFN:X\nPHOTO;ENCODING=b:{large}\nEND:VCARD"
        ))
        .unwrap();
        assert_eq!(card.photo, None);
    }

    #[test]
    fn bad_addresses_and_duplicates_are_left_out() {
        let card = parse(
            "BEGIN:VCARD\nFN:X\nEMAIL:not an address\nEMAIL:@example.com\nEMAIL:a@\n\
EMAIL:a@b@example.com\nEMAIL:ok@example.com\nEMAIL;TYPE=work:OK@example.com\nEND:VCARD",
        )
        .unwrap();
        assert_eq!(emails(&card), [("ok@example.com", "", false)]);
    }

    #[test]
    fn no_card_no_answer_and_large_cards_are_not_read() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("FN:no begin"), None);
        let large = format!("BEGIN:VCARD\nNOTE:{}\nEND:VCARD", "x".repeat(MAX_CARD));
        assert_eq!(parse(&large), None);
        // Only the first card of several.
        let two = parse("BEGIN:VCARD\nFN:One\nEND:VCARD\nBEGIN:VCARD\nFN:Two\nEND:VCARD").unwrap();
        assert_eq!(two.name, "One");
        // A card cut short still gives what it has.
        assert_eq!(parse("\u{feff}BEGIN:VCARD\nFN:Cut").unwrap().name, "Cut");
    }

    #[test]
    fn garbled_cards_never_panic() {
        let sample = "BEGIN:VCARD\r\nVERSION:2.1\r\nN;ENCODING=QUOTED-PRINTABLE;CHARSET=UTF-8:=C3=A8=\r\nFN:\"a;b\":c\r\n\
item1.EMAIL;TYPE=\"a,b\":x@example.com\r\nitem1.X-ABLabel:_$!<\r\nPHOTO;ENCODING=b:@@@@\r\nPHOTO:data:;base64\r\nEND:VCARD\r\n";
        for cut in 0..sample.len() {
            if sample.is_char_boundary(cut) {
                let _ = parse(&sample[..cut]);
                let _ = parse(&sample[cut..]);
            }
        }
        for junk in [
            "\\",
            ":",
            ";;;:",
            ".:",
            "a.:b",
            "BEGIN:VCARD\n.EMAIL:x@y",
            "BEGIN:VCARD\nN:\\",
        ] {
            let _ = parse(junk);
        }
    }

    /// Cards built to be as slow as they can within [`MAX_CARD`]: each
    /// must be read in well under the time a quadratic reader would take.
    #[test]
    fn hostile_cards_are_read_in_linear_time() {
        let started = std::time::Instant::now();
        // One quoted-printable line in hundreds of thousands of pieces.
        let mut qp = String::from("BEGIN:VCARD\r\nNOTE;ENCODING=QUOTED-PRINTABLE:");
        while qp.len() < MAX_CARD - 100 {
            qp.push_str("a=\r\n");
        }
        qp.push_str("b\r\nFN:Long\r\nEND:VCARD\r\n");
        assert_eq!(parse(&qp).unwrap().name, "Long");
        // One line folded as finely as it can be.
        let mut folded = String::from("BEGIN:VCARD\nFN:x");
        while folded.len() < MAX_CARD - 100 {
            folded.push_str("\n y");
        }
        folded.push_str("\nEND:VCARD\n");
        assert!(parse(&folded).unwrap().name.len() > 300_000);
        // As many addresses and labels as fit, each different.
        let mut many = String::from("BEGIN:VCARD\nFN:Many\n");
        let mut i = 0;
        while many.len() < MAX_CARD - 200 {
            many.push_str(&format!(
                "item{i}.EMAIL:a{i}@example.com\nitem{i}.X-ABLabel:L{i}\nEMAIL:a{i}@example.com\n"
            ));
            i += 1;
        }
        many.push_str("END:VCARD\n");
        let card = parse(&many).unwrap();
        assert_eq!(card.emails.len(), i);
        assert_eq!(card.emails[i - 1].label, format!("L{}", i - 1));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn apple_labels_match_their_group_whatever_its_case() {
        let card = parse(
            "BEGIN:VCARD\nFN:X\nITEM1.EMAIL:x@example.com\nitem1.X-ABLabel:First\nitem1.X-ABLabel:Second\nEND:VCARD",
        )
        .unwrap();
        assert_eq!(card.emails[0].label, "First");
    }
}
