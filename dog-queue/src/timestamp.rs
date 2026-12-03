//! UTC timestamps for queue APIs and records. The wire format is the same
//! string representation used by the previous Chrono-backed records.
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{cmp::Ordering, fmt, ops, str::FromStr, time::SystemTime};
use time::{format_description::well_known::Rfc3339, macros::format_description};
use time::{Date, Duration, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QueueTimestamp {
    utc: OffsetDateTime,
    leap_second: bool,
}

impl QueueTimestamp {
    pub const UNIX_EPOCH: Self = Self {
        utc: OffsetDateTime::UNIX_EPOCH,
        leap_second: false,
    };

    pub fn now() -> Self {
        Self {
            utc: OffsetDateTime::now_utc(),
            leap_second: false,
        }
    }

    pub fn from_timestamp(seconds: i64, nanos: u32) -> Option<Self> {
        let leap_second = nanos >= 1_000_000_000;
        if leap_second && seconds.rem_euclid(60) != 59 {
            return None;
        }
        let utc = OffsetDateTime::from_unix_timestamp(seconds)
            .ok()?
            .replace_nanosecond(if leap_second {
                nanos - 1_000_000_000
            } else {
                nanos
            })
            .ok()?;
        Self::new(utc, leap_second)
    }

    pub fn from_timestamp_millis(millis: i64) -> Option<Self> {
        Self::from_timestamp(
            millis.div_euclid(1000),
            (millis.rem_euclid(1000) as u32) * 1_000_000,
        )
    }

    fn new(utc: OffsetDateTime, leap_second: bool) -> Option<Self> {
        let utc = utc.to_offset(UtcOffset::UTC);
        (-262_143..=262_142)
            .contains(&utc.year())
            .then_some(Self { utc, leap_second })
    }

    pub fn timestamp(self) -> i64 {
        self.utc.unix_timestamp()
    }

    pub fn timestamp_millis(self) -> i64 {
        self.timestamp() * 1000
            + i64::from(self.utc.millisecond())
            + if self.leap_second { 1000 } else { 0 }
    }

    pub fn timestamp_subsec_micros(self) -> u32 {
        self.utc.microsecond() + if self.leap_second { 1_000_000 } else { 0 }
    }

    pub fn checked_add(self, duration: Duration) -> Option<Self> {
        // Preserve the leap marker while moving within the inserted second.
        if self.leap_second {
            let displacement = i128::from(self.utc.nanosecond()) + duration.whole_nanoseconds();
            if (0..1_000_000_000).contains(&displacement) {
                return Self::new(self.utc.replace_nanosecond(displacement as u32).ok()?, true);
            }
            let utc = self.utc.checked_add(duration)?;
            return Self::new(
                if displacement < 0 {
                    utc.checked_add(Duration::SECOND)?
                } else {
                    utc
                },
                false,
            );
        }
        Self::new(self.utc.checked_add(duration)?, false)
    }

    pub(crate) fn checked_add_months(self, months: u32) -> Option<Self> {
        let month_index = i64::from(self.utc.year()) * 12
            + i64::from(u8::from(self.utc.month()) - 1)
            + i64::from(months);
        let year = i32::try_from(month_index.div_euclid(12)).ok()?;
        let month = time::Month::try_from((month_index.rem_euclid(12) + 1) as u8).ok()?;
        let day = self.utc.day().min(month.length(year));
        let date = Date::from_calendar_date(year, month, day).ok()?;
        Self::new(
            PrimitiveDateTime::new(date, self.utc.time()).assume_utc(),
            self.leap_second,
        )
    }

    fn order_key(self) -> (i64, bool, u32) {
        (self.timestamp(), self.leap_second, self.utc.nanosecond())
    }
}

impl Ord for QueueTimestamp {
    fn cmp(&self, other: &Self) -> Ordering {
        self.order_key().cmp(&other.order_key())
    }
}
impl PartialOrd for QueueTimestamp {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for QueueTimestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let year = self.utc.year();
        if (0..=9999).contains(&year) {
            write!(f, "{year:04}")?;
        } else {
            write!(f, "{year:+05}")?;
        }
        let second = if self.leap_second {
            60
        } else {
            self.utc.second()
        };
        write!(
            f,
            "-{:02}-{:02}T{:02}:{:02}:{second:02}",
            u8::from(self.utc.month()),
            self.utc.day(),
            self.utc.hour(),
            self.utc.minute()
        )?;
        let nanos = self.utc.nanosecond();
        if nanos != 0 {
            if nanos.is_multiple_of(1_000_000) {
                write!(f, ".{:03}", nanos / 1_000_000)?;
            } else if nanos.is_multiple_of(1_000) {
                write!(f, ".{:06}", nanos / 1_000)?;
            } else {
                write!(f, ".{nanos:09}")?;
            }
        }
        f.write_str("Z")
    }
}

