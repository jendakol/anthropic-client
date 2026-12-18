//! Minimal Anthropic Messages API client.
//!
//! Self-contained: no dependency on the host application.
//!
//! TLS backend is chosen by feature: `rustls` (default, system root
//! certificates) or `native-tls`. With `--no-default-features` there is no TLS
//! and HTTPS requests fail at runtime. With both enabled, reqwest prefers
//! native-tls.

mod client;
mod error;
mod types;

pub use client::{ByteStream, Client, ModelStatus};
pub use error::Error;
pub use types::{Message, Role, Tool};
