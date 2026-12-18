# Harden the public API Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the public API of `anthropic-client` evolvable without breaking changes (non_exhaustive, typed roles, no `StreamEvent`, no `StatusCode`), with TLS selected by feature and an injectable HTTP client.

**Architecture:** Single crate, no new modules. `types.rs` gets `Role` and constructors, `error.rs`/`client.rs` switch statuses to `u16` and become non_exhaustive, `Client` gains `with_http_client`. `Cargo.toml` gets `rustls` (default) / `native-tls` features.

**Tech Stack:** Rust 2024, reqwest 0.12.28, thiserror 2, serde, wiremock (tests).

**Spec:** `docs/superpowers/specs/2026-12-18-harden-public-api-design.md`

## Global Constraints

- Breaking changes allowed; single commit message for the code uses `refactor!:` with a `BREAKING CHANGE:` footer listing: `StreamEvent` removed, `status: u16`, `Role` enum, `Transport` struct variant, no struct-literal construction of `Message`/`Tool`.
- No real API keys anywhere, including tests (placeholders only).
- Comments brief, English, only for non-obvious why.
- Before every commit: `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test`. Do not push; do not open a PR.
- Commit trailer: `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`.
- Keep `bytes::Bytes` in `ByteStream`. Retry and SSE parsing are out of scope.

## Review Focus

- `Role` serializes as lowercase `"user"` / `"assistant"` in the request body (a wire-format regression is silent).
- `Error::Api` Display changes from `429 Too Many Requests` to `429`: accepted, covered by an assertion on the message.
- `with_http_client` client is really used (timeout set on the injected client surfaces as `Error::Transport`).
- Build with `--no-default-features --features native-tls` compiles and passes tests (feature matrix, not only default).
- Both `rustls` and `native-tls` enabled together still compiles (reqwest then prefers native-tls; documented, not an error).

---

### Task 1: Typed roles, constructors, non_exhaustive types, drop `StreamEvent`

**Files:**
- Modify: `src/types.rs`, `src/lib.rs`, `tests/client.rs`

**Interfaces:**
- Produces (in `anthropic_client`): `#[non_exhaustive] enum Role { User, Assistant }` (serde lowercase); `#[non_exhaustive] struct Message { pub role: Role, pub content: serde_json::Value }` with `Message::new(role: Role, content: impl Into<serde_json::Value>) -> Message`, `Message::user(text: impl Into<String>) -> Message`, `Message::assistant(text: impl Into<String>) -> Message`; `#[non_exhaustive] struct Tool` with `Tool::new(name: impl Into<String>, description: impl Into<String>, input_schema: serde_json::Value) -> Tool`. `StreamEvent` no longer exists. `Role` is exported from `lib.rs`.

- [ ] **Step 1: Write the failing tests** in `tests/client.rs`: replace the `user()` helper with `vec![Message::user(text)]`; add test `role_serializes_lowercase_in_request_body` using `wiremock::matchers::body_partial_json(json!({"messages":[{"role":"user","content":"hi"}]}))` on `complete`, and a second assertion via `serde_json::to_value(Message::assistant("x"))` equal to `{"role":"assistant","content":"x"}`; add test `tool_new_serializes_fields` asserting `serde_json::to_value(Tool::new("t","d",json!({"type":"object"})))` has `name`, `description`, `input_schema`.
- [ ] **Step 2: Run** `cargo test` — Expected: compile FAIL (`Role`, `Message::user`, `Tool::new` undefined).
- [ ] **Step 3: Implement** the interfaces above in `src/types.rs`; `Message::user/assistant` store the text as `serde_json::Value::String`. Remove `StreamEvent` and the `serde::Deserialize` import if unused; update `pub use` in `src/lib.rs`.
- [ ] **Step 4: Run** `cargo test` — Expected: all PASS.
- [ ] **Step 5: Commit** `refactor!: typed Message roles, constructors, drop StreamEvent` (only the BREAKING CHANGE items done so far in the footer).

### Task 2: `u16` statuses and non_exhaustive errors