impl FromStr for QueueTimestamp {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        const INVALID: &str = "invalid queue timestamp";
        let (date, rest) = value.split_once(['T', 't', ' ']).ok_or(INVALID)?;
        let leap = rest.as_bytes().get(6..8) == Some(b"60");
        let normalized;
        let value = if leap {
            normalized = format!("{date}T{}59{}", &rest[..6], &rest[8..]);
            normalized.as_str()
        } else {
            value
        };
        if let Ok(utc) = OffsetDateTime::parse(value, &Rfc3339) {
            return Self::new(utc, leap).ok_or(INVALID);
        }
        // Chrono emitted signed years outside the four-digit RFC 3339 range.
        let date = Date::parse(
            date,
            format_description!("[year sign:automatic]-[month]-[day]"),
        )
        .map_err(|_| INVALID)?;
        let clock = rest.strip_suffix('Z').ok_or(INVALID)?;
        let normalized;
        let clock = if leap {
            normalized = format!("{}59{}", &clock[..6], &clock[8..]);
            normalized.as_str()
        } else {
            clock
        };
        let time = Time::parse(
            clock,
            format_description!("[hour]:[minute]:[second][optional [.[subsecond]]]"),
        )
        .map_err(|_| INVALID)?;
        Self::new(PrimitiveDateTime::new(date, time).assume_utc(), leap).ok_or(INVALID)
    }
}

impl Serialize for QueueTimestamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}
impl<'de> Deserialize<'de> for QueueTimestamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

impl From<SystemTime> for QueueTimestamp {
    fn from(value: SystemTime) -> Self {
        Self::new(value.into(), false).expect("system time outside queue timestamp range")
    }
}
impl From<QueueTimestamp> for SystemTime {
    fn from(value: QueueTimestamp) -> Self {
        let system = Self::from(value.utc);
        if value.leap_second {
            system + std::time::Duration::from_secs(1)
        } else {
            system
        }
    }
}

impl ops::Add<Duration> for QueueTimestamp {
    type Output = Self;
    fn add(self, rhs: Duration) -> Self {
        self.checked_add(rhs).expect("queue timestamp overflow")
    }
}
impl ops::Sub<Duration> for QueueTimestamp {
    type Output = Self;
    fn sub(self, rhs: Duration) -> Self {
        self + -rhs
    }
}
impl ops::Sub for QueueTimestamp {
    type Output = Duration;
    fn sub(self, rhs: Self) -> Duration {
        let self_second = self.timestamp().rem_euclid(86_400);
        let rhs_second = rhs.timestamp().rem_euclid(86_400);
        let leap_seconds = i64::from(self.leap_second && self_second >= rhs_second)
            - i64::from(rhs.leap_second && rhs_second >= self_second);
        self.utc - rhs.utc + Duration::seconds(leap_seconds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_rewrites_legacy_job_records() {
        let fixture = serde_json::json!({
            "job_id": "018f4f74-1373-7b29-b99f-8c183ced26dd",
            "tenant_id": "fixture",
            "message": {
                "job_type": "mail",
                "payload_bytes": [123, 125],
                "codec": "json",
                "queue": "mail",
                "priority": "Normal",
                "max_retries": 3,
                "run_at": "1970-01-01T00:00:00Z",
                "idempotency_key": null
            },
            "status": {"Processing": {"lease_until": "2026-01-02T03:04:35.000001Z"}},
            "attempt": 1,
            "created_at": "2026-01-02T03:04:05.123Z",
            "updated_at": "2026-01-02T03:04:06.123456789Z",
            "last_error": null
        });
        let record: crate::JobRecord = serde_json::from_value(fixture.clone()).unwrap();
        assert_eq!(record.message.run_at, crate::JobMessage::IMMEDIATE);
        assert!(record.lease_until().unwrap() > record.updated_at);
        let encoded = serde_json::to_value(&record).unwrap();
        for key in ["message", "status", "created_at", "updated_at"] {
            assert_eq!(encoded[key], fixture[key], "{key}");
        }
    }

    #[test]
    fn legacy_utc_offsets_extended_years_and_leap_seconds() {
        for value in [
            "-262143-01-01T00:00:00Z",
            "+262142-12-31T23:59:59.999999999Z",
            "1969-12-31T23:59:59.999Z",
            "2016-12-31T23:59:60.500Z",
        ] {
            let stamp: QueueTimestamp = value.parse().unwrap();
            assert_eq!(stamp.to_string(), value);
        }
        let utc: QueueTimestamp = "2026-01-02T03:04:05.123456+00:00".parse().unwrap();
        let offset: QueueTimestamp = "2026-01-02T04:04:05.123456+01:00".parse().unwrap();
        assert_eq!(utc, offset);
        assert_eq!(utc.to_string(), "2026-01-02T03:04:05.123456Z");
    }
}
