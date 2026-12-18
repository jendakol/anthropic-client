# Messages API 0.2 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Extend `anthropic-client` so an application can run an agent chat on it without raw JSON: typed request/response, lossless content storage, `create`, parsed SSE streaming with an accumulator, timeouts, retry, `count_tokens`, structured output, prompt caching and a configurable `anthropic-version`.

**Architecture:** Single crate. Content blocks are a thin envelope over `serde_json::Value` (lossless by construction) with typed accessors. Requests are built with builders and validated before sending. One shared internal `send()` path owns headers, `anthropic-version`, `betas`, timeouts, retry and error parsing. Streaming is a byte-level SSE parser feeding `EventStream` and `MessageAccumulator`.

**Tech Stack:** Rust 2024, reqwest 0.12, serde + serde_json (`preserve_order`), thiserror 2, futures, bytes, tokio (`time`, runtime dependency), wiremock (tests).

**Source requirements:** `/temp/2026-12-18-anthropic-client-pozadavky.md` (outside the repo). Where this plan deviates from it, the deviation is listed in "Deviations from the requirements".

## Decisions (made by the user, 2026-12-18)

- Breaking changes allowed; version becomes 0.2.0 in the first breaking commit.
- One branch `feat/v0-2-api`, no PR, no push unless told.
- Content is a raw `Value` envelope with typed accessors.
- `tokio` (feature `time`) is a regular dependency; `serde_json` gets `preserve_order`; no `arbitrary_precision`.
- Assumption (not yet confirmed by the user): a timeout from an injected `reqwest::Client` becomes the new `Error::Timeout` (it was `Transport`). Flip in Task 3 if the user disagrees.

## Global Constraints

- No real API keys anywhere, including tests (placeholders only). Run `sage:security-awareness` before Task 2 (headers, credentials, network code).
- Comments brief, English, only for non-obvious why. No application-specific names in library code.
- Before every commit: `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test`. Also `cargo test --no-default-features --features native-tls` in Tasks 1 and 3.
- Conventional commits; breaking commits use `feat!:` with a `BREAKING CHANGE:` footer. Trailers: `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>` and `Claude-Session: https://claude.ai/code/session_01MEeawzQfviiq35JF5zuXVL`.
- Existing `complete`, `stream_raw`, `model_status` keep their signatures. New functionality is added as new methods; do not change old parameters.
- Tests use wiremock only; no real sleeping longer than ~50 ms (retry policy with ms values is injectable).
- "Lossless" means semantic equality of `Value` and preserved key order, not byte equality (numbers like `1e2` re-serialize as `100.0`). State this in the README.

## Verified API facts the code must respect

(from the claude-api skill reference docs; items marked *assumed* are standard behaviour not found there and need a test plus a README note)

- Empty `thinking` blocks (`thinking: ""` plus `signature`) are the default on current models: never drop or skip them when serializing.
- API version `2026-10-21` rejects `temperature`/`top_p`/`top_k` (400) on every model; `document` in an assistant message and `text` with non-empty `citations` in a user message are 400.
- Max 4 cache breakpoints; top-level `cache_control` uses one slot; `ttl` is `"5m"` or `"1h"`, longer before shorter; below the minimum prefix nothing is cached silently.
- Mid-conversation `role:"system"` messages: not `messages[0]`, must follow a `user` message (or assistant ending in server-tool use), 400 if they carry `cache_control`.
- `stop_details` is only set when `stop_reason == "refusal"`; error `type` set is open (529 `overloaded_error`, 402 `billing_error`, 403 `permission_error`).
- Error body: `{"type":"error","error":{"type","message"},"request_id"}`.
- `count_tokens`: `POST /v1/messages/count_tokens` -> `input_tokens`.
- `thinking.display` and `ToolChoice`/effort values are open sets; `thinking.block_binding` needs beta `thinking-binding-controls-2026-08-01` (goes through `extra`/`betas`).
- *assumed:* `request-id` response header; retry on 408/409/429/5xx and connect errors; `retry-after` in seconds or HTTP-date.

## Review Focus

- Round-trip corpus: unknown-only fields, nested `cache_control`/`citations`, `null`, u64 > 2^53, `1.0`, empty `thinking`, `redacted_thinking`, `tool_result` with string and array content, Unicode/escapes. Full `Response`: `from_str(raw) -> to_string -> from_str` equal.
- `extra` colliding with typed request fields (`model`, `stream`, ...) is an error, never a silent override.
- Stream truncated without `message_stop` is `Error::Stream`, never a successful `Response`.
- Retry never fires after the first non-ping event, after a read timeout, or for `model_status`.
- `Client` `Debug` still redacts the API key (existing test `debug_redacts_api_key`).
- Both TLS feature builds compile and pass.

