//! Parse and format durations and UTC timestamps.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::{Error, ErrorKind, Result};

const SECONDS_PER_MINUTE: u64 = 60;
const SECONDS_PER_HOUR: u64 = 3_600;
const MILLIS_PER_SECOND: u64 = 1_000;
const MAX_DELAY_SECONDS: u64 = 60;
const MAX_DELAY_MILLIS: u64 = MAX_DELAY_SECONDS * MILLIS_PER_SECOND;
const MAX_SPAN_HOURS: u64 = 1_000;
const MAX_SPAN_SECONDS: u64 = MAX_SPAN_HOURS * SECONDS_PER_HOUR;
const UNIX_EPOCH_RFC3339: &str = "1970-01-01T00:00:00Z";

/// The maximum permitted delay between two remote keys (60 seconds).
pub const MAX_DELAY: Duration = Duration::from_secs(MAX_DELAY_SECONDS);

/// Parse a delay string with a whole number and one unit: `ms` or `s`.
///
/// Zero is permitted. The upper limit is [`MAX_DELAY`]. The text accepts no space,
/// no sign, and no fraction.
pub fn parse_delay(text: &str) -> Result<Duration> {
    let (digits, is_millis) = if let Some(rest) = text.strip_suffix("ms") {
        (rest, true)
    } else if let Some(rest) = text.strip_suffix('s') {
        (rest, false)
    } else {
        return Err(invalid_delay(text));
    };

    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid_delay(text));
    }

    let value = digits.parse::<u64>().map_err(|_| invalid_delay(text))?;
    if is_millis {
        if value > MAX_DELAY_MILLIS {
            return Err(delay_above_limit(text));
        }
        Ok(Duration::from_millis(value))
    } else {
        if value > MAX_DELAY_SECONDS {
            return Err(delay_above_limit(text));
        }
        Ok(Duration::from_secs(value))
    }
}

/// Parse a positive duration string with one unit: `s`, `m`, or `h`.
///
/// The text accepts no space, no sign, and no fraction. The upper limit is 1000 hours.
pub fn parse_span(text: &str) -> Result<Duration> {
    let (digits, scale) = if let Some(rest) = text.strip_suffix('s') {
        (rest, 1)
    } else if let Some(rest) = text.strip_suffix('m') {
        (rest, SECONDS_PER_MINUTE)
    } else if let Some(rest) = text.strip_suffix('h') {
        (rest, SECONDS_PER_HOUR)
    } else {
        return Err(invalid_span(text));
    };

    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid_span(text));
    }

    let value = digits.parse::<u64>().map_err(|_| invalid_span(text))?;
    if value == 0 {
        return Err(invalid_span(text));
    }

    let seconds = value.checked_mul(scale).ok_or_else(|| invalid_span(text))?;
    if seconds > MAX_SPAN_SECONDS {
        return Err(Error::new(
            ErrorKind::Usage,
            format!(
                "the time '{text}' is above the limit of {MAX_SPAN_HOURS}h; use a whole number and s, m, or h, for example 90s, 30m, or 2h"
            ),
        ));
    }

    Ok(Duration::from_secs(seconds))
}

/// Format a duration with the largest unit that divides the whole seconds with no remainder.
///
/// This function ignores parts of a second.
pub fn format_span(span: Duration) -> String {
    let seconds = span.as_secs();
    if seconds == 0 {
        return String::from("0s");
    }
    if seconds.is_multiple_of(SECONDS_PER_HOUR) {
        format!("{}h", seconds / SECONDS_PER_HOUR)
    } else if seconds.is_multiple_of(SECONDS_PER_MINUTE) {
        format!("{}m", seconds / SECONDS_PER_MINUTE)
    } else {
        format!("{seconds}s")
    }
}

/// Format a timestamp as RFC 3339 in UTC with whole seconds and the suffix `Z`.
///
/// A time before 1970 or out of range returns the text for `UNIX_EPOCH`.
pub fn format_timestamp(at: SystemTime) -> String {
    let seconds = at
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok());
    let timestamp = seconds
        .and_then(|whole| OffsetDateTime::from_unix_timestamp(whole).ok())
        .unwrap_or(OffsetDateTime::UNIX_EPOCH);
    timestamp
        .format(&Rfc3339)
        .unwrap_or_else(|_| String::from(UNIX_EPOCH_RFC3339))
}

/// Parse an RFC 3339 timestamp into a [`SystemTime`].
///
/// Return `None` when the text is not valid or is outside the supported range.
pub(crate) fn parse_timestamp(text: &str) -> Option<SystemTime> {
    let parsed = OffsetDateTime::parse(text, &Rfc3339).ok()?;
    let seconds = parsed.unix_timestamp();
    let nanos = parsed.nanosecond();
    if let Ok(whole) = u64::try_from(seconds) {
        UNIX_EPOCH.checked_add(Duration::new(whole, nanos))
    } else {
        let abs_seconds = seconds.unsigned_abs();
        if nanos == 0 {
            UNIX_EPOCH.checked_sub(Duration::from_secs(abs_seconds))
        } else {
            let sub_seconds = abs_seconds.checked_sub(1)?;
            UNIX_EPOCH.checked_sub(Duration::new(sub_seconds, 1_000_000_000 - nanos))
        }
    }
}

fn invalid_span(text: &str) -> Error {
    Error::new(
        ErrorKind::Usage,
        format!(
            "the time '{text}' is not valid; use a whole number and s, m, or h, for example 90s, 30m, or 2h"
        ),
    )
}

