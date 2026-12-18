# Harden the public API (variant B)

## Intent
Make the public surface stable enough that adding fields/variants or bumping
dependencies does not break consumers. Breaking changes are acceptable now
(`publish = false`, 0.1.0).

## Goals
- Public types can grow without a breaking change (`#[non_exhaustive]`).
- Roles are typed, not free strings.
- TLS backend is chosen by feature, rustls by default.
- Dead `StreamEvent` is gone.

## Non-goals
- Hiding reqwest completely: `Error::Transport` keeps `reqwest::Error` (variant B).
- Retry/backoff (`RETRY_BACKOFF.md`) and SSE parsing: separate follow-up work.

## Approaches considered
- A) full opacity (own error kinds, builder, no reqwest in API): cleanest, ~300 lines.
- **B) light (chosen):** reqwest stays only as an error source; less work, a
  reqwest major bump is still breaking.
- C) reqwest as part of the contract: most flexible, contradicts the goal.

## Design
- `Error`, `ModelStatus`, `Message`, `Tool`: `#[non_exhaustive]`; also on the
  struct variants of `Error` (`Api`, `Transport`), so fields (e.g. the attempt
  count planned in `RETRY_BACKOFF.md`) can be added later without a break.
  `Transport` becomes a struct variant `{ source: reqwest::Error }` (my call).
- `Error::Api { status: u16, body }`, `ModelStatus::Unknown(u16)`: drops
  `reqwest::StatusCode` from the API.
- `enum Role { User, Assistant }`, `#[non_exhaustive]`, serialized lowercase.
  `Message.role: Role`.
- Because of `non_exhaustive`, add constructors: `Message::new(role, content)`,
  `Message::user(..)`, `Message::assistant(..)`, `Tool::new(name, description, schema)`.
- `Cargo.toml`: `reqwest` with `default-features = false` + `json`, `stream`,
  `charset`, `http2`, `system-proxy` (matches reqwest 0.12.28 defaults minus TLS).
  Crate features: `rustls` (default) -> `reqwest/rustls-tls-native-roots`,
  `native-tls` -> `reqwest/native-tls`. Native roots, not `rustls-tls` (that is
  webpki-roots only and would ignore the system CA store, breaking TLS inspection
  proxies); this keeps the trust behaviour of the current native-tls build.
- No-TLS build (`--no-default-features`): documented as HTTPS-less, no `compile_error!`.
- `Client::with_http_client(reqwest::Client)`: lets consumers set timeouts, proxy, TLS.
  Chosen by the user over a dedicated timeout option; the default client stays as is
  (`complete()` has no timeout unless the consumer sets one; documented on the method).
- Remove `StreamEvent` and its export.
- Tests and `CLAUDE.md` layout updated. Commit `refactor!:` with a `BREAKING CHANGE:`
  footer listing `StreamEvent` removal, `status: u16`, `Role`, `Transport` struct
  variant, and no struct-literal construction of `Message`/`Tool`.
- Verification: fmt, clippy, tests for default features and for
  `--no-default-features --features native-tls`.

## Left to the builder
Exact constructor signatures (`impl Into<String>` etc.), whether `Role` also
gets `as_str()`.