## Deviations from the requirements

- Acceptance point "existing tests pass unchanged" is dropped: `api_error_keeps_status_and_body` and `injected_client_timeout_surfaces_as_transport_error` change (Error shape, `Timeout`).
- "Byte-identical" becomes "semantically identical, key order preserved".
- `tools` is an enum with a `Raw(Value)` variant (server tools). Request types use builders instead of `non_exhaustive` struct literals. `count_tokens` returns `TokenCount`, not `u32`.
- Retry only on connect errors and status codes (not after body sent / read timeout) to avoid duplicate paid generations.

---

### Task 1: Types, request builder, validation

**Files:**
- Modify: `Cargo.toml` (version 0.2.0, `serde_json` `preserve_order`), `src/types.rs`, `src/lib.rs`, `src/client.rs` (only the new `anthropic_version`/`betas` fields on `Client`, with `with_anthropic_version`), `tests/client.rs` (only where types changed)
- Create: `src/content.rs`, `src/request.rs`, `src/response.rs`, `tests/types.rs`

**Interfaces:**
- `ContentBlock(serde_json::Value)`, serde-transparent. Constructors: `text`, `tool_use`, `tool_result(id, content, is_error)`, `image`/`document` with explicit source (base64 / url), `from_value`. Accessors: `kind() -> &str`, `as_text()`, `as_thinking()`, `as_tool_use() -> Option<ToolUseRef{id,name,input}>`, `as_value()`, `into_value()`. `with_cache_control(CacheControl)`.
- `Role { User, Assistant, System }` + `Deserialize`; `Message` gets `Deserialize`; content stays `Value`-compatible (`Message::with_blocks(role, Vec<ContentBlock>)`).
- `CacheControl { ttl: Ttl }`, `Ttl::{FiveMinutes, OneHour}` (serialized `"5m"`/`"1h"`).
- `ToolDef` enum: `Custom(Tool)` / `Raw(Value)`; `Tool` gains `eager_input_streaming`, `cache_control`, `strict`.
- `ToolChoice`, `ThinkingConfig`, `Effort`, `Display`: closed variants plus `Other(...)` that serializes the original value; custom `Deserialize` (no `#[serde(other)]`).
- `MessagesRequest::builder(model, max_tokens)` with `system`, `messages`, `tools`, `tool_choice`, `thinking`, `effort`, `output_format`, `cache_control` (top-level), `betas`, `extra: Map`. `build() -> Result<MessagesRequest, Error>` validates: cache breakpoints (<= 4 incl. top-level, TTL ordering, top-level TTL equals last explicit), mid-conversation `system` rules, `extra` key collisions (incl. `stream`), `betas` header-safe (no CR/LF, empty vec sends no header), no `cache_control` on `system` messages.
- `Response { id, model, role, content: Vec<ContentBlock>, stop_reason: Option<StopReason>, stop_sequence, stop_details, usage: Usage, extra }`, `StopReason` open enum keeping the original string; `Usage` with cache read/creation tokens and `extra`; all `#[non_exhaustive]`.
- Preliminary `Error::InvalidRequest(String)` is added here (Error is reworked in Task 2); keep `non_exhaustive`.

- [ ] **Step 1: Write the failing tests** in `tests/types.rs`: the round-trip corpus from Review Focus (including empty `thinking` kept), `Response` full round-trip with unknown top-level fields, open-enum round-trip (`StopReason`, `Display`, effort), builder validation errors (5 breakpoints, 4 explicit + top-level, TTL order, system at `messages[0]`, system with `cache_control`, `extra` containing `model`/`stream`, `betas` with `\n`), empty `betas` yields no header value.
- [ ] **Step 2: Run, verify they fail** (`cargo test --test types`).
- [ ] **Step 3: Implement** the types and validation. Bump version to 0.2.0.
- [ ] **Step 4: Run** fmt, clippy, `cargo test`, native-tls matrix; all green.
- [ ] **Step 5: Commit** `feat!: typed request/response and lossless content blocks`, BREAKING CHANGE footer: `Message`/`Role` (`System`, `Deserialize`), `Tool` fields, `serde_json` `preserve_order`.

### Task 2: Error rework, `create`, shared send path, request-id

**Files:**
- Modify: `src/error.rs`, `src/client.rs`, `tests/client.rs`
- Create: `tests/create.rs`

