//! Search, and what is offered before typing.

use piuma_core::Query;

use super::connections::{bulk_reader, store};
use super::mail_lists::{in_conversation, inbox_row};
use super::message_reading::file_risk;
use super::now_secs;
use crate::api::engine::{
    AttachedFile, Contact, EngineError, FrequentContact, RecipientSuggestion, SearchHit,
    SearchResult, SearchStart,
};

/// Files listed under Attachments in search results at most.
const SEARCH_FILES: u32 = 6;

pub(crate) fn search(query: String, limit: u32) -> Result<SearchResult, EngineError> {
    let start = std::time::Instant::now();
    let query = Query::parse(&query);
    let store = bulk_reader()?;
    let found = store.search(&query, limit)?;
    let people = store.search_people(&query, 3)?;
    let files = store.search_files(&query, SEARCH_FILES)?;
    let searched = store.indexed(&query)?;
    Ok(SearchResult {
        total: found.total,
        hits: found
            .hits
            .into_iter()
            .map(|h| {
                Ok(SearchHit {
                    row: in_conversation(&store, inbox_row(&store, h.message))?,
                    snippet: h.snippet,
                    files: h.files,
                })
            })
            .collect::<Result<_, EngineError>>()?,
        people: people
            .into_iter()
            .map(|p| Contact {
                name: p.name,
                email: p.email,
                messages: p.messages,
            })
            .collect(),
        files: files
            .into_iter()
            .map(|(m, a)| {
                Ok(AttachedFile {
                    row: in_conversation(&store, inbox_row(&store, m))?,
                    part_id: a.part,
                    risk: file_risk(&a.name),
                    name: a.name,
                    mime: a.mime,
                    size: a.size,
                })
            })
            .collect::<Result<_, EngineError>>()?,
        searched,
        millis: start.elapsed().as_millis().min(u32::MAX as u128) as u32,
    })
}

pub(crate) fn search_start() -> Result<SearchStart, EngineError> {
    const HALF_YEAR: i64 = 183 * 86_400;
    let store = store()?;
    Ok(SearchStart {
        frequent: store
            .frequent_people(now_secs() - HALF_YEAR, 8)?
            .into_iter()
            .map(|(p, account)| FrequentContact {
                name: p.name,
                email: p.email,
                account_id: account.0,
            })
            .collect(),
        recent: store.recent_searches()?,
        indexed: store.indexed(&Query::default())?,
    })
}

pub(crate) fn suggest_recipients(
    typed: String,
    limit: u32,
) -> Result<Vec<RecipientSuggestion>, EngineError> {
    Ok(store()?
        .suggest_recipients(&typed, limit as usize)?
        .into_iter()
        .map(|p| RecipientSuggestion {
            name: p.name,
            email: p.email,
            written_to: p.written_to,
            from_contacts: p.from_contacts,
            label: p.label,
        })
        .collect())
}
