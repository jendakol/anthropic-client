//! Minimal Anthropic Messages API client.
//!
//! Self-contained: no dependency on the host application.

mod client;
mod error;
mod types;

pub use client::{ByteStream, Client, ModelStatus};
pub use error::Error;
pub use types::{Message, StreamEvent, Tool};
