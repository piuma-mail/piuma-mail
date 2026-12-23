//! The settings kept in the database: privacy, features, appearance.

use piuma_core::pending::{ARCHIVE_UNOPENED_NEWSLETTERS, UNOPENED_ARCHIVED};
use piuma_core::{features, Store};

use super::connections::{reader, store};
use super::now_secs;
use crate::api::engine::{
    AppearanceSettings, EngineError, FeatureSettings, PrivacySettings, PrivacyStats, ThemeChoice,
    UnopenedNewsletters,
};

pub(super) const BLOCK_IMAGES: &str = "privacy.block_remote_images";
const STOP_PIXELS: &str = "privacy.stop_pixels";
const CLEAN_LINKS: &str = "privacy.clean_links";
const WARN_LINKS: &str = "privacy.warn_links";
pub(super) const VERIFIED_SENDER: &str = "privacy.verified_sender";
pub(crate) const SENDER_PICTURES: &str = "privacy.sender_pictures";
pub(super) const WEBSITE_ICONS: &str = "privacy.website_icons";

pub(crate) fn switch(store: &Store, key: &str) -> Result<bool, EngineError> {
    Ok(store.setting(key)?.as_deref() != Some("false"))
}

pub(crate) fn privacy_settings() -> Result<PrivacySettings, EngineError> {
    read_privacy(&*store()?)
}

fn read_privacy(store: &Store) -> Result<PrivacySettings, EngineError> {
    Ok(PrivacySettings {
        block_images: switch(store, BLOCK_IMAGES)?,
        stop_pixels: switch(store, STOP_PIXELS)?,
        clean_links: switch(store, CLEAN_LINKS)?,
        warn_links: switch(store, WARN_LINKS)?,
        verified_sender: switch(store, VERIFIED_SENDER)?,
        sender_pictures: switch(store, SENDER_PICTURES)?,
        website_icons: switch(store, WEBSITE_ICONS)?,
    })
}

pub(crate) fn set_privacy_settings(settings: PrivacySettings) -> Result<(), EngineError> {
    write_privacy(&*store()?, &settings)
}

/// All seven switches in one transaction: a failure half way leaves what
/// was there, never a mix of old and new.
fn write_privacy(store: &Store, settings: &PrivacySettings) -> Result<(), EngineError> {
    store.all_or_nothing(|s| {
        for (key, on) in [
            (BLOCK_IMAGES, settings.block_images),
            (STOP_PIXELS, settings.stop_pixels),
            (CLEAN_LINKS, settings.clean_links),
            (WARN_LINKS, settings.warn_links),
            (VERIFIED_SENDER, settings.verified_sender),
            (SENDER_PICTURES, settings.sender_pictures),
            (WEBSITE_ICONS, settings.website_icons),
        ] {
            s.set_setting(key, if on { "true" } else { "false" })?;
        }
        Ok(())
    })
}

const FEATURES: [&str; 6] = [
    features::NEWSLETTERS,
    features::VAULT,
    features::ATTACHMENTS,
    features::IN_SHORT,
    features::TRANSLATE,
    features::FOUND_DATES,
];

pub(crate) fn feature_settings() -> Result<FeatureSettings, EngineError> {
    let store = reader()?;
    let [newsletters, vault, attachments, in_short, translate, found_dates] = FEATURES.map(|key| {
        store
            .setting(key)
            .map(|v| v.as_deref() != Some(features::OFF))
    });
    Ok(FeatureSettings {
        newsletters: newsletters?,
        vault: vault?,
        attachments: attachments?,
        in_short: in_short?,
        translate: translate?,
        found_dates: found_dates?,
    })
}

pub(crate) fn set_feature_settings(settings: FeatureSettings) -> Result<(), EngineError> {
    let before = feature_settings()?;
    let store = store()?;
    let pairs = [
        (before.newsletters, settings.newsletters),
        (before.vault, settings.vault),
        (before.attachments, settings.attachments),
        (before.in_short, settings.in_short),
        (before.translate, settings.translate),
        (before.found_dates, settings.found_dates),
    ];
    for (key, (was, on)) in FEATURES.into_iter().zip(pairs) {
        if was != on {
            store.set_feature(key, on)?;
        }
    }
    Ok(())
}

pub(crate) fn unopened_newsletters() -> Result<UnopenedNewsletters, EngineError> {
    let store = store()?;
    Ok(UnopenedNewsletters {
        on: store.setting(ARCHIVE_UNOPENED_NEWSLETTERS)?.as_deref() == Some("on"),
        archived: store
            .setting(UNOPENED_ARCHIVED)?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0),
    })
}

/// Set once the phone inbox has shown how a row swipes.
const SWIPE_HINT: &str = "hint.swipe_played";

