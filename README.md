# anthropic-client

Minimal async Rust client for the [Anthropic Messages API](https://docs.anthropic.com/en/api/messages):
typed requests and responses, lossless content blocks, parsed SSE streaming, timeouts, retry,
token counting. The API key is redacted in `Debug` output; API error bodies are truncated to 2 KiB.

```toml
[dependencies]
anthropic-client = { git = "https://github.com/jendakol/anthropic-client.git" }
```

TLS backend by feature: `rustls` (default) or `native-tls`.

## Usage

```rust
use anthropic_client::{Client, Effort, Message, MessagesRequest, ThinkingConfig};

let client = Client::new(std::env::var("ANTHROPIC_API_KEY")?);
let req = MessagesRequest::builder("claude-sonnet-5-5", 1024)
    .system("Be brief.")
    .message(Message::user("Hello"))
    .thinking(ThinkingConfig::Adaptive { display: None })
    .effort(Effort::High)
    .build()?;                       // validates; nothing is sent yet

let resp = client.create(&req).await?;
println!("{} (request {:?})", resp.text(), resp.request_id());
```

The older `complete` (first text block as a `String`), `stream_raw` (raw SSE bytes) and
`model_status` (does a model id exist) keep their signatures.

### Streaming

```rust
use futures::StreamExt;
use anthropic_client::{Event, MessageAccumulator};

let mut events = client.stream(&req).await?;     // retried until the first non-ping event
let mut acc = MessageAccumulator::new();
while let Some(ev) = events.next().await {
    let ev = match ev {
        Ok(ev) => ev,
        Err(e) => {
            // an unfinished accumulator still holds what was generated so far
            let partial = acc.finish().err().and_then(|a| a.partial);
            return Err(MyError { source: e, partial });
        }
    };
    if let Event::ContentBlockDelta { delta, .. } = &ev {
        // render delta["text"] etc. as it arrives
    }
    acc.push(&ev)?;
}
let resp = acc.finish()?;                        // same shape as `create`
```

`client.stream_response(&req)` does the loop for you. `AccumulatorError` carries the
partial `Response` (and so does `acc.finish()` on an unfinished stream), so a dropped connection does not lose what was already generated.

### Conversation history

Content blocks are the raw JSON the API sent, so replaying an assistant turn is lossless
(thinking signatures, citations, unknown block types and fields survive):

```rust
history.push(Message::with_blocks(Role::Assistant, resp.content));
```

"Lossless" means semantically equal JSON with key order preserved (`serde_json`
`preserve_order`), not byte-identical text: `1e2` is re-serialized as `100.0`.
Empty `thinking` blocks (the default on current models) must be sent back; they are.

### Other features

- **Prompt caching:** `ContentBlock::with_cache_control`, `Tool::with_cache_control`, or the
  top-level `.cache_control(..)`. `build()` rejects more than 4 breakpoints (top-level counts
  as one) and a longer TTL after a shorter one.
- **Beta features:** `.beta("name")` adds to the `anthropic-beta` header (none sent if empty).
  `Client::with_anthropic_version` overrides the `anthropic-version` header (default `2023-06-01`).
- **Extra fields:** `.extra(key, value)` for body fields without a typed setter. A key that
  collides with a typed field (including `model` and `stream`) is an error.
- **Tools:** `ToolDef::Custom(Tool)` or `ToolDef::Raw(Value)` for server tools.
- **Structured output:** `.output_format(..)` plus `client.create_json::<T>(&req)`. A refusal
  is `Error::Refusal`, a `max_tokens` cut-off is `Error::Truncated`.
- **`count_tokens`:** `client.count_tokens(&req)` returns `TokenCount`.
- **Open enums:** `StopReason`, `Display`, `Effort`, `ToolChoice`, `ThinkingConfig` keep
  values they do not know (`Other`) and serialize them back.

## Errors

`Error` distinguishes transport failures, `Timeout`, API errors (`Api`: status, error type,
message, request id, truncated body), `Stream` failures, `Refusal`, `Truncated`, undecodable
bodies (`Decode`) and requests that failed local validation (`InvalidRequest`) or serialization.

## Timeouts

`Client::with_timeouts(Timeouts)`. Defaults: connect 10 s, total 10 min for non-streaming
calls (never for streams), idle 60 s for streams (our own timer, so it also works with
`with_http_client`). Timeouts surface as `Error::Timeout(Connect | Total | Idle)`. An
injected client keeps its own connect timeout, and our default total timeout is not applied
on top of it.

## Retry

`create`, `count_tokens` and the opening of `stream` retry up to 3 times (500 ms base,
30 s cap, jitter) on connect errors and HTTP 408, 409, 429, 500, 502, 503, 504, 529.
`retry-after` (seconds or HTTP-date) is honoured; if it exceeds the cap the error is returned.
Never retried: read/total/idle timeouts, other transport errors after the request was sent,
other 4xx, anything after the first non-ping stream event, and `model_status`.
Opt out with `Client::with_retry(RetryPolicy::none())`.

Not implemented: `tracing` events per retry and the attempt count in the final error.

## Assumed behaviour

Not verified against the API docs, so treat as assumptions: the `request-id` response
header, the retry status list, `retry-after` handling, and that `count_tokens` only needs
`max_tokens` and `stream` removed.

## Status

Pre-1.0, API may change (0.3.0 is a breaking release). Not published to crates.io
(`publish = false`).

## Development

```bash
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test          # wiremock only, no network
cargo test --no-default-features --features native-tls
```
