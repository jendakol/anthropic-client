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
- Accepting a user-supplied `reqwest::Client` (not in B; can be added later).
- Retry/backoff (`RETRY_BACKOFF.md`) and SSE parsing: separate follow-up work.

## Approaches considered
- A) full opacity (own error kinds, builder, no reqwest in API): cleanest, ~300 lines.
- **B) light (chosen):** reqwest stays only as an error source; less work, a
  reqwest major bump is still breaking.
- C) reqwest as part of the contract: most flexible, contradicts the goal.

## Design
- `Error`, `ModelStatus`, `Message`, `Tool`: `#[non_exhaustive]`.
- `Error::Api { status: u16, body }`, `ModelStatus::Unknown(u16)`: drops
  `reqwest::StatusCode` from the API.
- `enum Role { User, Assistant }`, `#[non_exhaustive]`, serialized lowercase.
  `Message.role: Role`.
- Because of `non_exhaustive`, add constructors: `Message::new(role, content)`,
  `Message::user(..)`, `Message::assistant(..)`, `Tool::new(name, description, schema)`.
- `Cargo.toml`: `reqwest` with `default-features = false` + `json`, `stream`;
  crate features `rustls` (default) -> `reqwest/rustls-tls`, `native-tls` -> `reqwest/native-tls`.
  `http2` and `charset` are kept explicitly (my call, matches current behaviour).
- Remove `StreamEvent` and its export.
- Tests and `CLAUDE.md` layout updated; the breaking changes are listed in the commit message.

## Left to the builder
Exact constructor signatures (`impl Into<String>` etc.), whether `Role` also
gets `as_str()`.