pub(crate) fn take_swipe_hint() -> Result<bool, EngineError> {
    let store = store()?;
    if store.setting(SWIPE_HINT)?.is_some() {
        return Ok(false);
    }
    store.set_setting(SWIPE_HINT, "true")?;
    Ok(true)
}

const THEME: &str = "appearance.theme";
const COMPACT: &str = "appearance.compact";
const PREVIEW_LINES: &str = "appearance.preview_lines";
const TRANSLATE_INTO: &str = "appearance.translate_into";
const LANGUAGE: &str = "appearance.language";
const OPEN_IN: &str = "appearance.open_in";

pub(crate) fn appearance_settings() -> Result<AppearanceSettings, EngineError> {
    let store = reader()?;
    Ok(AppearanceSettings {
        theme: match store.setting(THEME)?.as_deref() {
            Some("light") => ThemeChoice::Light,
            Some("dark") => ThemeChoice::Dark,
            _ => ThemeChoice::Automatic,
        },
        compact: store.setting(COMPACT)?.as_deref() == Some("true"),
        preview_lines: if store.setting(PREVIEW_LINES)?.as_deref() == Some("1") {
            1
        } else {
            2
        },
        translate_into: store.setting(TRANSLATE_INTO)?.filter(|l| !l.is_empty()),
        language: store.setting(LANGUAGE)?.filter(|l| !l.is_empty()),
        // Only an explicit "original" opens as sent: unset (never chosen,
        // or set before this setting existed) and unknown values are clean.
        open_original: store.setting(OPEN_IN)?.as_deref() == Some("original"),
    })
}

pub(crate) fn set_appearance_settings(settings: AppearanceSettings) -> Result<(), EngineError> {
    let store = store()?;
    let theme = match settings.theme {
        ThemeChoice::Light => "light",
        ThemeChoice::Dark => "dark",
        ThemeChoice::Automatic => "automatic",
    };
    store.set_setting(THEME, theme)?;
    store.set_setting(COMPACT, if settings.compact { "true" } else { "false" })?;
    let lines = if settings.preview_lines == 1 {
        "1"
    } else {
        "2"
    };
    store.set_setting(PREVIEW_LINES, lines)?;
    store.set_setting(
        TRANSLATE_INTO,
        settings.translate_into.as_deref().unwrap_or_default(),
    )?;
    store.set_setting(LANGUAGE, settings.language.as_deref().unwrap_or_default())?;
    let open_in = if settings.open_original {
        "original"
    } else {
        "clean"
    };
    store.set_setting(OPEN_IN, open_in)?;
    Ok(())
}

pub(crate) fn privacy_stats(days: u32) -> Result<PrivacyStats, EngineError> {
    let t = store()?.privacy_totals(now_secs() - i64::from(days) * 86_400)?;
    Ok(PrivacyStats {
        trackers: t.trackers,
        pixels: t.pixels,
        links_cleaned: t.links,
        suspicious_links: t.suspicious,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(on: bool) -> PrivacySettings {
        PrivacySettings {
            block_images: on,
            stop_pixels: on,
            clean_links: on,
            warn_links: on,
            verified_sender: on,
            sender_pictures: on,
            website_icons: on,
        }
    }

    fn switches(store: &Store) -> [bool; 7] {
        let s = read_privacy(store).expect("privacy settings");
        [
            s.block_images,
            s.stop_pixels,
            s.clean_links,
            s.warn_links,
            s.verified_sender,
            s.sender_pictures,
            s.website_icons,
        ]
    }

    #[test]
    fn privacy_switches_are_saved_together() {
        let store = Store::open_in_memory().expect("store");
        assert!(write_privacy(&store, &all(false)).is_ok());
        assert_eq!(switches(&store), [false; 7]);
        assert!(write_privacy(&store, &all(true)).is_ok());
        assert_eq!(switches(&store), [true; 7]);
    }

    #[test]
    fn a_failure_half_way_keeps_every_switch_as_it_was() {
        let store = Store::open_in_memory().expect("store");
        assert!(write_privacy(&store, &all(true)).is_ok());
        // The fifth write is refused, after four have gone through.
        store
            .execute_for_tests(&format!(
                "CREATE TRIGGER refuse BEFORE INSERT ON setting
                 WHEN NEW.key = '{VERIFIED_SENDER}'
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END;"
            ))
            .expect("trigger");
        assert!(write_privacy(&store, &all(false)).is_err());
        assert_eq!(switches(&store), [true; 7]);
        // The database takes writes again afterwards.
        store
            .execute_for_tests("DROP TRIGGER refuse")
            .expect("drop");
        assert!(write_privacy(&store, &all(false)).is_ok());
        assert_eq!(switches(&store), [false; 7]);
    }
}
