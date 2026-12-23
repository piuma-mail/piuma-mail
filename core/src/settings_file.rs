//! Settings in a file, to set up Piuma on another computer or keep a
//! copy: the accounts' servers, usernames and names, the signatures and
//! the appearance. Never a password, token or key: those stay in the
//! system keychain, and an imported account asks for its sign-in again.
//!
//! The file is JSON with a format name and a version. A newer version
//! than this one reads is refused rather than half understood. Read back,
//! the file is untrusted: sizes are capped, unknown values fall back to
//! the defaults, and an account's settings only fill the add-account form,
//! where the person sees them before anything connects.

use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::groups::{AddressGroup, GroupAddress};
use crate::model::{AccountId, AccountKind, Security, Server};
use crate::signature::{Accent, Signature, Template};
use crate::store::{MessageTemplate, Store, StoreError};

/// What the file says it is.
pub const FORMAT: &str = "piuma-settings";
/// The version written, and the newest read.
pub const VERSION: u32 = 1;
/// The largest settings file read.
pub const FILE_MAX: u64 = 4 * 1024 * 1024;
/// Most accounts, signatures, groups, templates or labels read from one file.
const ITEMS_MAX: usize = 100;
/// Longest single-line text value kept.
const TEXT_MAX: usize = 2_000;
/// Longest multi-line template body kept.
const BODY_MAX: usize = 20_000;

#[derive(Debug, thiserror::Error)]
pub enum SettingsFileError {
    #[error("the file is not a Piuma settings file")]
    NotSettings,
    #[error("the file was made by a newer Piuma (version {0})")]
    Newer(u32),
    #[error("the file is too large")]
    TooLarge,
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// The whole file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsFile {
    pub format: String,
    pub version: u32,
    #[serde(default)]
    pub accounts: Vec<AccountSettings>,
    #[serde(default)]
    pub signatures: Vec<SignatureSettings>,
    #[serde(default)]
    pub appearance: Option<Appearance>,
    #[serde(default)]
    pub groups: Vec<GroupSettings>,
    #[serde(default)]
    pub templates: Vec<TemplateSettings>,
    #[serde(default)]
    pub labels: Vec<LabelSettings>,
}

fn default_true() -> bool {
    true
}

/// One address belonging to an account group.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupAddressSettings {
    /// The email address of the account this address belongs to.
    pub account: String,
    /// The address itself (the account's own address or an alias).
    pub email: String,
}

/// An account group (`AddressGroup`), referencing accounts by email and
/// optional default signature by label.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupSettings {
    pub name: String,
    #[serde(default)]
    pub color: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    #[serde(default)]
    pub send_from: String,
    #[serde(default)]
    pub separate_inbox: bool,
    #[serde(default = "default_true")]
    pub notify: bool,
    #[serde(default)]
    pub addresses: Vec<GroupAddressSettings>,
}

/// A compose message template (`MessageTemplate`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateSettings {
    pub name: String,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub body: String,
}

/// A label (`Label`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelSettings {
    pub name: String,
    #[serde(default)]
    pub color: String,
}

/// One account, without its password.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSettings {
    pub email: String,
    /// What the account is called in the app.
    #[serde(default)]
    pub name: String,
    /// The person's name in From.
    #[serde(default)]
    pub sender_name: String,
    #[serde(default)]
    pub color: String,
    /// `imap` or `jmap`.
    pub kind: String,
    #[serde(default)]
    pub username: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imap: Option<ServerSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smtp: Option<ServerSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jmap_url: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerSettings {
    pub host: String,
    pub port: u16,
    /// `tls` or `starttls`.
    pub security: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignatureSettings {
    /// The address of the account it belongs to.
    pub account: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub template: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub company: String,
    #[serde(default)]
    pub phone: String,
    #[serde(default)]
    pub website: String,
    #[serde(default)]
    pub accent: String,
    /// The logo, base64.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(default)]
    pub for_new: bool,
    #[serde(default)]
    pub for_replies: bool,
}

/// Settings › Appearance, as the setting keys hold it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Appearance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_lines: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translate_into: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_original: Option<bool>,
}

const THEME: &str = "appearance.theme";
const COMPACT: &str = "appearance.compact";
const PREVIEW_LINES: &str = "appearance.preview_lines";
const TRANSLATE_INTO: &str = "appearance.translate_into";
const LANGUAGE: &str = "appearance.language";
const OPEN_IN: &str = "appearance.open_in";

fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{061C}'
    )
}

