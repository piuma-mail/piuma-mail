//! Adding an account: finding its servers, checking the sign-in, keeping its
//! password; and signing in again.

use piuma_core::autoconfig::Source;
use piuma_core::{
    autoconfig, jmap, remote, Account, AccountId, AccountKind, Login, Security, Server,
};

use super::connections::{engine, store};
use super::watchers::{stop_watching, watch_account};
use crate::api::engine::{
    AccountInfo, ConnectionSecurity, EngineError, ErrorKind, FoundSettings, OutgoingServer,
    SettingsSource, TrustedCertificate,
};
use crate::credentials;

impl From<ConnectionSecurity> for Security {
    fn from(s: ConnectionSecurity) -> Self {
        match s {
            ConnectionSecurity::Tls => Security::Tls,
            ConnectionSecurity::StartTls => Security::StartTls,
            ConnectionSecurity::None => Security::None,
        }
    }
}

impl From<&Account> for AccountInfo {
    fn from(a: &Account) -> Self {
        AccountInfo {
            id: a.id.0,
            name: a.name.clone(),
            email: a.email.clone(),
            sender_name: a.sender_name.clone(),
            color: a.color.clone(),
        }
    }
}

impl From<Security> for ConnectionSecurity {
    fn from(s: Security) -> Self {
        match s {
            Security::Tls => ConnectionSecurity::Tls,
            Security::StartTls => ConnectionSecurity::StartTls,
            Security::None => ConnectionSecurity::None,
        }
    }
}

pub(crate) async fn discover_settings(email: String) -> Result<Option<FoundSettings>, EngineError> {
    let engine = engine()?;
    let (found, jmap_url) = engine
        .runtime
        .spawn(async move {
            // A provider the engine knows is set up the way it knows.
            if let Some(known) = autoconfig::known(&email) {
                return (Some(known), None);
            }
            let (found, jmap_url) =
                tokio::join!(autoconfig::discover(&email), jmap::discover(&email));
            let found = found.or_else(|| {
                let domain = email.rsplit_once('@')?.1.to_owned();
                jmap_url.as_ref().map(|_| autoconfig::Settings {
                    imap: Server {
                        host: format!("imap.{domain}"),
                        port: 993,
                        security: Security::Tls,
                    },
                    smtp: Server {
                        host: format!("smtp.{domain}"),
                        port: 465,
                        security: Security::Tls,
                    },
                    username: email.clone(),
                    source: Source::Published,
                    oauth: None,
                })
            });
            (found, jmap_url)
        })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))?;
    Ok(found.map(|s| FoundSettings {
        jmap_url,
        imap_host: s.imap.host,
        imap_port: s.imap.port,
        imap_security: s.imap.security.into(),
        smtp_host: s.smtp.host,
        smtp_port: s.smtp.port,
        smtp_security: s.smtp.security.into(),
        username: s.username,
        oauth: s.oauth,
        source: match s.source {
            Source::Known => SettingsSource::Known,
            Source::Published => SettingsSource::Published,
            Source::Guessed => SettingsSource::Guessed,
        },
    }))
}