**Files:**
- Modify: `src/error.rs`, `src/client.rs`, `tests/client.rs`

**Interfaces:**
- Consumes: Task 1 types.
- Produces: `#[non_exhaustive] enum Error { Transport { #[from] source: reqwest::Error }, Api { status: u16, body: String }, Decode(String), Serialize(#[from] serde_json::Error) }` with `#[non_exhaustive]` on the `Transport` and `Api` variants; `#[non_exhaustive] enum ModelStatus { Exists, NotFound, Unknown(u16) }`. Display strings: `transport error: {source}`, `Anthropic API returned {status}: {body}`.

- [ ] **Step 1: Update tests**: in `api_error_keeps_status_and_body` match `Error::Api { status, body, .. }` and assert `status == 429`, `body == "slow down"`, plus `err.to_string() == "Anthropic API returned 429: slow down"`; in `model_status_maps_404_and_other_statuses` match `ModelStatus::Unknown(529)`.
- [ ] **Step 2: Run** `cargo test` — Expected: compile FAIL (`u16` vs `StatusCode`).
- [ ] **Step 3: Implement** in `error.rs` and `client.rs`: convert with `status.as_u16()`; `ModelStatus::Unknown(s.as_u16())`; drop the now unused `StatusCode` import where applicable. `?` on `reqwest::Error` must keep working via `#[from]`.
- [ ] **Step 4: Run** `cargo test` — Expected: all PASS.
- [ ] **Step 5: Commit** `refactor!: u16 statuses, non_exhaustive Error/ModelStatus` (footer: `status: u16`, `Transport` struct variant).

### Task 3: `Client::with_http_client`

**Files:**
- Modify: `src/client.rs`, `tests/client.rs`

**Interfaces:**
- Produces: `Client::with_http_client(self, http: reqwest::Client) -> Client`. Doc comment: replaces the default client, e.g. to set timeouts/proxy; the default has no request timeout for `complete`/`stream_raw`.

- [ ] **Step 1: Write the failing test** `injected_client_timeout_surfaces_as_transport_error`: wiremock responds 200 with `.set_delay(Duration::from_millis(500))`; client built with `reqwest::Client::builder().timeout(Duration::from_millis(50)).build().unwrap()` passed to `with_http_client`; assert `matches!(err, Error::Transport { .. })`. (`reqwest` becomes a dev-visible dependency already, no change needed.)
- [ ] **Step 2: Run** `cargo test injected_client` — Expected: compile FAIL.
- [ ] **Step 3: Implement** `with_http_client` next to `with_base_url`.
- [ ] **Step 4: Run** `cargo test` — Expected: all PASS.
- [ ] **Step 5: Commit** `feat: Client::with_http_client`.

### Task 4: TLS features, docs, full verification

**Files:**
- Modify: `Cargo.toml`, `CLAUDE.md`, `src/lib.rs` (crate docs)

**Interfaces:**
- Produces: crate features `rustls` (default, `reqwest/rustls-tls-native-roots`) and `native-tls` (`reqwest/native-tls`); reqwest dependency with `default-features = false` and features `json`, `stream`, `charset`, `http2`, `system-proxy`.

- [ ] **Step 1: Edit `Cargo.toml`** as specified. Crate docs in `src/lib.rs`: one short paragraph on the features, that `--no-default-features` has no TLS (HTTPS fails at runtime), and that with both enabled reqwest prefers native-tls.
- [ ] **Step 2: Update `CLAUDE.md`** Layout: remove the `StreamEvent` note, mention `Role`, features, and `with_http_client`.
- [ ] **Step 3: Verify the matrix** — run each and expect success: `cargo fmt --check`; `cargo clippy --all-targets -- -D warnings`; `cargo test`; `cargo clippy --all-targets --no-default-features --features native-tls -- -D warnings`; `cargo test --no-default-features --features native-tls`; `cargo check --all-targets --features native-tls` (both TLS features on).
- [ ] **Step 4: Commit** `refactor!: select TLS backend by feature (rustls default)` with the full `BREAKING CHANGE:` footer from Global Constraints.