/// A value cleaned for showing: no control characters and no marks that
/// turn the direction of the text around it (embeddings, overrides,
/// isolates, and the left-to-right, right-to-left and Arabic letter marks).
fn text(s: &str) -> String {
    s.chars()
        .filter(|&c| !c.is_control() && !is_bidi_control(c))
        .take(TEXT_MAX)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Like [`text`], preserving newlines and tabs for multi-line template bodies.
fn multiline_text(s: &str) -> String {
    s.replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|&c| (c == '\n' || c == '\t' || !c.is_control()) && !is_bidi_control(c))
        .take(BODY_MAX)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn hex_color(s: &str) -> String {
    Some(text(s))
        .filter(|c| {
            c.len() == 7 && c.starts_with('#') && c[1..].bytes().all(|b| b.is_ascii_hexdigit())
        })
        .unwrap_or_default()
}

/// A signature's website: a bare name (`studio.example`, linked as
/// https) or an http(s) address with a host and no user name; anything
/// else (`javascript:`, `file:`) is left out.
fn website(s: &str) -> String {
    let w = text(s);
    if w.is_empty() || w.chars().any(char::is_whitespace) {
        return String::new();
    }
    let full = if w.contains("://") {
        w.clone()
    } else {
        format!("https://{w}")
    };
    let ok = url::Url::parse(&full).is_ok_and(|u| {
        matches!(u.scheme(), "http" | "https")
            && u.host_str().is_some_and(|h| !h.is_empty())
            && u.username().is_empty()
            && u.password().is_none()
    });
    if ok {
        w
    } else {
        String::new()
    }
}

/// A JMAP session address: https, with a host and no user name or
/// password in it.
fn jmap_url(s: &str) -> Option<String> {
    let u = text(s);
    let parsed = url::Url::parse(&u).ok()?;
    (parsed.scheme() == "https"
        && parsed.host_str().is_some_and(|h| !h.is_empty())
        && parsed.username().is_empty()
        && parsed.password().is_none())
    .then_some(u)
}

/// A language code as the app keeps them: two or three letters.
fn language(s: &str) -> Option<String> {
    let s = s.trim().to_ascii_lowercase();
    (2..=3)
        .contains(&s.len())
        .then_some(())
        .and(s.bytes().all(|b| b.is_ascii_lowercase()).then_some(s))
}

fn server(s: &Server) -> ServerSettings {
    ServerSettings {
        host: s.host.clone(),
        port: s.port,
        security: s.security.tag().to_owned(),
    }
}

/// Everything there is to write, from the store.
pub fn collect(store: &Store) -> Result<SettingsFile, StoreError> {
    let accounts = store.accounts()?;
    let signatures = store.signatures()?;
    let email_of = |id: AccountId| {
        accounts
            .iter()
            .find(|a| a.id == id)
            .map(|a| a.email.clone())
    };
    let sig_label_of = |id: i64| {
        signatures
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.label.clone())
    };
    let setting = |k: &str| store.setting(k).ok().flatten().filter(|v| !v.is_empty());
    Ok(SettingsFile {
        format: FORMAT.into(),
        version: VERSION,
        accounts: accounts
            .iter()
            .map(|a| match &a.kind {
                AccountKind::Imap {
                    imap,
                    smtp,
                    username,
                } => AccountSettings {
                    email: a.email.clone(),
                    name: a.name.clone(),
                    sender_name: a.sender_name.clone(),
                    color: a.color.clone(),
                    kind: "imap".into(),
                    username: username.clone(),
                    imap: Some(server(imap)),
                    smtp: Some(server(smtp)),
                    jmap_url: None,
                },
                AccountKind::Jmap {
                    session_url,
                    username,
                } => AccountSettings {
                    email: a.email.clone(),
                    name: a.name.clone(),
                    sender_name: a.sender_name.clone(),
                    color: a.color.clone(),
                    kind: "jmap".into(),
                    username: username.clone(),
                    imap: None,
                    smtp: None,
                    jmap_url: Some(session_url.clone()),
                },
            })
            .collect(),
        signatures: signatures
            .iter()
            .filter_map(|s| {
                Some(SignatureSettings {
                    account: email_of(s.account)?,
                    label: s.label.clone(),
                    template: s.template.tag().into(),
                    name: s.name.clone(),
                    role: s.role.clone(),
                    company: s.company.clone(),
                    phone: s.phone.clone(),
                    website: s.website.clone(),
                    accent: s.accent.tag().into(),
                    logo: s
                        .logo
                        .as_ref()
                        .map(|l| base64::engine::general_purpose::STANDARD.encode(&l.data)),
                    for_new: s.for_new,
                    for_replies: s.for_replies,
                })
            })
            .collect(),
        appearance: Some(Appearance {
            theme: setting(THEME),
            compact: setting(COMPACT).map(|v| v == "true"),
            preview_lines: setting(PREVIEW_LINES).and_then(|v| v.parse().ok()),
            translate_into: setting(TRANSLATE_INTO),
            language: setting(LANGUAGE),
            open_original: setting(OPEN_IN).map(|v| v == "original"),
        }),
        groups: store
            .address_groups()?
            .into_iter()
            .map(|g| GroupSettings {
                name: g.name,
                color: g.color,
                signature: g.signature.and_then(sig_label_of),
                send_from: g.send_from,
                separate_inbox: g.separate_inbox,
                notify: g.notify,
                addresses: g
                    .addresses
                    .into_iter()
                    .filter_map(|a| {
                        Some(GroupAddressSettings {
                            account: email_of(a.account)?,
                            email: a.email,
                        })
                    })
                    .collect(),
            })
            .collect(),
        templates: store
            .message_templates()?
            .into_iter()
            .map(|t| TemplateSettings {
                name: t.name,
                subject: t.subject,
                body: t.body,
            })
            .collect(),
        labels: store
            .labels()?
            .into_iter()
            .map(|l| LabelSettings {
                name: l.name,
                color: l.color,
            })
            .collect(),
    })
}