**Interfaces:**
- `Error::Api { status: u16, kind: Option<String>, message: String, request_id: Option<String>, body: String }` (`body` truncated to 2048 B; `kind`/`message`/`request_id` parsed from the full body, tolerant to non-JSON bodies; `request_id` falls back from header `request-id` to body). Display: `Anthropic API error {status} ({kind}): {message} [request-id]` with graceful fallbacks.
- `Error::{Transport, Decode, Serialize, InvalidRequest, Stream(String)}`; `Timeout` is added in Task 3.
- `Client::create(&MessagesRequest) -> Result<Response, Error>`; internal `send()` adds `x-api-key`, `anthropic-version` (default `2023-06-01`, overridable), `anthropic-beta` (joined `betas`), content-type; `complete`, `stream_raw`, `model_status` reuse it (`model_status` keeps its own status mapping).
- `Response` exposes the request id (`Response::request_id()`), taken from the header.

- [ ] **Step 1: Write failing tests** in `tests/create.rs`: success with thinking + tool_use + text; error JSON (529 `overloaded_error`) -> `kind`, `message`, `request_id`; non-JSON body keeps status/body; `anthropic-version` and `anthropic-beta` headers asserted via wiremock matchers; header absent when `betas` empty; `Debug` still redacts the key.
- [ ] **Step 2: Run, verify failure.**
- [ ] **Step 3: Update `tests/client.rs`** for the new `Error::Api` shape (`api_error_keeps_status_and_body`) in the same commit.
- [ ] **Step 4: Implement**; run `sage:security-awareness` first. Run fmt, clippy, tests.
- [ ] **Step 5: Commit** `feat!: structured API errors and Client::create`, BREAKING CHANGE footer: `Error::Api` fields, `Error::InvalidRequest`/`Stream` variants.

### Task 3: Timeouts

**Files:**
- Modify: `Cargo.toml` (`tokio` with `time` as dependency), `src/error.rs`, `src/client.rs`, `tests/client.rs`
- Create: `tests/timeout.rs`

**Interfaces:**
- `Error::Timeout(TimeoutKind)` with `Connect`, `Total`, `Idle`; reqwest timeouts map to it, including those from an injected client (assumption above).
- `Client::with_timeouts(Timeouts { connect, total, idle })`; defaults: connect 10 s, total 10 min for `create`/`count_tokens` only (never for streams), idle 60 s for streams.
- Idle timer is our own wrapper over the byte stream (works with `with_http_client`); applies to `stream_raw` too so raw and parsed streams behave alike.

- [ ] **Step 1: Write failing tests**: total timeout on `create` via wiremock `set_delay`; connect timeout; idle timeout with a small tokio TCP server that sends one chunk then stalls (wiremock cannot do slow chunks); stream is not subject to total timeout; update `injected_client_timeout_surfaces_as_transport_error` to expect `Error::Timeout`.
- [ ] **Step 2: Run, verify failure.**
- [ ] **Step 3: Implement**; fmt, clippy, tests, native-tls matrix.
- [ ] **Step 4: Commit** `feat!: configurable timeouts and Error::Timeout`, BREAKING CHANGE footer: timeouts from an injected client now surface as `Error::Timeout`.

### Task 4: Retry

**Files:**
- Modify: `src/client.rs`, `src/error.rs`
- Create: `src/retry.rs`, `tests/retry.rs`

**Interfaces:**
- `RetryPolicy { max_retries: u32 (default 3), base: Duration, cap: Duration, jitter: bool }` with `RetryPolicy::none()`; set via `Client::with_retry`. Values in ms are usable in tests.
- Retry on connect errors and statuses 408, 409, 429, 500, 502, 503, 504, 529. Exponential backoff with jitter (no new `rand` dependency; derive jitter from a small internal PRNG seeded from the clock). `retry-after` honoured in seconds or HTTP-date; invalid/negative ignored; above `cap` -> give up and return the error.
- Not retried: read/total/idle timeouts, anything after the first non-ping stream event, `model_status`, 4xx other than the list.
- `stream()` (Task 5) retries until the first non-ping event, including `event: error` as the first event (`overloaded_error` is retried).

- [ ] **Step 1: Write failing tests** (wiremock `up_to_n_times` sequences, ms policy): 529 then 200 succeeds; `retry-after` seconds and HTTP-date; `retry-after` above cap gives up; 400 not retried; read timeout not retried; `max_retries` exhausted returns last error; `model_status` does not retry (429 -> `Unknown(429)` as before).
- [ ] **Step 2: Run, verify failure.**
- [ ] **Step 3: Implement**; fmt, clippy, tests.
- [ ] **Step 4: Commit** `feat: retry with backoff for create and count_tokens`. No breaking change (opt-out via `RetryPolicy::none()`; note the default changes latency on 5xx in the message).

### Task 5: SSE parser, `EventStream`, `MessageAccumulator`

