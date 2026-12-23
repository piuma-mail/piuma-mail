//! What the bridge does behind [`crate::api::engine`]: that file declares
//! what the app can call, the work is in the modules here, by area.

pub(crate) mod account_folders;
pub(crate) mod account_setup;
pub(crate) mod briefs;
pub(crate) mod composing;
pub(crate) mod connections;
#[cfg(test)]
mod draft_copy_tests;
pub(crate) mod drafting;
pub(crate) mod errors;
pub(crate) mod invitations;
pub(crate) mod mail_lists;
pub(crate) mod message_actions;
pub(crate) mod message_reading;
pub(crate) mod newsletter_list;
pub(crate) mod notices;
pub(crate) mod one_at_a_time;
pub(crate) mod preferences;
pub(crate) mod search_results;
pub(crate) mod sender_pictures;
pub(crate) mod sending;
pub(crate) mod signature_info;
pub(crate) mod startup;
pub(crate) mod translation;
pub(crate) mod vault_board;
pub(crate) mod waiting_mail;
pub(crate) mod watchers;

pub(crate) fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}