/// The file's text: pretty JSON.
pub fn write(file: &SettingsFile) -> String {
    serde_json::to_string_pretty(file).unwrap_or_default()
}

/// Reads a settings file's bytes, cleaned: unknown kinds and servers
/// without a host are left out, values are trimmed and capped.
pub fn read(data: &[u8]) -> Result<SettingsFile, SettingsFileError> {
    if data.len() as u64 > FILE_MAX {
        return Err(SettingsFileError::TooLarge);
    }
    let mut file: SettingsFile =
        serde_json::from_slice(data).map_err(|_| SettingsFileError::NotSettings)?;
    if file.format != FORMAT {
        return Err(SettingsFileError::NotSettings);
    }
    if file.version == 0 {
        return Err(SettingsFileError::NotSettings);
    }
    if file.version > VERSION {
        return Err(SettingsFileError::Newer(file.version));
    }
    let clean_server = |s: Option<ServerSettings>| {
        s.map(|s| ServerSettings {
            host: text(&s.host)
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect(),
            port: s.port,
            // Never plain text from a file: the form starts encrypted.
            security: if s.security == "starttls" {
                "starttls".into()
            } else {
                "tls".into()
            },
        })
        .filter(|s| !s.host.is_empty() && s.port != 0)
    };
    file.accounts = file
        .accounts
        .into_iter()
        .take(ITEMS_MAX)
        .filter_map(|a| {
            let email = text(&a.email);
            if !email.contains('@') {
                return None;
            }
            let base = AccountSettings {
                email,
                name: text(&a.name),
                sender_name: text(&a.sender_name),
                color: hex_color(&a.color),
                kind: a.kind.clone(),
                username: text(&a.username),
                imap: None,
                smtp: None,
                jmap_url: None,
            };
            match a.kind.as_str() {
                "imap" => Some(AccountSettings {
                    imap: clean_server(a.imap),
                    smtp: clean_server(a.smtp),
                    ..base
                }),
                "jmap" => Some(AccountSettings {
                    jmap_url: a.jmap_url.as_deref().and_then(jmap_url),
                    ..base
                }),
                _ => None,
            }
        })
        .collect();
    file.signatures = file
        .signatures
        .into_iter()
        .take(ITEMS_MAX)
        .map(|s| SignatureSettings {
            account: text(&s.account),
            label: text(&s.label),
            template: Template::from_tag(&s.template).tag().into(),
            name: text(&s.name),
            role: text(&s.role),
            company: text(&s.company),
            phone: text(&s.phone),
            website: website(&s.website),
            accent: Accent::from_tag(&s.accent).tag().into(),
            logo: s.logo,
            for_new: s.for_new,
            for_replies: s.for_replies,
        })
        .collect();
    file.appearance = file.appearance.map(|a| Appearance {
        theme: a
            .theme
            .filter(|t| matches!(t.as_str(), "light" | "dark" | "automatic")),
        compact: a.compact,
        preview_lines: a.preview_lines.filter(|n| matches!(n, 1 | 2)),
        translate_into: a.translate_into.as_deref().and_then(language),
        language: a.language.as_deref().and_then(language),
        // A file may turn the original view off, never on: opening
        // layouts as sent is the person's choice on this device.
        open_original: a.open_original.filter(|on| !on),
    });
    file.groups = file
        .groups
        .into_iter()
        .take(ITEMS_MAX)
        .filter_map(|g| {
            let name = text(&g.name);
            if name.is_empty() {
                return None;
            }
            let send_from = text(&g.send_from);
            let send_from = if send_from.contains('@') {
                send_from
            } else {
                String::new()
            };
            Some(GroupSettings {
                name,
                color: hex_color(&g.color),
                signature: g.signature.map(|s| text(&s)).filter(|s| !s.is_empty()),
                send_from,
                separate_inbox: g.separate_inbox,
                notify: g.notify,
                addresses: g
                    .addresses
                    .into_iter()
                    .take(ITEMS_MAX)
                    .filter_map(|a| {
                        let account = text(&a.account);
                        let email = text(&a.email);
                        (account.contains('@') && email.contains('@'))
                            .then_some(GroupAddressSettings { account, email })
                    })
                    .collect(),
            })
        })
        .collect();
    file.templates = file
        .templates
        .into_iter()
        .take(ITEMS_MAX)
        .filter_map(|t| {
            let name = text(&t.name);
            if name.is_empty() {
                return None;
            }
            Some(TemplateSettings {
                name,
                subject: text(&t.subject),
                body: multiline_text(&t.body),
            })
        })
        .collect();
    file.labels = file
        .labels
        .into_iter()
        .take(ITEMS_MAX)
        .filter_map(|l| {
            let name = text(&l.name);
            if name.is_empty() {
                return None;
            }
            let color = text(&l.color).to_ascii_lowercase();
            let color = if crate::label::COLORS.contains(&color.as_str()) {
                color
            } else {
                String::new()
            };
            Some(LabelSettings { name, color })
        })
        .collect();
    Ok(file)
}

