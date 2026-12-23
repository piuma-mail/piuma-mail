//! Folder names: which folder has which job, the tree the app shows, and
//! modified UTF-7.

use std::borrow::Cow;
use std::collections::HashSet;

use async_imap::types::NameAttribute;

/// Folders with a job, found by their RFC 6154 marker or a usual name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FolderRole {
    Sent,
    Archive,
    Trash,
    Drafts,
    /// Mail put away until a time (`\Snoozed`, as Fastmail marks it).
    Snoozed,
    /// Spam (`\Junk`), for Report spam. Never made when missing.
    Junk,
}

impl FolderRole {
    /// The jobs the person can give a folder of their choice, when the
    /// server's marks and the usual names got it wrong.
    pub const CHOOSABLE: [FolderRole; 5] = [
        FolderRole::Sent,
        FolderRole::Drafts,
        FolderRole::Trash,
        FolderRole::Junk,
        FolderRole::Archive,
    ];

    /// How settings name it.
    pub fn tag(self) -> &'static str {
        match self {
            FolderRole::Sent => "sent",
            FolderRole::Archive => "archive",
            FolderRole::Trash => "trash",
            FolderRole::Drafts => "drafts",
            FolderRole::Snoozed => "snoozed",
            FolderRole::Junk => "junk",
        }
    }

    pub fn from_tag(tag: &str) -> Option<Self> {
        [
            FolderRole::Sent,
            FolderRole::Archive,
            FolderRole::Trash,
            FolderRole::Drafts,
            FolderRole::Snoozed,
            FolderRole::Junk,
        ]
        .into_iter()
        .find(|r| r.tag() == tag)
    }

    pub(super) fn markers(self) -> (NameAttribute<'static>, &'static [&'static str]) {
        match self {
            FolderRole::Sent => (
                NameAttribute::Sent,
                &[
                    "Sent",
                    "Sent Items",
                    "Sent Messages",
                    "INBOX.Sent",
                    "Posta inviata",
                ],
            ),
            FolderRole::Archive => (
                NameAttribute::Archive,
                &["Archive", "Archives", "INBOX.Archive", "Archivio"],
            ),
            FolderRole::Drafts => (
                NameAttribute::Drafts,
                &["Drafts", "Draft", "INBOX.Drafts", "Bozze"],
            ),
            FolderRole::Trash => (
                NameAttribute::Trash,
                &[
                    "Trash",
                    "Deleted Items",
                    "Deleted Messages",
                    "INBOX.Trash",
                    "Cestino",
                ],
            ),
            FolderRole::Snoozed => (
                NameAttribute::Extension(Cow::Borrowed("\\Snoozed")),
                &["Snoozed", "INBOX.Snoozed"],
            ),
            FolderRole::Junk => (
                NameAttribute::Junk,
                &[
                    "Junk",
                    "Spam",
                    "Junk E-mail",
                    "INBOX.Junk",
                    "INBOX.Spam",
                    "Posta indesiderata",
                ],
            ),
        }
    }
}

/// A folder as LIST names it.
#[derive(Debug, Clone)]
pub(crate) struct Listed {
    pub(crate) name: String,
    pub(crate) delimiter: Option<String>,
    pub(crate) selectable: bool,
    pub(crate) subscribed: bool,
}

/// Folders with a job the app already shows, or that hold no mail of
/// their own: they stay out of the account's folder list.
pub(super) fn is_special(a: &NameAttribute<'_>) -> bool {
    matches!(
        a,
        NameAttribute::All
            | NameAttribute::Archive
            | NameAttribute::Drafts
            | NameAttribute::Flagged
            | NameAttribute::Junk
            | NameAttribute::Sent
            | NameAttribute::Trash
    )
}

/// What people read for a folder: its whole path, decoded, without a
/// leading INBOX on servers that keep everything under it.
pub(super) fn shown_name(n: &async_imap::types::Name) -> String {
    let name = n.name();
    let shown = match n.delimiter() {
        Some(d) if !d.is_empty() && inside_inbox(name) => {
            crate::guard::strip_prefix_ci(name, "INBOX")
                .and_then(|rest| rest.strip_prefix(d))
                .unwrap_or(name)
        }
        _ => name,
    };
    utf7_decode(shown)
}

/// Usual names of the spam folder, for servers that don't mark it.
const JUNK: &[&str] = &["Junk", "Spam", "Junk E-mail", "Posta indesiderata"];

/// The account's own folders in tree order: not the inbox, not the ones
/// in `skip`, not spam. Servers that keep everything under INBOX
/// ("INBOX.Clients") show it as a top folder; a parent the server doesn't
/// list is added, as a folder that only holds others.
pub(crate) fn own_folders(listed: &[Listed], skip: &HashSet<String>) -> Vec<crate::AccountFolder> {
    let mut by_path: std::collections::BTreeMap<Vec<String>, crate::AccountFolder> =
        Default::default();
    for l in listed {
        if l.name.eq_ignore_ascii_case("INBOX") || skip.contains(&l.name) {
            continue;
        }
        let mut parts: Vec<&str> = match &l.delimiter {
            Some(d) if !d.is_empty() => l.name.split(d.as_str()).collect(),
            _ => vec![l.name.as_str()],
        };
        if parts.len() > 1 && parts[0].eq_ignore_ascii_case("INBOX") {
            parts.remove(0);
        }
        if parts.len() == 1 && JUNK.iter().any(|j| j.eq_ignore_ascii_case(parts[0])) {
            continue;
        }
        let key =
            |n: usize| -> Vec<String> { parts[..n].iter().map(|p| p.to_lowercase()).collect() };
        for depth in 1..parts.len() {
            let prefix = parts[..depth].join(l.delimiter.as_deref().unwrap_or_default());
            by_path.entry(key(depth)).or_insert(crate::AccountFolder {
                mailbox: prefix,
                name: utf7_decode(parts[depth - 1]),
                depth: depth as u32 - 1,
                selectable: false,
                unread: 0,
                total: 0,
                subscribed: true,
                delimiter: l.delimiter.clone().unwrap_or_default(),
            });
        }
        by_path.insert(
            key(parts.len()),
            crate::AccountFolder {
                mailbox: l.name.clone(),
                name: utf7_decode(parts[parts.len() - 1]),
                depth: parts.len() as u32 - 1,
                selectable: l.selectable,
                unread: 0,
                total: 0,
                subscribed: l.subscribed,
                delimiter: l.delimiter.clone().unwrap_or_default(),
            },
        );
    }
    by_path.into_values().collect()
}

