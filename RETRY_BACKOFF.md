# Idea: retry with backoff

Not implemented. The client currently fails on the first error, and completion calls
have no timeout (only `model_status` has 10 s).

## Retry

- Retry only transient failures: HTTP 408, 429, 500, 502, 503, 504, **529** (Anthropic
  "overloaded"), and transport errors (connect, timeout). Never retry other 4xx.
- Honour the `retry-after` header on 429/529 when present; otherwise exponential backoff
  with full jitter, e.g. `sleep = rand(0, min(cap, base * 2^attempt))`, base 500 ms, cap 30 s.
- Default 3 retries; configurable through a `RetryPolicy { max_retries, base, cap }`
  on the builder, with `RetryPolicy::none()` to opt out.
- Retrying `complete()` is acceptable but not free: after a read timeout or a transport error
  the server may already have generated (and billed) the response. Bound the total elapsed
  time, not only the attempt count.
- Cap `retry-after` at `cap`; if the server asks for longer, give up instead of stalling.

## Streaming

- Retry only until the response headers arrive. Once bytes are flowing, a retry would
  duplicate or lose output, so surface the error to the caller.

- Anthropic can send `event: error` (e.g. `overloaded_error`) inside a stream that started
  with HTTP 200. Header-level retry never sees it; the caller has to handle it.

## Timeouts

- Add a per-request timeout (e.g. 120 s non-streaming) and a connect timeout (10 s).
- For streaming, a timeout on idle time between chunks rather than on the whole body (`reqwest::ClientBuilder::read_timeout`).

## Observability

- `tracing` event per retry with attempt, status and the chosen delay.
- Include the attempt count in `Error::Api` / `Error::Transport` after giving up.

## Tests (wiremock)

- 529 twice, then 200 -> succeeds after two retries.
- 400 -> no retry.
- `retry-after: 1` is respected (use paused tokio time).
- Stream error after the first chunk is not retried.