/// Puts the file's appearance into the store.
pub fn apply_appearance(store: &Store, a: &Appearance) -> Result<(), StoreError> {
    if let Some(t) = &a.theme {
        store.set_setting(THEME, t)?;
    }
    if let Some(c) = a.compact {
        store.set_setting(COMPACT, if c { "true" } else { "false" })?;
    }
    if let Some(n) = a.preview_lines {
        store.set_setting(PREVIEW_LINES, &n.to_string())?;
    }
    if let Some(l) = &a.translate_into {
        store.set_setting(TRANSLATE_INTO, l)?;
    }
    if let Some(l) = &a.language {
        store.set_setting(LANGUAGE, l)?;
    }
    // Only ever lowered (see [`read`]).
    if a.open_original == Some(false) {
        store.set_setting(OPEN_IN, "clean")?;
    }
    Ok(())
}

/// Adds the file's signatures of the accounts this device has, leaving
/// out any whose account already has a signature with that label (so
/// applying the file again changes nothing). Returns how many were added
/// and how many wait for an account not added yet.
pub fn apply_signatures(store: &mut Store, file: &SettingsFile) -> Result<(u32, u32), StoreError> {
    let accounts = store.accounts()?;
    let mut existing = store.signatures()?;
    let (mut added, mut waiting) = (0, 0);
    for s in &file.signatures {
        let Some(account) = accounts
            .iter()
            .find(|a| a.email.eq_ignore_ascii_case(&s.account))
        else {
            waiting += 1;
            continue;
        };
        if existing
            .iter()
            .any(|e| e.account == account.id && e.label == s.label)
        {
            continue;
        }
        let logo = s
            .logo
            .as_deref()
            .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
            .and_then(|data| crate::signature::shrink_logo(&data).ok());
        let signature = Signature {
            id: 0,
            account: account.id,
            label: s.label.clone(),
            template: Template::from_tag(&s.template),
            name: s.name.clone(),
            role: s.role.clone(),
            company: s.company.clone(),
            phone: s.phone.clone(),
            website: s.website.clone(),
            accent: Accent::from_tag(&s.accent),
            logo,
            for_new: s.for_new,
            for_replies: s.for_replies,
        };
        let id = store.save_signature(&signature)?;
        existing.push(Signature { id, ..signature });
        added += 1;
    }
    Ok((added, waiting))
}

