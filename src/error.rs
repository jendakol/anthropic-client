#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("transport error: {source}")]
    #[non_exhaustive]
    Transport {
        #[source]
        source: reqwest::Error,
    },
    #[error("Anthropic API returned {status}: {body}")]
    #[non_exhaustive]
    Api { status: u16, body: String },
    #[error("invalid response body: {0}")]
    Decode(String),
    #[error("invalid request: {0}")]
    Serialize(#[from] serde_json::Error),
}

// Hand-written so `Transport` can gain fields later without dropping `From`.
impl From<reqwest::Error> for Error {
    fn from(source: reqwest::Error) -> Self {
        Self::Transport { source }
    }
}