pub(crate) fn pins_of(trusted: &[TrustedCertificate]) -> Vec<piuma_core::tls::Pin> {
    trusted
        .iter()
        // Never for a big provider's server (the engine refuses those).
        .filter(|t| piuma_core::tls::can_pin(&t.host))
        .filter_map(|t| {
            Some(piuma_core::tls::Pin {
                host: t.host.trim().to_owned(),
                sha256: piuma_core::cert::parse_fingerprint(&t.fingerprint)?,
            })
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn add_imap_account(
    name: String,
    email: String,
    sender_name: String,
    color: String,
    host: String,
    port: u16,
    security: ConnectionSecurity,
    username: String,
    password: String,
    smtp: Option<OutgoingServer>,
    trusted: Vec<TrustedCertificate>,
) -> Result<AccountInfo, EngineError> {
    let domain = email
        .rsplit_once('@')
        .map(|(_, d)| d.to_owned())
        .unwrap_or_else(|| host.clone());
    let account = Account {
        id: AccountId(0),
        name,
        email: email.clone(),
        sender_name: sender_name.trim().to_owned(),
        color,
        kind: AccountKind::Imap {
            imap: Server {
                host,
                port,
                security: security.into(),
            },
            smtp: match smtp {
                Some(s) => Server {
                    host: s.host,
                    port: s.port,
                    security: s.security.into(),
                },
                None => Server {
                    host: format!("smtp.{domain}"),
                    port: 465,
                    security: Security::Tls,
                },
            },
            username,
        },
    };
    add_checked_account(account, password, trusted).await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn add_jmap_account(
    name: String,
    email: String,
    sender_name: String,
    color: String,
    session_url: String,
    password: String,
    api_token: bool,
    trusted: Vec<TrustedCertificate>,
) -> Result<AccountInfo, EngineError> {
    // An API token signs in on its own, without the address.
    let username = if api_token {
        String::new()
    } else {
        email.clone()
    };
    let account = Account {
        id: AccountId(0),
        name,
        email,
        sender_name: sender_name.trim().to_owned(),
        color,
        kind: AccountKind::Jmap {
            session_url,
            username,
        },
    };
    add_checked_account(account, password, trusted).await
}

/// Checks that an account signs in, then keeps it and its password, and
/// the certificates in `trusted` that are for its servers.
pub(crate) async fn add_checked_account(
    account: Account,
    password: String,
    trusted: Vec<TrustedCertificate>,
) -> Result<AccountInfo, EngineError> {
    let engine = engine()?;
    let pins = crate::login::for_hosts(pins_of(&trusted), &crate::login::hosts_of(&account));
    let checked = account.clone();
    let login = Login::password(&password).with_pins(pins.clone());
    engine
        .runtime
        .spawn(async move { remote::check_login(&checked, &login).await })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))??;
    let id = keep_account(&account, &pins, |id| credentials::save(id, &password))?;
    let added = store()?.account(id)?.expect("just added");
    Ok(AccountInfo::from(&added))
}

/// Adds a checked account, with its secret (`save`) and the certificates
/// trusted for its servers (`pins`, any other left out): all of it, or,
/// when one of them can't be kept, none.
pub(crate) fn keep_account(
    account: &Account,
    pins: &[piuma_core::tls::Pin],
    save: impl FnOnce(AccountId) -> Result<(), EngineError>,
) -> Result<AccountId, EngineError> {
    let hosts = crate::login::hosts_of(account);
    let pins = crate::login::for_hosts(pins.to_vec(), &hosts);
    let id = store()?.add_account(account)?;
    let kept = save(id).and_then(|()| crate::login::trust_all(id, &pins));
    if let Err(e) = kept {
        // Half an account would sign in with nothing, or trust a
        // certificate for an account that isn't there.
        let _ = crate::login::untrust(id, &hosts);
        let _ = store()?.set_setting(&crate::login::oauth_key(id.0), "");
        credentials::forget(id);
        store()?.remove_account(id)?;
        return Err(e);
    }
    Ok(id)
}

pub(crate) fn remember_password(account_id: i64, password: String) {
    #[cfg(target_os = "android")]
    credentials::remember(AccountId(account_id), &password);
    #[cfg(not(target_os = "android"))]
    let _ = (account_id, password);
}

pub(crate) async fn sign_in_again(
    account_id: i64,
    password: String,
    trusted: Vec<TrustedCertificate>,
) -> Result<(), EngineError> {
    let engine = engine()?;
    let id = AccountId(account_id);
    let account = store()?
        .account(id)?
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "no such account"))?;
    let hosts = crate::login::hosts_of(&account);
    let new_pins = crate::login::for_hosts(pins_of(&trusted), &hosts);
    let checked = account.clone();
    let login = Login::password(&password).with_pins(crate::login::with_new(id, &hosts, &new_pins));
    engine
        .runtime
        .spawn(async move { remote::check_login(&checked, &login).await })
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))??;
    credentials::save(id, &password)?;
    // An explicit local password update supersedes any unconfirmed secret
    // waiting from an earlier sync round.
    let _ = piuma_core::space_sync::clear_pending_secret(
        &engine.store,
        &piuma_core::space_merge::account_id(&account.email),
    );
    // Only now: the sign-in went through with them.
    crate::login::trust_all(id, &new_pins)?;
    crate::login::forget_session(id);
    // A watcher still waiting for the missing password starts over now,
    // not at its next look.
    stop_watching(id);
    watch_account(account)
}

