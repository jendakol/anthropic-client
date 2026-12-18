//! Minimal Anthropic Messages API client.
//!
//! Self-contained: no dependency on the host application.
//!
//! TLS backend is chosen by feature: `rustls` (default, system root
//! certificates) or `native-tls`. With `--no-default-features` there is no TLS
//! and HTTPS requests fail at runtime. With both enabled, reqwest prefers
//! native-tls.

mod client;
mod content;
mod error;
mod request;
mod response;
mod retry;
mod sse;
mod stream;
mod types;

pub use client::{ByteStream, Client, ModelStatus, Timeouts};
pub use content::{CacheControl, ContentBlock, ToolUseRef, Ttl};
pub use error::{Error, TimeoutKind};
pub use request::{MessagesRequest, MessagesRequestBuilder};
pub use response::{Response, TokenCount, Usage};
pub use retry::RetryPolicy;
pub use sse::Event;
pub use stream::{AccumulatorError, EventStream, MessageAccumulator};
pub use types::{
    Display, Effort, Message, Role, StopReason, ThinkingConfig, Tool, ToolChoice, ToolDef,
};
