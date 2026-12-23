//! Translating on this device, with Firefox's models.

use std::sync::{Arc, Mutex, OnceLock};

use super::connections::engine;
use crate::api::engine::{EngineError, ErrorKind, TranslatePair};
use crate::frb_generated::StreamSink;

/// Firefox's translation models, kept next to the database.
pub(super) static TRANSLATOR: OnceLock<piuma_core::translate::Translator> = OnceLock::new();
static TRANSLATE_PROGRESS: Mutex<Option<StreamSink<f64>>> = Mutex::new(None);

fn translator() -> Result<&'static piuma_core::translate::Translator, EngineError> {
    TRANSLATOR
        .get()
        .ok_or_else(|| EngineError::new(ErrorKind::NotOpen, "engine not open"))
}

/// Runs `f` on a thread that may wait on the network.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, EngineError> {
    engine()?
        .runtime
        .spawn_blocking(f)
        .await
        .map_err(|e| EngineError::new(ErrorKind::Other, e.to_string()))
}

pub(crate) async fn translate_status(from: String, to: String) -> Result<String, EngineError> {
    use piuma_core::translate::PairStatus;
    let t = translator()?;
    Ok(match blocking(move || t.status(&from, &to)).await? {
        PairStatus::Ready => "installed",
        PairStatus::Download => "supported",
        PairStatus::Unsupported => "unsupported",
    }
    .to_owned())
}

pub(crate) async fn translate_download_size(
    from: String,
    to: String,
) -> Result<Option<u64>, EngineError> {
    let t = translator()?;
    blocking(move || t.download_size(&from, &to)).await
}

pub(crate) fn watch_translate_progress(sink: StreamSink<f64>) -> Result<(), EngineError> {
    *TRANSLATE_PROGRESS.lock().unwrap_or_else(|e| e.into_inner()) = Some(sink);
    Ok(())
}

pub(crate) async fn translate_pairs() -> Result<Vec<TranslatePair>, EngineError> {
    let t = translator()?;
    Ok(blocking(move || t.downloaded_pairs())
        .await?
        .into_iter()
        .map(|(name, bytes)| TranslatePair { name, bytes })
        .collect())
}

pub(crate) async fn remove_translate_pair(name: String) -> Result<(), EngineError> {
    let t = translator()?;
    blocking(move || t.remove(&name))
        .await?
        .map_err(|e| EngineError::new(ErrorKind::Other, e))
}

pub(crate) async fn translate_texts(
    texts: Vec<String>,
    from: String,
    to: String,
) -> Result<Vec<String>, EngineError> {
    let t = translator()?;
    blocking(move || {
        t.translate(
            texts,
            &from,
            &to,
            Arc::new(|p| {
                if let Some(sink) = TRANSLATE_PROGRESS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                {
                    let _ = sink.add(p);
                }
            }),
        )
    })
    .await?
    .map_err(|e| EngineError::new(ErrorKind::Unreachable, e))
}
