# anthropic-client

Minimal async Rust client for the [Anthropic Messages API](https://docs.anthropic.com/en/api/messages).

It is deliberately small: it handles authentication, request building and error mapping,
and leaves higher-level concerns (SSE parsing, retries, structured output) to the caller.

## Features

- `complete` — non-streaming completion, returns the first text block.
- `stream_raw` — streaming completion, yields raw SSE bytes unparsed; optional tool definitions.
- `model_status` — cheap check whether a model id exists.
- Configurable base URL (proxies, mock servers).
- API key is redacted in `Debug` output; API error bodies are truncated to 2 KiB.

Not implemented: retries/backoff (see [`RETRY_BACKOFF.md`](RETRY_BACKOFF.md)), SSE event parsing,
prompt caching, request timeouts.

## Usage

```toml
[dependencies]
anthropic-client = { git = "https://github.com/jendakol/anthropic-client.git" }
```

```rust
use anthropic_client::{Client, Message};

#[tokio::main]
async fn main() -> Result<(), anthropic_client::Error> {
    let client = Client::new(std::env::var("ANTHROPIC_API_KEY").unwrap());
    let messages = vec![Message {
        role: "user".into(),
        content: serde_json::json!("Say hello"),
    }];
    let text = client
        .complete("claude-sonnet-5-5", "You are terse.", messages, 256)
        .await?;
    println!("{text}");
    Ok(())
}
```

## Errors

`Error` distinguishes transport failures, non-success API responses (status plus truncated body),
undecodable response bodies and request serialization failures.

## Development

```bash
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test        # wiremock-based, no network or API key needed
```

## Status

Pre-1.0, API may change. The crate is not published to crates.io (`publish = false`).