fn invalid_delay(text: &str) -> Error {
    Error::new(
        ErrorKind::Usage,
        format!(
            "the delay '{text}' is not valid; use a whole number and ms or s, for example 0ms, 300ms, or 2s"
        ),
    )
}

fn delay_above_limit(text: &str) -> Error {
    Error::new(
        ErrorKind::Usage,
        format!(
            "the delay '{text}' is above the limit of {MAX_DELAY_SECONDS}s; use a whole number and ms or s, for example 0ms, 300ms, or 2s"
        ),
    )
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::{
        MAX_DELAY, format_span, format_timestamp, parse_delay, parse_span, parse_timestamp,
    };
    use crate::ErrorKind;

    #[test]
    fn parse_delay_accepts_valid_forms() {
        let cases = [
            ("0ms", Duration::from_millis(0)),
            ("0s", Duration::from_secs(0)),
            ("300ms", Duration::from_millis(300)),
            ("2s", Duration::from_secs(2)),
            ("60s", MAX_DELAY),
            ("60000ms", MAX_DELAY),
        ];
        for (input, expected) in cases {
            assert_eq!(parse_delay(input).ok(), Some(expected), "input: {input}");
        }
    }

    #[test]
    fn parse_delay_refuses_invalid_forms() {
        let cases = [
            "",
            "ms",
            "s",
            "10",
            "61s",
            "60001ms",
            "1m",
            "1.5s",
            "100 ms",
            " 10ms",
            "10ms ",
            "-1ms",
            "+1ms",
            "99999999999999999999999ms",
            "18446744073709551615s",
        ];
        for input in cases {
            let err = parse_delay(input).expect_err(input);
            assert_eq!(err.kind(), ErrorKind::Usage, "input: {input}");
            assert!(
                err.message().contains("0ms, 300ms, or 2s"),
                "input: {input}, message: {}",
                err.message()
            );
        }
        assert_eq!(
            parse_span("300ms").expect_err("span rejects ms").kind(),
            ErrorKind::Usage
        );
    }

    #[test]
    fn parse_span_accepts_valid_forms() {
        let cases = [
            ("90s", Duration::from_secs(90)),
            ("30m", Duration::from_secs(1_800)),
            ("2h", Duration::from_secs(7_200)),
            ("1h", Duration::from_secs(3_600)),
            ("1000h", Duration::from_secs(3_600_000)),
        ];
        for (input, expected) in cases {
            assert_eq!(parse_span(input).ok(), Some(expected), "input: {input}");
        }
    }

    #[test]
    fn parse_span_refuses_invalid_forms() {
        let cases = [
            "",
            "0s",
            "-5m",
            "1.5h",
            "5 m",
            "5",
            "5d",
            "m",
            "+5m",
            "1001h",
            "3600001s",
            "99999999999999999999999s",
            "18446744073709551615h",
        ];
        for input in cases {
            let err = parse_span(input).expect_err(input);
            assert_eq!(err.kind(), ErrorKind::Usage, "input: {input}");
            assert!(
                err.message().contains("90s, 30m, or 2h"),
                "input: {input}, message: {}",
                err.message()
            );
        }
    }

    #[test]
    fn format_span_uses_largest_exact_unit() {
        assert_eq!(format_span(Duration::from_secs(3_600)), "1h");
        assert_eq!(format_span(Duration::from_secs(5_400)), "90m");
        assert_eq!(format_span(Duration::from_secs(90)), "90s");
        assert_eq!(format_span(Duration::from_secs(0)), "0s");
        assert_eq!(format_span(Duration::new(90, 999_999_999)), "90s");
    }

    #[test]
    fn format_timestamp_formats_utc_and_falls_back() {
        let at = UNIX_EPOCH + Duration::from_secs(1_767_225_600);
        assert_eq!(format_timestamp(at), "2026-01-01T00:00:00Z");

        let before_epoch = UNIX_EPOCH - Duration::from_secs(1);
        assert_eq!(format_timestamp(before_epoch), "1970-01-01T00:00:00Z");

        let out_of_range = UNIX_EPOCH + Duration::from_secs(300_000_000_000);
        assert_eq!(format_timestamp(out_of_range), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn parse_timestamp_handles_utc_offsets_and_invalid_text() {
        let expected = UNIX_EPOCH + Duration::from_secs(1_767_225_600);
        assert_eq!(parse_timestamp("2026-01-01T00:00:00Z"), Some(expected));
        assert_eq!(parse_timestamp("2026-01-01T02:30:00+02:30"), Some(expected));
        assert_eq!(parse_timestamp("2025-12-31T19:00:00-05:00"), Some(expected));
        assert_eq!(
            parse_timestamp("2026-01-01T00:00:00.5Z"),
            Some(expected + Duration::from_millis(500))
        );
        assert_eq!(
            parse_timestamp("1969-12-31T23:59:59Z"),
            Some(UNIX_EPOCH - Duration::from_secs(1))
        );
        assert_eq!(
            parse_timestamp("1969-12-31T23:59:59.25Z"),
            Some(UNIX_EPOCH - Duration::from_millis(750))
        );

        let invalid = [
            "",
            "not-a-timestamp",
            "2026-01-01",
            "2026-01-01T00:00:00",
            "2026-13-01T00:00:00Z",
        ];
        for text in invalid {
            assert_eq!(parse_timestamp(text), None, "input: {text}");
        }
    }
}