/// Adds or updates the file's account groups for accounts present on this
/// device. When a group already exists by name (case-insensitive), merges any
/// newly available account addresses (and missing signature) into it so
/// re-importing after adding more accounts completes partial groups. Returns
/// `(added_or_updated, waiting)` where `waiting` counts groups that still have
/// addresses belonging to accounts not added on this device yet.
pub fn apply_groups(store: &mut Store, file: &SettingsFile) -> Result<(u32, u32), StoreError> {
    let accounts = store.accounts()?;
    let signatures = store.signatures()?;
    let mut existing = store.address_groups()?;
    let (mut added, mut waiting) = (0, 0);
    for g in &file.groups {
        let mut resolved = Vec::new();
        let mut missing_accounts = 0usize;
        for a in &g.addresses {
            if let Some(acc) = accounts
                .iter()
                .find(|m| m.email.eq_ignore_ascii_case(&a.account))
            {
                let email = a.email.trim().to_lowercase();
                if !email.eq_ignore_ascii_case(&acc.email) {
                    store.add_alias(acc.id, &email)?;
                }
                if !resolved
                    .iter()
                    .any(|r: &GroupAddress| r.account == acc.id && r.email == email)
                {
                    resolved.push(GroupAddress {
                        account: acc.id,
                        email,
                    });
                }
            } else {
                missing_accounts += 1;
            }
        }
        if let Some(pos) = existing
            .iter()
            .position(|e| e.name.eq_ignore_ascii_case(&g.name))
        {
            if missing_accounts > 0 {
                waiting += 1;
            }
            let mut merged = existing[pos].clone();
            let mut changed = false;
            for addr in resolved {
                if !merged
                    .addresses
                    .iter()
                    .any(|e| e.account == addr.account && e.email.eq_ignore_ascii_case(&addr.email))
                {
                    merged.addresses.push(addr);
                    changed = true;
                }
            }
            if merged.signature.is_none() {
                if let Some(sig_id) = g.signature.as_deref().and_then(|label| {
                    signatures
                        .iter()
                        .find(|s| {
                            s.label == label
                                && (merged.addresses.is_empty()
                                    || merged.addresses.iter().any(|a| a.account == s.account))
                        })
                        .map(|s| s.id)
                }) {
                    merged.signature = Some(sig_id);
                    changed = true;
                }
            }
            if changed {
                store.save_address_group(&merged)?;
                existing[pos] = merged;
                added += 1;
            }
            continue;
        }
        if !g.addresses.is_empty() && resolved.is_empty() {
            waiting += 1;
            continue;
        }
        if missing_accounts > 0 {
            waiting += 1;
        }
        let signature = g.signature.as_deref().and_then(|label| {
            signatures
                .iter()
                .find(|s| {
                    s.label == label
                        && (resolved.is_empty() || resolved.iter().any(|a| a.account == s.account))
                })
                .map(|s| s.id)
        });
        let group = AddressGroup {
            id: 0,
            name: g.name.clone(),
            color: g.color.clone(),
            signature,
            send_from: g.send_from.clone(),
            separate_inbox: g.separate_inbox,
            notify: g.notify,
            addresses: resolved,
        };
        let id = store.save_address_group(&group)?;
        existing.push(AddressGroup { id, ..group });
        added += 1;
    }
    Ok((added, waiting))
}

/// Adds the file's compose templates that aren't already present by name
/// (case-insensitive). Returns how many were added.
pub fn apply_templates(store: &Store, file: &SettingsFile) -> Result<u32, StoreError> {
    let mut existing = store.message_templates()?;
    let mut added = 0;
    for t in &file.templates {
        if existing
            .iter()
            .any(|e| e.name.eq_ignore_ascii_case(&t.name))
        {
            continue;
        }
        let template = MessageTemplate {
            id: 0,
            name: t.name.clone(),
            subject: t.subject.clone(),
            body: t.body.clone(),
        };
        let id = store.save_message_template(&template)?;
        existing.push(MessageTemplate { id, ..template });
        added += 1;
    }
    Ok(added)
}

/// Adds the file's labels that aren't already present by name
/// (case-insensitive). Returns how many were added.
pub fn apply_labels(store: &Store, file: &SettingsFile) -> Result<u32, StoreError> {
    let mut existing = store.labels()?;
    let mut added = 0;
    for l in &file.labels {
        if existing
            .iter()
            .any(|e| e.name.eq_ignore_ascii_case(&l.name))
        {
            continue;
        }
        let created = store.add_label(&l.name, &l.color)?;
        existing.push(created);
        added += 1;
    }
    Ok(added)
}

