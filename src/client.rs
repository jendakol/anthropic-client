use std::pin::Pin;
use std::time::Duration;

use futures::{Stream, StreamExt};
use reqwest::StatusCode;

use super::{
    Error, Event, EventStream, Message, MessageAccumulator, MessagesRequest, Response, RetryPolicy,
    StopReason, TimeoutKind, TokenCount, Tool,
};
use crate::retry::{parse_retry_after, retryable};

const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";
const MESSAGES_PATH: &str = "/v1/messages";
const COUNT_TOKENS_PATH: &str = "/v1/messages/count_tokens";
const API_VERSION: &str = "2023-06-01";
const MAX_ERROR_BODY: usize = 2048;
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_TOTAL_TIMEOUT: Duration = Duration::from_secs(600);
const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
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

/// Client timeouts. `None` disables the total or idle timeout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Timeouts {
    /// Applied to the default HTTP client only; an injected client keeps its own.
    pub connect: Duration,
    /// Whole non-streaming request (`create`, `complete`); never applied to streams.
    pub total: Option<Duration>,
    /// Max silence on a stream, including the wait for response headers.
    pub idle: Option<Duration>,
    /// Set by [`Timeouts::total`]; an injected client keeps its own total otherwise.
    total_explicit: bool,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: DEFAULT_CONNECT_TIMEOUT,
            total: Some(DEFAULT_TOTAL_TIMEOUT),
            idle: Some(DEFAULT_IDLE_TIMEOUT),
            total_explicit: false,
        }
    }
}

impl Timeouts {
    pub fn connect(mut self, d: Duration) -> Self {
        self.connect = d;
        self
    }

    pub fn total(mut self, d: Option<Duration>) -> Self {
        self.total = d;
        self.total_explicit = true;
        self
    }

    pub fn idle(mut self, d: Option<Duration>) -> Self {
        self.idle = d;
        self
    }
}

fn default_http(connect: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(connect)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

/// Per-request send options.
#[derive(Default, Clone)]
struct SendOpts {
    betas: Option<String>,
    /// Whole-request timeout (non-streaming).
    total: Option<Duration>,
    /// Limit for the wait until response headers (streaming).
    first_byte: Option<Duration>,
}

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    api_key: String,
    base_url: String,
    anthropic_version: String,
    timeouts: Timeouts,
    injected_http: bool,
    retry: RetryPolicy,
}