/// An account and its password, to reach its server.
pub(crate) fn signed_in(id: AccountId) -> Result<(Account, Login), EngineError> {
    let account = store()?
        .account(id)?
        .ok_or_else(|| EngineError::new(ErrorKind::Other, "unknown account"))?;
    let password = crate::login::load(id)?;
    Ok((account, password))
}

#[cfg(test)]
mod certificate_trust_tests {
    use super::*;
    use crate::engine::startup::open_engine;
    use piuma_core::{Security, Server};
    use std::cell::Cell;

    fn open() {
        std::env::set_var("PIUMA_TEST_MEMORY_KEYCHAIN", "1");
        open_engine(":memory:".into()).unwrap();
    }

    /// An account whose server refuses every connection at once. The
    /// tests run side by side: each has its own address.
    fn account(host: &str) -> Account {
        let server = Server {
            host: host.into(),
            port: 1,
            security: Security::None,
        };
        Account {
            id: AccountId(0),
            name: "Work".into(),
            email: format!("me@{host}"),
            sender_name: String::new(),
            color: "#3451D1".into(),
            kind: AccountKind::Imap {
                imap: server.clone(),
                smtp: server,
                username: "me".into(),
            },
        }
    }

    fn certificate(host: &str, byte: &str) -> TrustedCertificate {
        TrustedCertificate {
            host: host.into(),
            fingerprint: vec![byte; 32].join(":"),
        }
    }

    fn kept(id: AccountId, host: &str) -> Option<String> {
        store()
            .unwrap()
            .setting(&crate::login::cert_key(id.0, host))
            .unwrap()
            .filter(|s| !s.is_empty())
    }

    #[test]
    fn a_new_account_keeps_certificates_only_for_its_own_servers() {
        open();
        let pins = pins_of(&[
            certificate("mail.own.invalid", "AB"),
            certificate("mail.elsewhere.invalid", "CD"),
        ]);
        let id = keep_account(&account("mail.own.invalid"), &pins, |_| Ok(())).unwrap();
        assert!(kept(id, "mail.own.invalid").is_some());
        assert_eq!(kept(id, "mail.elsewhere.invalid"), None);
        store().unwrap().remove_account(id).unwrap();
    }

    #[test]
    fn an_account_whose_secret_cant_be_kept_is_not_added_at_all() {
        open();
        let pins = pins_of(&[certificate("mail.half.invalid", "AB")]);
        let tried = Cell::new(None);
        let added = keep_account(&account("mail.half.invalid"), &pins, |id| {
            tried.set(Some(id));
            Err(EngineError::new(ErrorKind::Keychain, "locked"))
        });
        let error = added.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Keychain, "{error:?}");
        let id = tried.get().expect("saving was tried");
        assert!(store().unwrap().account(id).unwrap().is_none());
        assert_eq!(kept(id, "mail.half.invalid"), None);
        assert!(credentials::load(id).is_err());
    }

    #[test]
    fn signing_in_again_trusts_nothing_before_the_check_goes_through() {
        open();
        let id = store().unwrap().add_account(&account("127.0.0.1")).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let signed = runtime.block_on(sign_in_again(
            id.0,
            "test".into(),
            vec![
                certificate("127.0.0.1", "AB"),
                certificate("mail.elsewhere.invalid", "CD"),
            ],
        ));
        assert!(signed.is_err(), "nothing listens on port 1");
        assert_eq!(kept(id, "127.0.0.1"), None);
        assert_eq!(kept(id, "mail.elsewhere.invalid"), None);
        store().unwrap().remove_account(id).unwrap();
    }
}