/// The folder for a role among the account's folders: the one marked for
/// it (RFC 6154), else one with a usual name.
/// Where a new folder goes: under INBOX on servers that keep every
/// folder there ("INBOX.Snoozed"), else at the top.
/// A folder name as IMAP writes it (RFC 3501, modified UTF-7): "Città"
/// is "Citt&AOA-".
pub fn utf7_encode(name: &str) -> String {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD_NO_PAD;
    let mut out = String::new();
    let mut run: Vec<u16> = Vec::new();
    let flush = |run: &mut Vec<u16>, out: &mut String| {
        if run.is_empty() {
            return;
        }
        let bytes: Vec<u8> = run.iter().flat_map(|u| u.to_be_bytes()).collect();
        out.push('&');
        out.push_str(&b64.encode(bytes).replace('/', ","));
        out.push('-');
        run.clear();
    };
    for c in name.chars() {
        if (' '..='~').contains(&c) {
            flush(&mut run, &mut out);
            out.push(c);
            if c == '&' {
                out.push('-');
            }
        } else {
            let mut buf = [0u16; 2];
            run.extend_from_slice(c.encode_utf16(&mut buf));
        }
    }
    flush(&mut run, &mut out);
    out
}

/// A folder name from IMAP's modified UTF-7, as people read it; left as
/// it is when it isn't valid.
pub fn utf7_decode(name: &str) -> String {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD_NO_PAD;
    let mut out = String::new();
    let mut rest = name;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('-') else {
            return name.to_owned();
        };
        let chunk = &after[..end];
        if chunk.is_empty() {
            out.push('&');
        } else {
            let Ok(bytes) = b64.decode(chunk.replace(',', "/")) else {
                return name.to_owned();
            };
            if bytes.len() % 2 != 0 {
                return name.to_owned();
            }
            let units: Vec<u16> = bytes
                .chunks(2)
                .map(|p| u16::from_be_bytes([p[0], p[1]]))
                .collect();
            match String::from_utf16(&units) {
                Ok(s) => out.push_str(&s),
                Err(_) => return name.to_owned(),
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// The sync space's folder among `names`: at the top, or under INBOX on
/// servers that keep every folder there (Aruba, many cPanel hosts).
pub(super) fn space_folder_in(names: &[async_imap::types::Name]) -> Option<String> {
    names
        .iter()
        .map(|n| n.name())
        .find(|name| is_space_folder(name))
        .map(str::to_owned)
}

/// "Piuma Sync", or "INBOX.Piuma Sync" and the like.
pub(crate) fn is_space_folder(name: &str) -> bool {
    let f = crate::space::FOLDER;
    name == f
        || (name.len() == 6 + f.len()
            && name.is_char_boundary(5)
            && name[..5].eq_ignore_ascii_case("INBOX")
            && name.ends_with(f))
}

/// "INBOX.Work" and the like: a name under INBOX, as the server sent it
/// (raw UTF-8 from some), compared without cutting a character.
pub(crate) fn inside_inbox(name: &str) -> bool {
    name.len() > 6 && crate::guard::strip_prefix_ci(name, "INBOX").is_some()
}

pub(super) fn new_folder_name(names: &[async_imap::types::Name], base: &str) -> String {
    let under_inbox = |n: &&async_imap::types::Name| {
        let name = n.name();
        inside_inbox(name) && n.delimiter().is_some()
    };
    let others: Vec<_> = names
        .iter()
        .filter(|n| !n.name().eq_ignore_ascii_case("INBOX"))
        .collect();
    match others.first() {
        Some(first) if others.iter().all(under_inbox) => {
            format!("INBOX{}{base}", first.delimiter().unwrap_or("."))
        }
        _ => base.to_owned(),
    }
}

pub(super) fn pick_folder(names: &[async_imap::types::Name], role: FolderRole) -> Option<String> {
    let listed: Vec<(&str, &[NameAttribute<'_>])> =
        names.iter().map(|n| (n.name(), n.attributes())).collect();
    pick_named(&listed, role)
}

/// [`pick_folder`] on names and their attributes.
pub(super) fn pick_named(
    names: &[(&str, &[NameAttribute<'_>])],
    role: FolderRole,
) -> Option<String> {
    let (attribute, usual) = role.markers();
    if let Some((name, _)) = names.iter().find(|(_, a)| a.contains(&attribute)) {
        return Some((*name).to_owned());
    }
    usual.iter().find_map(|usual| {
        names
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(usual))
            .map(|(name, _)| (*name).to_owned())
    })
}
