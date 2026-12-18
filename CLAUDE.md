# anthropic-client

Minimal async client for the Anthropic Messages API (Rust, edition 2024, single library crate).

## Commands

```bash
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test          # wiremock only, no network
```

## Layout

- `src/client.rs` — `Client` (`complete`, `stream_raw`, `model_status`, `with_http_client`), `ModelStatus`, `ByteStream`.
- `src/error.rs` — `Error` (`Transport`, `Api`, `Decode`, `Serialize`).
- `src/types.rs` — `Role`, `Message`, `Tool` (non_exhaustive; use constructors).
- Features: `rustls` (default) or `native-tls` select the TLS backend.
- `tests/client.rs` — integration tests against a wiremock server.
- `RETRY_BACKOFF.md` — design notes for retries; not implemented.

## Rules

- Keep the crate free of application-specific code and dependencies.
- No real API keys anywhere, including tests; use placeholders.
- Run `cargo fmt` and `cargo clippy` before every commit; keep tests green.
- Code, comments, docs and commit messages are in English; comments brief, only for non-obvious why.
- Conventional commits (`feat:`, `fix:`, `docs:`, `chore:`).
- Public API changes (error variants, signatures) are breaking; mention them in the commit message.
