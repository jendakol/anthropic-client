# anthropic-client

Minimal async client for the Anthropic Messages API (Rust, edition 2024, single library crate).

## Commands

```bash
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test          # wiremock only, no network
cargo test --no-default-features --features native-tls
```

## Layout

- `src/client.rs` — `Client` (`create`, `stream`, `stream_response`, `count_tokens`, `create_json`, legacy `complete`/`stream_raw`, `model_status`, `with_*` config), `Timeouts`, shared send path.
- `src/request.rs` — `MessagesRequest` and its builder; all request validation lives in `build()`.
- `src/response.rs` — `Response`, `Usage`, `TokenCount`.
- `src/content.rs` — `ContentBlock` (raw `Value` envelope), `CacheControl`, `Ttl`.
- `src/types.rs` — `Role`, `Message`, `Tool`, `ToolDef`, open enums (`StopReason`, `Display`, `Effort`, `ToolChoice`, `ThinkingConfig`).
- `src/sse.rs` — byte-level SSE parser and `Event`; `src/stream.rs` — `EventStream`, `MessageAccumulator`.
- `src/retry.rs` — `RetryPolicy`, `retry-after` parsing; `src/error.rs` — `Error`, `TimeoutKind`.
- Features: `rustls` (default) or `native-tls` select the TLS backend.
- `tests/*.rs` — wiremock integration tests (`timeout.rs` and `stream.rs` also use a tiny tokio TCP server for stalls).
- Plans live in `docs/superpowers/plans/`.

## Rules

- Keep the crate free of application-specific code and dependencies.
- No real API keys anywhere, including tests; use placeholders.
- Run `cargo fmt` and `cargo clippy` before every commit; keep tests green.
- Code, comments, docs and commit messages are in English; comments brief, only for non-obvious why.
- Conventional commits (`feat:`, `fix:`, `docs:`, `chore:`).
- Public API changes (error variants, signatures) are breaking; mention them in the commit message.