impl Client {
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            http: default_http(DEFAULT_CONNECT_TIMEOUT),
            api_key: api_key.into(),
            base_url: DEFAULT_BASE_URL.into(),
            anthropic_version: API_VERSION.into(),
            timeouts: Timeouts::default(),
            injected_http: false,
            retry: RetryPolicy::default(),
        }
    }

    /// Replace the default HTTP client, e.g. to set timeouts or a proxy.
    ///
    /// Its connect timeout is its own; `Timeouts::connect` does not apply.
    /// The default total timeout is not applied on top of it; call
    /// [`Client::with_timeouts`] with [`Timeouts::total`] to set one (`None` for
    /// none); changing only `idle` or `connect` keeps the client's own. Idle timeouts always
    /// apply. A timeout of the injected client surfaces as `Error::Timeout`.
    /// `model_status` always uses its own 10 s timeout, overriding the client's.
    pub fn with_http_client(mut self, http: reqwest::Client) -> Self {
        self.http = http;
        self.injected_http = true;
        self
    }

    /// Defaults: connect 10 s, total 10 min (non-streaming), idle 60 s (streams).
    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        if !self.injected_http {
            self.http = default_http(timeouts.connect);
        }
        self.timeouts = timeouts;
        self
    }

    /// Point the client at another host (proxy, mock server).
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_string();
        self
    }

    /// Override the `anthropic-version` header (default `2023-06-01`).
    pub fn with_anthropic_version(mut self, version: impl Into<String>) -> Self {
        self.anthropic_version = version.into();
        self
    }

    /// Retry policy for `create` (default: 3 retries). `RetryPolicy::none()` disables it.
    pub fn with_retry(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, format!("{}{path}", self.base_url))
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", &self.anthropic_version)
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
        let text = self
            .post_messages(MESSAGES_PATH, &body, self.total_opts())
            .await?
            .text()
            .await?;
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
        Ok(self.open_bytes(&body, None).await?.0)
    }

    /// POSTs a streaming request; returns the idle-guarded byte stream, the
    /// HTTP status and the `request-id` header.
    async fn open_bytes(
        &self,
        body: &serde_json::Value,
        betas: Option<String>,
    ) -> Result<(ByteStream, u16, Option<String>), Error> {
        let opts = SendOpts {
            betas,
            first_byte: self.timeouts.idle,
            ..SendOpts::default()
        };
        let resp = self.post_messages(MESSAGES_PATH, body, opts).await?;
        let status = resp.status().as_u16();
        let request_id = header_str(&resp, "request-id");
        let bytes: ByteStream = Box::pin(resp.bytes_stream().map(|r| r.map_err(Error::from)));
        Ok((with_idle(bytes, self.timeouts.idle), status, request_id))
    }

    /// Streaming request with parsed events.
    ///
    /// Waits for the first non-ping event before returning, so failures up to
    /// that point (including an `error` event) are retried per the retry
    /// policy. Later errors surface on the stream and are never retried.
    pub async fn stream(&self, req: &MessagesRequest) -> Result<EventStream, Error> {
        let mut body = req.to_body();
        body["stream"] = serde_json::Value::Bool(true);
        self.retrying(|| async {
            let (bytes, status, request_id) = self.open_bytes(&body, req.betas_header()).await?;
            let mut events = EventStream::new(bytes, status, request_id);
            let mut seen = Vec::new();
            loop {
                match events.next().await {
                    Some(Ok(Event::Ping)) => seen.push(Event::Ping),
                    Some(Ok(ev)) => {
                        seen.push(ev);
                        break;
                    }
                    Some(Err(e)) => return Err(e),
                    None => {
                        return Err(Error::Stream("stream closed before the first event".into()));
                    }
                }
            }
            events.unread(seen);
            Ok(events)
        })
        .await
    }

    /// Streams and accumulates into a [`Response`]; partial output is dropped on error
    /// (use [`Client::stream`] with [`MessageAccumulator`] to keep it).
    pub async fn stream_response(&self, req: &MessagesRequest) -> Result<Response, Error> {
        let mut events = self.stream(req).await?;
        let request_id = events.request_id().map(String::from);
        let mut acc = MessageAccumulator::new();
        while let Some(ev) = events.next().await {
            acc.push(&ev?).map_err(|e| e.error)?;
        }
        let mut resp = acc.finish().map_err(|e| e.error)?;
        resp.request_id = request_id;
        Ok(resp)
    }

    /// Typed non-streaming request.
    pub async fn create(&self, req: &MessagesRequest) -> Result<Response, Error> {
        let opts = SendOpts {
            betas: req.betas_header(),
            ..self.total_opts()
        };
        let body = req.to_body();
        let resp = self
            .retrying(|| self.post_messages(MESSAGES_PATH, &body, opts.clone()))
            .await?;
        let request_id = header_str(&resp, "request-id");
        let text = resp.text().await?;
        let mut parsed: Response =
            serde_json::from_str(&text).map_err(|e| Error::Decode(e.to_string()))?;
        parsed.request_id = request_id;
        Ok(parsed)
    }

    /// Input-token count for a request, without generating anything.
    ///
    /// Sends the request body without `max_tokens` and `stream`; retried per
    /// the retry policy.
    pub async fn count_tokens(&self, req: &MessagesRequest) -> Result<TokenCount, Error> {
        let mut body = req.to_body();
        if let Some(obj) = body.as_object_mut() {
            obj.remove("max_tokens");
            obj.remove("stream");
        }
        let opts = SendOpts {
            betas: req.betas_header(),
            ..self.total_opts()
        };
        let resp = self
            .retrying(|| self.post_messages(COUNT_TOKENS_PATH, &body, opts.clone()))
            .await?;
        let text = resp.text().await?;
        serde_json::from_str(&text).map_err(|e| Error::Decode(e.to_string()))
    }

    /// `create` for structured output: parses the joined text blocks as `T`.
    ///
    /// A refusal and a `max_tokens` cut-off are their own errors, not `Decode`.
    pub async fn create_json<T: serde::de::DeserializeOwned>(
        &self,
        req: &MessagesRequest,
    ) -> Result<(T, Response), Error> {
        let resp = self.create(req).await?;
        match resp.stop_reason {
            Some(StopReason::Refusal) => {
                return Err(Error::Refusal {
                    details: resp.stop_details.clone(),
                });
            }
            Some(StopReason::MaxTokens) => return Err(Error::Truncated),
            _ => {}
        }
        let value = serde_json::from_str(&resp.text()).map_err(|e| Error::Decode(e.to_string()))?;
        Ok((value, resp))
    }

    /// Shared send path: auth and version headers, optional betas, error parsing.
    async fn post_messages(
        &self,
        path: &str,
        body: &serde_json::Value,
        opts: SendOpts,
    ) -> Result<reqwest::Response, Error> {
        let mut rb = self.request(reqwest::Method::POST, path).json(body);
        if let Some(betas) = opts.betas {
            rb = rb.header("anthropic-beta", betas);
        }
        if let Some(total) = opts.total {
            rb = rb.timeout(total);
        }
        let resp = match opts.first_byte {
            Some(limit) => tokio::time::timeout(limit, rb.send())
                .await
                .map_err(|_| Error::Timeout(TimeoutKind::Idle))??,
            None => rb.send().await?,
        };
        if resp.status().is_success() {
            return Ok(resp);
        }
        Err(api_error(resp, opts.first_byte).await)
    }
}

