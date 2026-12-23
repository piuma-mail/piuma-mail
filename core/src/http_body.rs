//! Reading what a server answers without trusting how much it sends.

/// Why a body was not read.
#[derive(Debug, thiserror::Error)]
pub(crate) enum BodyError {
    /// The server sent, or announced, more than allowed.
    #[error("the answer is larger than {0} bytes")]
    TooLarge(usize),
    #[error(transparent)]
    Network(#[from] reqwest::Error),
}

/// A response body read a piece at a time and refused as soon as it passes
/// `max` bytes, whatever its Content-Length says: never held whole before
/// it is measured.
pub(crate) async fn read_capped(
    mut response: reqwest::Response,
    max: usize,
) -> Result<Vec<u8>, BodyError> {
    if response.content_length().is_some_and(|n| n > max as u64) {
        return Err(BodyError::TooLarge(max));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len() + chunk.len() > max {
            return Err(BodyError::TooLarge(max));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// [`read_capped`] as text, read as UTF-8.
pub(crate) async fn text_capped(
    response: reqwest::Response,
    max: usize,
) -> Result<String, BodyError> {
    let bytes = read_capped(response, max).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