**Files:**
- Create: `src/sse.rs`, `src/stream.rs`, `tests/stream.rs`
- Modify: `src/client.rs`, `src/lib.rs`

**Interfaces:**
- Byte-level SSE parser: `\r\n`/`\n`, multi-line `data:`, comment lines, multiple events per chunk, UTF-8 split across chunks. Event type comes from `data.type`.
- `StreamEvent`-like value type `Event` (open: unknown types become `Event::Other(Value)`), `Client::stream(&MessagesRequest) -> Result<EventStream, Error>`; reads until the first non-ping event before returning (needed for retry); `EventStream: Stream<Item=Result<Event, Error>>`, fused after the first `Err`; `ping` surfaced but ignorable; `event: error` after the first event -> `Error::Api`/`Stream`.
- `MessageAccumulator::push(&Event)` / `finish() -> Result<Response, AccumulatorError>`; `AccumulatorError` carries the partial `Response`. Handles `text_delta`, `input_json_delta` (empty -> `{}`; invalid/truncated -> error with partial), `thinking_delta`, `signature_delta`, `citations_delta`, `server_tool_use` and unknown block types (content from `content_block_start`), cumulative `usage` from `message_delta` merged over `message_start`, `stop_reason`/`stop_details`. Mid-stream `refusal` is a valid end. EOF without `message_stop` -> `Error::Stream`. Unknown delta for a known block is an error, not silently dropped. Out-of-order or unknown index is an error.
- `Client::stream_response(&MessagesRequest) -> Result<Response, Error>` convenience (collects with the accumulator).
- Sets `stream: true` itself; `extra` containing `stream` already rejected in Task 1.

- [ ] **Step 1: Write failing tests**: parser edge cases (split UTF-8, CRLF, multiline data, comments, many events per chunk); accumulator equals `create` output for thinking+tool_use+text (compare content, stop_reason, usage, not `id`); empty tool input; truncated tool JSON; mid-stream refusal; EOF without `message_stop`; `event: error` first event retried then succeeds (uses Task 4 policy); `event: error` after first event not retried; `ping` before first event; stream fused after `Err`; idle timeout from Task 3 surfaces as `Error::Timeout(Idle)`.
- [ ] **Step 2: Run, verify failure.**
- [ ] **Step 3: Implement**; fmt, clippy, tests, native-tls matrix.
- [ ] **Step 4: Commit** `feat: parsed SSE streaming and MessageAccumulator`.

### Task 6: `count_tokens`, structured output

**Files:**
- Modify: `src/client.rs`, `src/response.rs`
- Create: `tests/count_tokens.rs`, `tests/structured.rs`

**Interfaces:**
- `Client::count_tokens(&MessagesRequest) -> Result<TokenCount, Error>` where `TokenCount { input_tokens: u32, extra }`; reuses `send()` (retry, headers, betas); strips fields the endpoint rejects (`max_tokens`, `stream`) before sending.
- `Client::create_json<T: DeserializeOwned>(&MessagesRequest) -> Result<(T, Response), Error>`: joins all text blocks; `refusal` and `max_tokens` stop reasons return `Error::Refusal`/`Error::Truncated` (new non_exhaustive variants), not `Decode`.
- `Response::refusal()` and fallback-block helpers (`kind == "fallback"`) as accessors only; no fallback logic in the client.

- [ ] **Step 1: Write failing tests**: `count_tokens` path, body without `max_tokens`, parsed result; `create_json` happy path with several text blocks; refusal and `max_tokens` give distinct errors; invalid JSON gives `Decode`.
- [ ] **Step 2: Run, verify failure.**
- [ ] **Step 3: Implement**; fmt, clippy, tests.
- [ ] **Step 4: Commit** `feat: count_tokens and create_json`.

### Task 7: Docs and cleanup

**Files:**
- Create: `README.md`
- Modify: `CLAUDE.md` (layout section), `RETRY_BACKOFF.md` (rewrite as "implemented behaviour" or delete; it contradicts the 10 min total timeout and mentions `tracing`)

- [ ] **Step 1:** README: usage for `create`, `stream`, accumulator, history round-trip, cache control, `betas`, versioning; list the *assumed* behaviours (`request-id` header, retry statuses, `retry-after`) and the "semantic, not byte-identical" statement.
- [ ] **Step 2:** Update `CLAUDE.md` layout; resolve `RETRY_BACKOFF.md`.
- [ ] **Step 3:** fmt, clippy, tests, both TLS builds.
- [ ] **Step 4: Commit** `docs: document 0.2 API`.
- [ ] **Step 5:** Final whole-branch adversarial review (`devils-advocate`, opus) before calling the branch done; report to the user. Do not push, do not open a PR.