impl Client {
    async fn retrying<T, F, Fut>(&self, mut op: F) -> Result<T, Error>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<T, Error>>,
    {
        let mut attempt = 0;
        loop {
            let err = match op().await {
                Err(e) if attempt < self.retry.max_retries && retryable(&e) => e,
                other => return other,
            };
            let retry_after = match &err {
                Error::Api { retry_after, .. } => *retry_after,
                _ => None,
            };
            let Some(delay) = self.retry.delay(attempt, retry_after) else {
                return Err(err);
            };
            tokio::time::sleep(delay).await;
            attempt += 1;
        }
    }

    fn total_opts(&self) -> SendOpts {
        // A request-level timeout overrides the client's own, so the default
        // total must not shadow a shorter timeout of an injected client.
        let apply = !self.injected_http || self.timeouts.total_explicit;
        SendOpts {
            total: self.timeouts.total.filter(|_| apply),
            ..SendOpts::default()
        }
    }
}

/// Ends the stream with `Timeout(Idle)` after `idle` of silence, and after any error.
fn with_idle(stream: ByteStream, idle: Option<Duration>) -> ByteStream {
    let Some(idle) = idle else { return stream };
    Box::pin(futures::stream::unfold(
        Some(stream),
        move |state| async move {
            let mut s = state?;
            match tokio::time::timeout(idle, s.next()).await {
                Ok(Some(item)) => {
                    let keep = item.is_ok();
                    Some((item, keep.then_some(s)))
                }
                Ok(None) => None,
                Err(_) => Some((Err(Error::Timeout(TimeoutKind::Idle)), None)),
            }
        },
    ))
}

fn header_str(resp: &reqwest::Response, name: &str) -> Option<String> {
    resp.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

/// Reads at most `MAX_READ` bytes of an error body, each chunk under the idle limit.
async fn read_capped(resp: reqwest::Response, idle: Option<Duration>) -> String {
    const MAX_READ: usize = 64 * 1024;
    let mut stream = resp.bytes_stream();
    let mut buf = Vec::new();
    while buf.len() < MAX_READ {
        let next = match idle {
            Some(d) => match tokio::time::timeout(d, stream.next()).await {
                Ok(n) => n,
                Err(_) => break,
            },
            None => stream.next().await,
        };
        match next {
            Some(Ok(chunk)) => buf.extend_from_slice(&chunk),
            _ => break,
        }
    }
    buf.truncate(MAX_READ);
    String::from_utf8_lossy(&buf).into_owned()
}

fn truncate_utf8(s: &str, max: usize) -> String {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

async fn api_error(resp: reqwest::Response, idle: Option<Duration>) -> Error {
    let status = resp.status().as_u16();
    let header_id = header_str(&resp, "request-id");
    let retry_after = header_str(&resp, "retry-after")
        .and_then(|v| parse_retry_after(&v, std::time::SystemTime::now()));
    let full = read_capped(resp, idle).await;
    let parsed: Option<serde_json::Value> = serde_json::from_str(&full).ok();
    let field =
        |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_str()).map(String::from);
    let err = parsed.as_ref().and_then(|v| v.get("error"));
    let kind = err.and_then(|e| field(e, "type"));
    let message = err.and_then(|e| field(e, "message"));
    let body_id = parsed.as_ref().and_then(|v| field(v, "request_id"));

    let body = truncate_utf8(&full, MAX_ERROR_BODY);
    let message = message.map(|m| truncate_utf8(&m, MAX_ERROR_BODY));
    Error::Api {
        status,
        kind,
        message: message.unwrap_or_else(|| body.clone()),
        request_id: header_id.or(body_id),
        body,
        retry_after,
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