/// An imported account's servers, for the add-account form.
pub fn security_of(s: &ServerSettings) -> Security {
    Security::from_tag(&s.security)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Account;

    fn store_with_accounts() -> Store {
        let store = Store::open_in_memory().unwrap();
        store
            .add_account(&Account {
                id: AccountId(0),
                name: "Work".into(),
                email: "me@example.org".into(),
                sender_name: "Matteo Neri".into(),
                color: "#2F8F83".into(),
                kind: AccountKind::Imap {
                    imap: Server {
                        host: "imap.example.org".into(),
                        port: 993,
                        security: Security::Tls,
                    },
                    smtp: Server {
                        host: "smtp.example.org".into(),
                        port: 587,
                        security: Security::StartTls,
                    },
                    username: "me".into(),
                },
            })
            .unwrap();
        store
            .add_account(&Account {
                id: AccountId(0),
                name: "Fastmail".into(),
                email: "me@fastmail.example".into(),
                sender_name: String::new(),
                color: "#C0603C".into(),
                kind: AccountKind::Jmap {
                    session_url: "https://api.fastmail.example/jmap/session".into(),
                    username: "me@fastmail.example".into(),
                },
            })
            .unwrap();
        store
    }

    #[test]
    fn written_and_read_back_without_secrets() {
        let mut store = store_with_accounts();
        let work = store.accounts().unwrap()[0].id;
        store
            .save_signature(&Signature {
                account: work,
                label: "Work".into(),
                name: "Matteo".into(),
                ..Default::default()
            })
            .unwrap();
        store.set_setting(THEME, "dark").unwrap();
        let text = write(&collect(&store).unwrap());
        for secret in ["password", "token", "secret", "refresh"] {
            assert!(!text.to_lowercase().contains(secret), "{secret} in {text}");
        }
        let back = read(text.as_bytes()).unwrap();
        assert_eq!(back.version, VERSION);
        assert_eq!(back.accounts.len(), 2);
        assert_eq!(
            back.accounts[0].imap.as_ref().unwrap().host,
            "imap.example.org"
        );
        assert_eq!(back.accounts[0].smtp.as_ref().unwrap().security, "starttls");
        assert_eq!(
            back.accounts[1].jmap_url.as_deref(),
            Some("https://api.fastmail.example/jmap/session")
        );
        assert_eq!(back.signatures[0].account, "me@example.org");
        assert_eq!(
            back.appearance.as_ref().unwrap().theme.as_deref(),
            Some("dark")
        );

        // On another device: appearance at once, signatures once their
        // account is there, and only once.
        let mut other = Store::open_in_memory().unwrap();
        apply_appearance(&other, back.appearance.as_ref().unwrap()).unwrap();
        assert_eq!(other.setting(THEME).unwrap().as_deref(), Some("dark"));
        assert_eq!(apply_signatures(&mut other, &back).unwrap(), (0, 1));
        let mut other = store_with_accounts();
        assert_eq!(apply_signatures(&mut other, &back).unwrap(), (1, 0));
        assert_eq!(apply_signatures(&mut other, &back).unwrap(), (0, 0));
    }

    #[test]
    fn untrusted_files_are_cleaned_or_refused() {
        assert!(matches!(read(b"{}"), Err(SettingsFileError::NotSettings)));
        assert!(matches!(
            read(b"\x00\xff"),
            Err(SettingsFileError::NotSettings)
        ));
        assert!(matches!(
            read(br#"{"format":"piuma-settings","version":99}"#),
            Err(SettingsFileError::Newer(99))
        ));
        let file = br##"{"format":"piuma-settings","version":1,
          "accounts":[
            {"email":"a@b.c","kind":"imap","color":"red\u202e",
             "imap":{"host":" imap .b.c","port":143,"security":"none"},
             "smtp":{"host":"","port":25,"security":"tls"}},
            {"email":"x@y.z","kind":"jmap","jmap_url":"http://plain.example/jmap"},
            {"email":"nobody","kind":"imap"},
            {"email":"q@r.s","kind":"pop3"}],
          "appearance":{"theme":"neon","preview_lines":9,"language":"../../x"}}"##;
        let f = read(file).unwrap();
        assert_eq!(f.accounts.len(), 2);
        let imap = f.accounts[0].imap.as_ref().unwrap();
        assert_eq!(imap.host, "imap.b.c");
        assert_eq!(imap.security, "tls");
        assert!(f.accounts[0].smtp.is_none());
        assert_eq!(f.accounts[0].color, "");
        assert!(f.accounts[1].jmap_url.is_none());
        let a = f.appearance.unwrap();
        assert!(a.theme.is_none() && a.preview_lines.is_none() && a.language.is_none());
        assert!(matches!(
            read(br#"{"format":"piuma-settings","version":0}"#),
            Err(SettingsFileError::NotSettings)
        ));
        let big = vec![b' '; FILE_MAX as usize + 1];
        assert!(matches!(read(&big), Err(SettingsFileError::TooLarge)));
    }

    #[test]
    fn imported_values_are_checked() {
        let file = br##"{"format":"piuma-settings","version":1,
          "accounts":[
            {"email":"a@b.c\u200f","name":"\u200eWork\u061c","kind":"jmap","jmap_url":"https://user:pw@api.example/jmap"},
            {"email":"d@e.f","kind":"jmap","jmap_url":"https://"},
            {"email":"g@h.i","kind":"jmap","jmap_url":"https://api.example/jmap/session"}],
          "signatures":[
            {"account":"a@b.c","website":"javascript:alert(1)"},
            {"account":"a@b.c","website":"file:///etc/passwd"},
            {"account":"a@b.c","website":"https://me@studio.example"},
            {"account":"a@b.c","website":"studio.example"},
            {"account":"a@b.c","website":"http://studio.example/about"}],
          "appearance":{"open_original":true}}"##;
        let f = read(file).unwrap();
        assert_eq!(f.accounts[0].email, "a@b.c");
        assert_eq!(f.accounts[0].name, "Work");
        assert!(f.accounts[0].jmap_url.is_none());
        assert!(f.accounts[1].jmap_url.is_none());
        assert_eq!(
            f.accounts[2].jmap_url.as_deref(),
            Some("https://api.example/jmap/session")
        );
        let sites: Vec<&str> = f.signatures.iter().map(|s| s.website.as_str()).collect();
        assert_eq!(
            sites,
            ["", "", "", "studio.example", "http://studio.example/about"]
        );
        // Never turned on by a file...
        let a = f.appearance.unwrap();
        assert_eq!(a.open_original, None);
        let store = Store::open_in_memory().unwrap();
        apply_appearance(
            &store,
            &Appearance {
                open_original: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(store.setting(OPEN_IN).unwrap(), None);
        // ...but turned off.
        store.set_setting(OPEN_IN, "original").unwrap();
        let off = read(
            br#"{"format":"piuma-settings","version":1,"appearance":{"open_original":false}}"#,
        )
        .unwrap();
        apply_appearance(&store, off.appearance.as_ref().unwrap()).unwrap();
        assert_eq!(store.setting(OPEN_IN).unwrap().as_deref(), Some("clean"));
    }

    #[test]
    fn imported_logos_are_decoded_and_checked() {
        // A file that says PNG but is not one: no logo, even when small.
        let mut store = store_with_accounts();
        let bogus = base64::engine::general_purpose::STANDARD
            .encode(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDRjunk");
        let file = format!(
            r#"{{"format":"piuma-settings","version":1,
              "signatures":[{{"account":"me@example.org","label":"L","logo":"{bogus}"}}]}}"#
        );
        let f = read(file.as_bytes()).unwrap();
        assert_eq!(apply_signatures(&mut store, &f).unwrap(), (1, 0));
        assert!(store.signatures().unwrap()[0].logo.is_none());
    }

    #[test]
    fn groups_templates_and_labels_round_trip_and_stay_backwards_compatible() {
        let mut store = store_with_accounts();
        let accounts = store.accounts().unwrap();
        let work = accounts[0].id;
        let fastmail = accounts[1].id;
        let sig_id = store
            .save_signature(&Signature {
                account: work,
                label: "Studio".into(),
                name: "Matteo".into(),
                ..Default::default()
            })
            .unwrap();
        store.add_alias(work, "team@example.org").unwrap();
        store
            .save_address_group(&AddressGroup {
                id: 0,
                name: "Clients".into(),
                color: "#2F8F83".into(),
                signature: Some(sig_id),
                send_from: "team@example.org".into(),
                separate_inbox: true,
                notify: false,
                addresses: vec![
                    GroupAddress {
                        account: work,
                        email: "me@example.org".into(),
                    },
                    GroupAddress {
                        account: work,
                        email: "team@example.org".into(),
                    },
                    GroupAddress {
                        account: fastmail,
                        email: "me@fastmail.example".into(),
                    },
                ],
            })
            .unwrap();
        store
            .save_message_template(&MessageTemplate {
                id: 0,
                name: "Invoice attached".into(),
                subject: "Invoice".into(),
                body: "Hi,\nPlease find the invoice attached.\nBest,\nMatteo".into(),
            })
            .unwrap();
        store.add_label("Urgent", "coral").unwrap();
        store.add_label("Taxes", "teal").unwrap();

        let text = write(&collect(&store).unwrap());
        let back = read(text.as_bytes()).unwrap();
        assert_eq!(back.groups.len(), 1);
        assert_eq!(back.groups[0].name, "Clients");
        assert_eq!(back.groups[0].signature.as_deref(), Some("Studio"));
        assert_eq!(back.groups[0].addresses.len(), 3);
        assert_eq!(back.templates.len(), 1);
        assert!(back.templates[0].body.contains('\n'));
        assert_eq!(back.labels.len(), 2);

        // On an empty device: templates and labels import immediately; groups wait for accounts.
        let mut empty = Store::open_in_memory().unwrap();
        assert_eq!(apply_groups(&mut empty, &back).unwrap(), (0, 1));
        assert_eq!(apply_templates(&empty, &back).unwrap(), 1);
        assert_eq!(apply_templates(&empty, &back).unwrap(), 0); // idempotent
        assert_eq!(apply_labels(&empty, &back).unwrap(), 2);
        assert_eq!(apply_labels(&empty, &back).unwrap(), 0); // idempotent
        assert_eq!(
            empty.message_templates().unwrap()[0].body,
            "Hi,\nPlease find the invoice attached.\nBest,\nMatteo"
        );
        let labels = empty.labels().unwrap();
        assert_eq!(labels.len(), 2);
        assert_eq!(
            (labels[0].name.as_str(), labels[0].color.as_str()),
            ("Urgent", "coral")
        );
        assert_eq!(
            (labels[1].name.as_str(), labels[1].color.as_str()),
            ("Taxes", "teal")
        );

        // Once accounts and signatures are present, groups import with aliases and signature linked.
        let mut other = store_with_accounts();
        assert_eq!(apply_signatures(&mut other, &back).unwrap(), (1, 0));
        assert_eq!(apply_groups(&mut other, &back).unwrap(), (1, 0));
        assert_eq!(apply_groups(&mut other, &back).unwrap(), (0, 0)); // idempotent
        let groups = other.address_groups().unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].name, "Clients");
        assert_eq!(groups[0].color, "#2F8F83");
        assert!(groups[0].separate_inbox);
        assert!(!groups[0].notify);
        assert_eq!(groups[0].send_from, "team@example.org");
        assert!(groups[0].signature.is_some());
        assert_eq!(groups[0].addresses.len(), 3);
        let work_other = other.accounts().unwrap()[0].id;
        assert_eq!(other.aliases(work_other).unwrap(), vec!["team@example.org"]);

        // Backwards compatibility: older v1 file without groups/templates/labels reads cleanly.
        let legacy = br#"{"format":"piuma-settings","version":1,"accounts":[],"signatures":[]}"#;
        let parsed = read(legacy).unwrap();
        assert!(parsed.groups.is_empty());
        assert!(parsed.templates.is_empty());
        assert!(parsed.labels.is_empty());

        // Untrusted group/template/label fields are sanitized cleanly.
        let untrusted = br##"{"format":"piuma-settings","version":1,
            "groups":[
                {"name":"","addresses":[]},
                {"name":"Work\u202e","color":"bad","send_from":"not-an-email",
                 "addresses":[{"account":"a@b.c","email":"bad"},{"account":"a@b.c","email":"ok@b.c"}]}
            ],
            "templates":[
                {"name":"","body":"ignored"},
                {"name":"Reply\u200f","subject":"Hi\u0007","body":"Line 1\r\nLine 2\u202e"}
            ],
            "labels":[
                {"name":"","color":"amber"},
                {"name":"News\u200e","color":"neon"}
            ]}"##;
        let clean = read(untrusted).unwrap();
        assert_eq!(clean.groups.len(), 1);
        assert_eq!(clean.groups[0].name, "Work");
        assert_eq!(clean.groups[0].color, "");
        assert_eq!(clean.groups[0].send_from, "");
        assert_eq!(clean.groups[0].addresses.len(), 1);
        assert_eq!(clean.templates.len(), 1);
        assert_eq!(clean.templates[0].name, "Reply");
        assert_eq!(clean.templates[0].subject, "Hi");
        assert_eq!(clean.templates[0].body, "Line 1\nLine 2");
        assert_eq!(clean.labels.len(), 1);
        assert_eq!(clean.labels[0].name, "News");
        assert_eq!(clean.labels[0].color, "");

        // Partial group import merges newly added accounts on re-import, and tabs stay in templates.
        let mut partial = Store::open_in_memory().unwrap();
        let all_accounts = store.accounts().unwrap();
        partial.add_account(&all_accounts[0]).unwrap();
        assert_eq!(apply_groups(&mut partial, &back).unwrap(), (1, 1));
        assert_eq!(partial.address_groups().unwrap()[0].addresses.len(), 2);
        // Add second account and re-import -> merges the remaining address!
        partial.add_account(&all_accounts[1]).unwrap();
        assert_eq!(apply_groups(&mut partial, &back).unwrap(), (1, 0));
        assert_eq!(partial.address_groups().unwrap()[0].addresses.len(), 3);
        // Third import -> idempotent.
        assert_eq!(apply_groups(&mut partial, &back).unwrap(), (0, 0));

        // Tabs are preserved in template bodies.
        let tabbed = br#"{"format":"piuma-settings","version":1,
            "templates":[{"name":"Table","body":"Col1\tCol2\nVal1\tVal2"}]}"#;
        let parsed_tab = read(tabbed).unwrap();
        assert_eq!(parsed_tab.templates[0].body, "Col1\tCol2\nVal1\tVal2");
    }
}
