//! Piuma Mail engine.
//!
//! All the hard work lives here: protocols (IMAP, SMTP, JMAP), offline-first
//! sync, local database and search. The Flutter app only draws.

pub mod app_lock;
pub mod auth;
pub mod autoconfig;
pub mod automation;
pub mod away;
pub mod backoff;
pub mod bidi;
mod bidi_table;
pub mod brief;
pub mod calendar;
pub mod carddav;
pub mod cert;
pub mod compose_image;
pub mod contact_groups;
pub mod contacts;
pub mod dates;
pub mod dav;
pub mod eml;
pub mod envelope;
pub mod features;
pub mod feedback;
pub mod files;
pub mod flowed;
pub mod graph;
pub mod groups;
pub mod guard;
#[cfg(test)]
mod hostile_tests;
pub mod images;
pub mod imap;
pub mod impostor;
pub mod invite;
pub mod jmap;
pub mod label;
pub mod language;
pub mod mbox;
pub mod mdn;
pub mod model;
pub mod network;
pub mod newsletter;
pub mod notify;
pub mod oauth;
pub mod original;
pub mod outbox;
pub mod pair_qr;
pub mod pec;
pub mod pending;
pub mod pictures;
pub mod pop3;
pub mod preview;
pub mod private_files;
pub mod reading;
pub mod release_feed;
pub mod remote;
pub mod rich;
pub mod rules;
pub mod search;
pub mod sender_auth;
pub mod settings_file;
pub mod sieve;
pub mod signature;
pub mod smime;
pub mod smtp;
pub mod space;
pub mod space_log;
pub mod space_merge;
pub mod space_sync;
pub mod space_trust;
pub mod store;
pub mod tls;
mod tokens_g;
pub mod transfer;
pub mod translate;
pub mod vault;
pub mod vcard;
mod watchdog;

pub use auth::Login;
pub use model::{
    Account, AccountId, AccountKind, Flags, Folder, ListFilter, ListInfo, ListOrder,
    MessageSummary, Section, Security, Server,
};
pub use reading::Readable;
pub use search::Query;
pub use store::{
    AccountFolder, Attachment, Body, Conversation, Found, Hit, MailboxState, MessageTemplate,
    Person, PrivacyCounts, Restored, SavedSearch, SenderAddress, Store, StoreError, TrustedSender,
};

/// Engine version, shown in the app's settings.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_set() {
        assert!(!super::version().is_empty());
    }
}
