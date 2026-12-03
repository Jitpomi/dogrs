//! Preserve human duration settings using a maintained upstream parser.
use fundu::{CustomDurationParser, CustomTimeUnit, Multiplier, TimeUnit::*};
use serde::{Deserialize, Deserializer, Serializer};
use std::time::Duration;

pub fn serialize<S: Serializer>(value: &Duration, serializer: S) -> Result<S::Ok, S::Error> {
    // Exact canonical seconds retain every nanosecond and remain readable by
    // existing consumers. The configuration wire type stays a string.
    let text = if value.subsec_nanos() == 0 {
        format!("{}s", value.as_secs())
    } else {
        format!("{}.{:09}s", value.as_secs(), value.subsec_nanos())
    };
    serializer.serialize_str(&text)
}
pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Duration, D::Error> {
    parse(&String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
}
fn copy_digits(bytes: &[u8], at: &mut usize, output: &mut String) {
    while let Some(&byte) = bytes.get(*at) {
        match byte {
            b'0'..=b'9' => output.push(char::from(byte)),
            b' ' => {}
            _ => break,
        }
        *at += 1;
    }
}

fn parse(text: &str) -> Result<Duration, &'static str> {
    let units = [
        CustomTimeUnit::with_default(NanoSecond, &["nanos", "nsec", "ns"]),
        CustomTimeUnit::with_default(MicroSecond, &["usec", "us", "µs"]),
        CustomTimeUnit::with_default(MilliSecond, &["millis", "msec", "ms"]),
        CustomTimeUnit::with_default(Second, &["seconds", "second", "secs", "sec", "s"]),
        CustomTimeUnit::with_default(Minute, &["minutes", "minute", "min", "mins", "m"]),
        CustomTimeUnit::with_default(Hour, &["hours", "hour", "hr", "hrs", "h"]),
        CustomTimeUnit::with_default(Day, &["days", "day", "d"]),
        CustomTimeUnit::with_default(Week, &["weeks", "week", "wk", "wks", "w"]),
        // Preserve the existing fixed configuration meanings, not calendar math.
        CustomTimeUnit::new(
            Second,
            &["months", "month", "M"],
            Some(Multiplier(2_630_016, 0)),
        ),
        CustomTimeUnit::new(
            Second,
            &["years", "year", "yr", "yrs", "y"],
            Some(Multiplier(31_557_600, 0)),
        ),
    ];
    let mut parser = CustomDurationParser::with_time_units(&units);
    parser
        .allow_time_unit_delimiter(true)
        .parse_multiple(true, None)
        .disable_exponent(true)
        .disable_infinity(true);
    // The previous parser ignored whitespace inside numbers, but required a
    // unit on every term. Normalize the same grammar before passing it to fundu.
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut normalized = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        let number = normalized.len();
        copy_digits(bytes, &mut at, &mut normalized);
        if normalized.len() == number {
            return Err("A token duration needs a nonnegative number and unit");
        }
        let fraction = if bytes.get(at) == Some(&b'.') {
            at += 1;
            normalized.push('.');
            let start = normalized.len();
            copy_digits(bytes, &mut at, &mut normalized);
            if normalized.len() == start {
                return Err("Invalid duration fraction");
            }
            Some(&normalized[start..])
        } else {
            None
        };
        let start = at;
        while at < bytes.len() && (bytes[at].is_ascii_alphabetic() || bytes[at] >= 128) {
            at += 1;
        }
        if at == start {
            return Err("A token duration needs an explicit unit");
        }
        let unit = &text[start..at];
        if let Some(digits) = fraction {
            let unit_duration: Duration = parser
                .parse(&format!("1{unit}"))
                .map_err(|_| "Invalid token duration")?
                .try_into()
                .map_err(|_| "Invalid token duration unit")?;
            validate_fraction(digits, unit_duration)?;
        }
        normalized.push_str(unit);
        normalized.push(' ');
    }
    if normalized.is_empty() {
        return Err("Duration is empty");
    }
    let duration: Duration = parser
        .parse(normalized.trim_end())
        .map_err(|_| "Invalid token duration")?
        .try_into()
        .map_err(|_| "Token duration is out of range")?;
    // Fundu saturates enormous values. Token arithmetic uses checked i64 Unix
    // seconds; reject unrepresentable settings rather than silently saturating.
    if duration.as_secs() > i64::MAX as u64 {
        return Err("Token duration is out of range");
    }
    Ok(duration)
}
// Match the previous parser's precision: units from hours up use whole
// seconds, smaller units use whole nanoseconds, and ns disallows fractions.
fn validate_fraction(digits: &str, unit: Duration) -> Result<(), &'static str> {
    let error = "Duration fraction is out of range or cannot be represented exactly";
    let scale = if unit.as_secs() >= 3600 {
        unit.as_secs()
    } else {
        u64::try_from(unit.as_nanos()).map_err(|_| error)?
    };
    let denominator = 10_u64.checked_pow(digits.len().try_into().map_err(|_| error)?);
    let numerator = digits
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(scale));
    match (numerator, denominator) {
        (Some(numerator), Some(denominator))
            if unit.as_nanos() > 1 && numerator % denominator == 0 =>
        {
            Ok(())
        }
        _ => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(serde::Serialize, serde::Deserialize)]
    struct Config {
        #[serde(with = "super")]
        value: Duration,
    }
    #[test]
    fn existing_units_and_exact_roundtrips() {
        for (text, value) in [
            ("1h 30m", Duration::from_secs(5400)),
            ("1 0s", Duration::from_secs(10)),
            ("1\u{2003}0 . 2 5s", Duration::new(10, 250_000_000)),
            ("1h 0.005h", Duration::from_secs(3618)),
            ("1h\u{2003}30m", Duration::from_secs(5400)),
            ("1month", Duration::from_secs(2_630_016)),
            ("1year", Duration::from_secs(31_557_600)),
            ("3usec", Duration::from_nanos(3000)),
            ("17nanos", Duration::from_nanos(17)),
            ("1.25s", Duration::new(1, 250_000_000)),
            ("0s", Duration::ZERO),
            ("1h30mins", Duration::from_secs(5400)),
        ] {
            assert_eq!(parse(text).unwrap(), value, "{text}");
            let json = serde_json::to_string(&Config { value }).unwrap();
            assert_eq!(serde_json::from_str::<Config>(&json).unwrap().value, value);
        }
    }
    #[test]
    fn unsafe_or_ambiguous_lifetimes_fail_closed() {
        for text in [
            "",
            "1",
            "-1s",
            "+1s",
            "inf",
            "1e9s",
            "1h 2",
            "1. s",
            "1s 0.1ns",
            "1s 0.0000000009s",
            "1h 0.001h",
            "1s 0.0ns",
            "999999999999999999999999999years",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }
}
