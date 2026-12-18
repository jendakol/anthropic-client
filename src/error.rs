#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("transport error: {source}")]
    #[non_exhaustive]
    Transport {
        #[source]
        source: reqwest::Error,
    },
    #[error("{}", api_message(*status, kind.as_deref(), message, request_id.as_deref()))]
    #[non_exhaustive]
    Api {
        status: u16,
        /// `error.type` from the body, e.g. `overloaded_error`.
        kind: Option<String>,
        /// `error.message`, or the raw body if it is not an API error JSON.
        message: String,
        /// From the `request-id` header, falling back to the body.
        request_id: Option<String>,
        /// Raw body, truncated to 2048 bytes.
        body: String,
        /// Parsed `retry-after` header, if valid.
        retry_after: Option<std::time::Duration>,
    },
    /// The response stream ended or broke in a way that is not an API error.
    #[error("stream error: {0}")]
    Stream(String),
    /// The model refused (`stop_reason` `refusal`); `details` is `stop_details`.
    #[error("the model refused the request")]
    #[non_exhaustive]
    Refusal { details: Option<serde_json::Value> },
    /// Output was cut off at `max_tokens`, so it cannot be a complete answer.
    #[error("the response was truncated at max_tokens")]
    Truncated,
    #[error("request timed out ({0})")]
    Timeout(TimeoutKind),
    #[error("invalid response body: {0}")]
    Decode(String),
    #[error("invalid request: {0}")]
    Serialize(#[from] serde_json::Error),
    /// The request failed local validation and was not sent.
    #[error("invalid request: {0}")]
    InvalidRequest(String),
}

/// Which timeout fired.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TimeoutKind {
    #[error("connect")]
    Connect,
    /// Whole-request timeout (ours or the injected client's).
    #[error("total")]
    Total,
    /// No data on a stream for the idle period.
    #[error("idle")]
    Idle,
}

// Hand-written so `Transport` can gain fields later without dropping `From`.
impl From<reqwest::Error> for Error {
    fn from(source: reqwest::Error) -> Self {
        if source.is_timeout() {
            let kind = if source.is_connect() {
                TimeoutKind::Connect
            } else {
                TimeoutKind::Total
            };
            return Self::Timeout(kind);
        }
        Self::Transport { source }
    }
}

fn api_message(status: u16, kind: Option<&str>, message: &str, request_id: Option<&str>) -> String {
    let mut out = format!("Anthropic API error {status}");
    if let Some(kind) = kind {
        out.push_str(&format!(" ({kind})"));
    }
    out.push_str(&format!(": {message}"));
    if let Some(id) = request_id {
        out.push_str(&format!(" [{id}]"));
    }
    out
}
