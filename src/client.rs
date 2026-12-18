use std::pin::Pin;
use std::time::Duration;

use futures::{Stream, StreamExt};
use reqwest::StatusCode;

use super::{Error, Message, Tool};

const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";
const API_VERSION: &str = "2023-06-01";
const MAX_ERROR_BODY: usize = 2048;
const MODEL_CHECK_TIMEOUT: Duration = Duration::from_secs(10);

pub type ByteStream = Pin<Box<dyn Stream<Item = Result<bytes::Bytes, Error>> + Send>>;

/// Result of probing a model id against the API.
#[derive(Debug)]
#[non_exhaustive]
pub enum ModelStatus {
    Exists,
    NotFound,
    /// Any other HTTP status (rate limit, outage, ...): inconclusive.
    Unknown(u16),
}

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    api_key: String,
    base_url: String,
}

impl Client {
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            http: reqwest::Client::new(),
            api_key: api_key.into(),
            base_url: DEFAULT_BASE_URL.into(),
        }
    }

    /// Replace the default HTTP client, e.g. to set timeouts or a proxy.
    ///
    /// The default client has no request timeout for `complete`/`stream_raw`.
    /// `model_status` always uses its own 10 s timeout, overriding the client's.
    pub fn with_http_client(mut self, http: reqwest::Client) -> Self {
        self.http = http;
        self
    }

    /// Point the client at another host (proxy, mock server).
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_string();
        self
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, format!("{}{path}", self.base_url))
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", API_VERSION)
    }

    pub async fn model_status(&self, model: &str) -> Result<ModelStatus, Error> {
        let resp = self
            .request(reqwest::Method::GET, &format!("/v1/models/{model}"))
            .timeout(MODEL_CHECK_TIMEOUT)
            .send()
            .await?;
        Ok(match resp.status() {
            s if s.is_success() => ModelStatus::Exists,
            StatusCode::NOT_FOUND => ModelStatus::NotFound,
            s => ModelStatus::Unknown(s.as_u16()),
        })
    }

    /// Non-streaming completion; returns the first text block (empty if none).
    pub async fn complete(
        &self,
        model: &str,
        system: &str,
        messages: Vec<Message>,
        max_tokens: u32,
    ) -> Result<String, Error> {
        let body = serde_json::json!({
            "model": model,
            "max_tokens": max_tokens,
            "system": system,
            "messages": messages,
        });
        let text = self.post_messages(&body).await?.text().await?;
        let json: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| Error::Decode(e.to_string()))?;

        Ok(json["content"]
            .as_array()
            .and_then(|blocks| {
                blocks
                    .iter()
                    .find(|b| b["type"] == "text")
                    .and_then(|b| b["text"].as_str())
            })
            .unwrap_or("")
            .to_string())
    }

    /// Streaming completion; yields the raw SSE bytes unparsed.
    pub async fn stream_raw(
        &self,
        model: &str,
        system: &str,
        messages: Vec<Message>,
        tools: Option<Vec<Tool>>,
        max_tokens: u32,
    ) -> Result<ByteStream, Error> {
        let mut body = serde_json::json!({
            "model": model,
            "max_tokens": max_tokens,
            "system": system,
            "messages": messages,
            "stream": true,
        });
        if let Some(tools) = tools {
            body["tools"] = serde_json::to_value(tools)?;
        }
        let resp = self.post_messages(&body).await?;
        Ok(Box::pin(
            resp.bytes_stream().map(|r| r.map_err(Error::from)),
        ))
    }

    async fn post_messages(&self, body: &serde_json::Value) -> Result<reqwest::Response, Error> {
        let resp = self
            .request(reqwest::Method::POST, "/v1/messages")
            .json(body)
            .send()
            .await?;
        if resp.status().is_success() {
            return Ok(resp);
        }
        let status = resp.status().as_u16();
        let mut body = resp.text().await.unwrap_or_default();
        let mut end = body.len().min(MAX_ERROR_BODY);
        while !body.is_char_boundary(end) {
            end -= 1;
        }
        body.truncate(end);
        Err(Error::Api { status, body })
    }
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("base_url", &self.base_url)
            .field("api_key", &"<redacted>")
            .finish()
    }
}
