use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::{Error, TimeoutKind};

/// Retry policy for `create`. Streams are retried by `stream` until the
/// first non-ping event. Never retried: read, total or idle timeouts, other
/// transport errors after the request was sent, and `model_status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct RetryPolicy {
    pub max_retries: u32,
    /// Delay before the first retry; doubles each attempt.
    pub base: Duration,
    /// Upper bound for a computed delay and for an honoured `retry-after`.
    pub cap: Duration,
    /// Randomise each delay within [d/2, d].
    pub jitter: bool,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 3,
            base: Duration::from_millis(500),
            cap: Duration::from_secs(30),
            jitter: true,
        }
    }
}

impl RetryPolicy {
    pub fn none() -> Self {
        Self {
            max_retries: 0,
            ..Self::default()
        }
    }

    pub fn max_retries(mut self, n: u32) -> Self {
        self.max_retries = n;
        self
    }

    pub fn base(mut self, d: Duration) -> Self {
        self.base = d;
        self
    }

    pub fn cap(mut self, d: Duration) -> Self {
        self.cap = d;
        self
    }

    pub fn jitter(mut self, on: bool) -> Self {
        self.jitter = on;
        self
    }

    /// Delay before retry number `attempt` (0-based), or `None` to give up
    /// because the server asked for longer than `cap`.
    pub(crate) fn delay(&self, attempt: u32, retry_after: Option<Duration>) -> Option<Duration> {
        if let Some(ra) = retry_after {
            return (ra <= self.cap).then_some(ra);
        }
        let exp = self
            .base
            .saturating_mul(2u32.saturating_pow(attempt.min(30)));
        let d = exp.min(self.cap);
        Some(if self.jitter { jittered(d, attempt) } else { d })
    }
}

fn jittered(d: Duration, attempt: u32) -> Duration {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |t| t.subsec_nanos() as u64 ^ t.as_secs());
    let mut x = nanos ^ (u64::from(attempt) + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    let half = d / 2;
    half + half.mul_f64((x % 10_001) as f64 / 10_000.0)
}

/// Statuses worth retrying: timeouts, conflicts, rate limits, server errors
/// and overload (529).
pub(crate) fn retryable(err: &Error) -> bool {
    match err {
        Error::Api { status, kind, .. } => {
            matches!(status, 408 | 409 | 429 | 500 | 502 | 503 | 504 | 529)
                // An `error` event on a 2xx stream carries no status of its own.
                || (*status < 300
                    && matches!(
                        kind.as_deref(),
                        Some("overloaded_error" | "api_error" | "rate_limit_error" | "timeout_error")
                    ))
        }
        // Nothing was sent yet.
        Error::Timeout(TimeoutKind::Connect) => true,
        Error::Transport { source } => source.is_connect(),
        _ => false,
    }
}

/// `retry-after` as delta-seconds or an HTTP-date; invalid values are ignored.
pub(crate) fn parse_retry_after(value: &str, now: SystemTime) -> Option<Duration> {
    let v = value.trim();
    if let Ok(secs) = v.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    let when = parse_http_date(v)?;
    Some(when.duration_since(now).unwrap_or(Duration::ZERO))
}

/// IMF-fixdate only: `Sun, 06 Nov 1994 08:49:37 GMT`.
fn parse_http_date(v: &str) -> Option<SystemTime> {
    let parts: Vec<&str> = v.split_whitespace().collect();
    let [_, day, mon, year, time, "GMT"] = parts.as_slice() else {
        return None;
    };
    let day: i64 = day.parse().ok()?;
    let year: i64 = year.parse().ok()?;
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|m| m == mon)? as i64
        + 1;
    let mut t = time.split(':').map(|p| p.parse::<i64>().ok());
    let (h, m, s) = (t.next()??, t.next()??, t.next()??);
    if !(1..=31).contains(&day)
        || !(0..24).contains(&h)
        || !(0..60).contains(&m)
        || !(0..61).contains(&s)
    {
        return None;
    }
    if !(1970..=9999).contains(&year) {
        return None;
    }
    let secs = days_from_civil(year, month, day) * 86_400 + h * 3600 + m * 60 + s;
    u64::try_from(secs)
        .ok()
        .map(|s| UNIX_EPOCH + Duration::from_secs(s))
}

/// Days since 1970-01-01 (Hinnant's civil-date algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn absurd_http_dates_do_not_panic() {
        let now = at(0);
        for d in [
            "Sun, 06 Nov 99999999999999 08:49:37 GMT",
            "Sun, 06 Nov -9223372036854775808 08:49:37 GMT",
            "Sun, 06 Nov 1969 08:49:37 GMT",
        ] {
            assert_eq!(parse_retry_after(d, now), None, "{d}");
        }
    }

    #[test]
    fn parses_seconds_and_rejects_garbage() {
        let now = at(0);
        assert_eq!(parse_retry_after("7", now), Some(Duration::from_secs(7)));
        assert_eq!(parse_retry_after(" 0 ", now), Some(Duration::ZERO));
        assert_eq!(parse_retry_after("-5", now), None);
        assert_eq!(parse_retry_after("1.5", now), None);
        assert_eq!(parse_retry_after("soon", now), None);
        assert_eq!(parse_retry_after("", now), None);
    }

    #[test]
    fn parses_http_date_relative_to_now() {
        // 784111777 is Sun, 06 Nov 1994 08:49:37 GMT.
        let date = "Sun, 06 Nov 1994 08:49:37 GMT";
        assert_eq!(
            parse_retry_after(date, at(784_111_777 - 30)),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            parse_retry_after(date, at(784_111_777 + 99)),
            Some(Duration::ZERO)
        );
        assert_eq!(
            parse_retry_after("Sun, 06 Foo 1994 08:49:37 GMT", at(0)),
            None
        );
        assert_eq!(
            parse_retry_after("Sun, 06 Nov 1994 25:49:37 GMT", at(0)),
            None
        );
    }

    #[test]
    fn delay_honours_retry_after_up_to_cap() {
        let p = RetryPolicy::default().cap(Duration::from_secs(10));
        assert_eq!(
            p.delay(0, Some(Duration::from_secs(4))),
            Some(Duration::from_secs(4))
        );
        assert_eq!(p.delay(0, Some(Duration::from_secs(11))), None);
    }

    #[test]
    fn delay_grows_exponentially_and_is_capped() {
        let p = RetryPolicy::default()
            .jitter(false)
            .base(Duration::from_millis(100))
            .cap(Duration::from_millis(500));
        let d = |n| p.delay(n, None).unwrap();
        assert_eq!(d(0), Duration::from_millis(100));
        assert_eq!(d(1), Duration::from_millis(200));
        assert_eq!(d(2), Duration::from_millis(400));
        assert_eq!(d(3), Duration::from_millis(500));
        assert_eq!(d(60), Duration::from_millis(500));
    }

    #[test]
    fn jitter_stays_within_half_to_full() {
        let p = RetryPolicy::default().base(Duration::from_millis(100));
        for attempt in 0..3 {
            let full = Duration::from_millis(100 << attempt);
            let d = p.delay(attempt, None).unwrap();
            assert!(d >= full / 2 && d <= full, "{d:?} vs {full:?}");
        }
    }
}
