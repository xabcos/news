//! Time on `std::time` alone. An instant is a `SystemTime`, written and read as RFC 3339 in
//! UTC the way chrono's `DateTime<Utc>` serialized it: `Z`, and a fraction of zero, three,
//! six or nine digits, whichever is the shortest exact one. The site's calendar is
//! Beijing's, a fixed UTC+8 with no daylight saving, so a day there is a UTC day shifted by
//! eight hours: a [`Day`], which PostgreSQL keeps as a `DATE`.

use bytes::BytesMut;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};
use std::{
    error::Error,
    fmt,
    ops::{Add, Sub},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio_postgres::types::{FromSql, IsNull, ToSql, Type, accepts, to_sql_checked};

/// The zone the calendar is kept in, as the API and the model are told it.
pub const ZONE: &str = "Asia/Shanghai";
pub const MINUTE: Duration = Duration::from_secs(60);
pub const HOUR: Duration = Duration::from_secs(3_600);
pub const DAY: Duration = Duration::from_secs(86_400);

const SECONDS_PER_DAY: i64 = 86_400;
const BEIJING_OFFSET: i64 = 8 * 3_600;
/// PostgreSQL counts its dates from 2000-01-01, this many days after the Unix epoch.
const POSTGRES_EPOCH: i32 = 10_957;

/// Seconds since the Unix epoch, rounded down, and the nanoseconds past them.
fn split(time: SystemTime) -> (i64, u32) {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => (after.as_secs() as i64, after.subsec_nanos()),
        Err(error) => {
            let before = error.duration();
            let seconds = -(before.as_secs() as i64);
            match before.subsec_nanos() {
                0 => (seconds, 0),
                nanos => (seconds - 1, 1_000_000_000 - nanos),
            }
        }
    }
}

fn from_parts(seconds: i64, nanos: u32) -> SystemTime {
    let whole = Duration::from_secs(seconds.unsigned_abs());
    let base = if seconds >= 0 {
        UNIX_EPOCH + whole
    } else {
        UNIX_EPOCH - whole
    };
    base + Duration::from_nanos(u64::from(nanos))
}

/// Whole seconds since the Unix epoch.
pub fn unix_seconds(time: SystemTime) -> i64 {
    split(time).0
}

/// Milliseconds since the Unix epoch.
pub fn unix_millis(time: SystemTime) -> i64 {
    let (seconds, nanos) = split(time);
    seconds * 1_000 + i64::from(nanos / 1_000_000)
}

/// Microseconds since the Unix epoch, as finely as PostgreSQL keeps time.
pub fn unix_micros(time: SystemTime) -> i64 {
    let (seconds, nanos) = split(time);
    seconds * 1_000_000 + i64::from(nanos / 1_000)
}

pub fn from_unix_micros(micros: i64) -> SystemTime {
    from_parts(
        micros.div_euclid(1_000_000),
        micros.rem_euclid(1_000_000) as u32 * 1_000,
    )
}

pub fn from_unix_millis(millis: i64) -> SystemTime {
    from_parts(
        millis.div_euclid(1_000),
        millis.rem_euclid(1_000) as u32 * 1_000_000,
    )
}

/// The proleptic Gregorian date of a day counted from 1970-01-01.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_index + 2) / 5 + 1) as u32;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// Days from 1970-01-01 to a proleptic Gregorian date.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let month = i64::from(month);
    let day_of_year =
        (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Writes a moment given as seconds on some clock with `%Y %m %d %H %M %S`, all the site
/// writes; anything else is copied as it is.
fn format_seconds(seconds: i64, pattern: &str) -> String {
    let (year, month, day) = civil_from_days(seconds.div_euclid(SECONDS_PER_DAY));
    let second_of_day = seconds.rem_euclid(SECONDS_PER_DAY);
    let mut text = String::with_capacity(pattern.len() + 8);
    let mut codes = pattern.chars();
    while let Some(next) = codes.next() {
        if next != '%' {
            text.push(next);
            continue;
        }
        match codes.next() {
            Some('Y') => text.push_str(&format!("{year:04}")),
            Some('m') => text.push_str(&format!("{month:02}")),
            Some('d') => text.push_str(&format!("{day:02}")),
            Some('H') => text.push_str(&format!("{:02}", second_of_day / 3_600)),
            Some('M') => text.push_str(&format!("{:02}", second_of_day / 60 % 60)),
            Some('S') => text.push_str(&format!("{:02}", second_of_day % 60)),
            Some(other) => {
                text.push('%');
                text.push(other);
            }
            None => text.push('%'),
        }
    }
    text
}

/// An instant on the UTC clock, as `%Y-%m-%d %H:%M` and the like.
pub fn format_utc(time: SystemTime, pattern: &str) -> String {
    format_seconds(split(time).0, pattern)
}

/// An instant on the Beijing clock, as `%Y-%m-%d %H:%M` and the like.
pub fn format_beijing(time: SystemTime, pattern: &str) -> String {
    format_seconds(split(time).0 + BEIJING_OFFSET, pattern)
}

/// Minutes past midnight on the Beijing clock.
pub fn beijing_minute(time: SystemTime) -> u32 {
    ((split(time).0 + BEIJING_OFFSET).rem_euclid(SECONDS_PER_DAY) / 60) as u32
}

/// `YYYY-MM-DDTHH:MM:SS[.fff|.ffffff|.fffffffff]Z`
pub fn format_rfc3339(time: SystemTime) -> String {
    let (seconds, nanos) = split(time);
    let mut text = format_seconds(seconds, "%Y-%m-%dT%H:%M:%S");
    if nanos == 0 {
    } else if nanos % 1_000_000 == 0 {
        text.push_str(&format!(".{:03}", nanos / 1_000_000));
    } else if nanos % 1_000 == 0 {
        text.push_str(&format!(".{:06}", nanos / 1_000));
    } else {
        text.push_str(&format!(".{nanos:09}"));
    }
    text.push('Z');
    text
}

/// Reads an RFC 3339 timestamp with any UTC offset: date and time separated by `T` or a
/// space, an optional fraction (digits past nanoseconds are dropped), and `Z` or `±HH:MM`
/// (also `±HHMM`). A leap second (`:60`) reads as the instant after `:59`, as chrono's
/// conversion to UTC did.
pub fn parse_rfc3339(text: &str) -> Option<SystemTime> {
    // Every position below is a byte offset; only ASCII makes that safe.
    let bytes = text.as_bytes();
    if !text.is_ascii()
        || bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't' | b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year = i64::from(number(&text[0..4])?);
    let month = number(&text[5..7])?;
    let day = number(&text[8..10])?;
    let hour = number(&text[11..13])?;
    let minute = number(&text[14..16])?;
    let second = number(&text[17..19])?;
    if !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let mut rest = &text[19..];
    let mut nanos = 0_u32;
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        for (index, digit) in fraction.bytes().take(digits.min(9)).enumerate() {
            nanos += u32::from(digit - b'0') * 10_u32.pow(8 - index as u32);
        }
        rest = &fraction[digits..];
    }
    let offset = match rest.as_bytes() {
        [b'Z' | b'z'] => 0,
        [sign @ (b'+' | b'-'), ..] => {
            let clock = &rest[1..];
            let (hours, minutes) = match clock.len() {
                5 if clock.as_bytes()[2] == b':' => (&clock[0..2], &clock[3..5]),
                4 => (&clock[0..2], &clock[2..4]),
                _ => return None,
            };
            let (hours, minutes) = (number(hours)?, number(minutes)?);
            if hours > 23 || minutes > 59 {
                return None;
            }
            let seconds = i64::from(hours * 3_600 + minutes * 60);
            if *sign == b'-' { -seconds } else { seconds }
        }
        _ => return None,
    };

    let seconds = days_from_civil(year, month, day) * SECONDS_PER_DAY
        + i64::from(hour * 3_600 + minute * 60 + second)
        - offset;
    Some(from_parts(seconds, nanos))
}

fn number(text: &str) -> Option<u32> {
    (!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

/// A day on the Beijing calendar, counted from 1970-01-01.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Day(i32);

impl Day {
    /// The Beijing day an instant falls on.
    pub fn of(time: SystemTime) -> Self {
        Self((split(time).0 + BEIJING_OFFSET).div_euclid(SECONDS_PER_DAY) as i32)
    }

    pub fn today() -> Self {
        Self::of(SystemTime::now())
    }

    pub fn from_ymd(year: i64, month: u32, day: u32) -> Option<Self> {
        ((1..=12).contains(&month) && (1..=days_in_month(year, month)).contains(&day))
            .then(|| {
                i32::try_from(days_from_civil(year, month, day))
                    .ok()
                    .map(Self)
            })
            .flatten()
    }

    /// `YYYY-MM-DD`, the month and the day also as one digit, as chrono read them.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('-');
        let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() || year.len() != 4 || month.len() > 2 || day.len() > 2 {
            return None;
        }
        Self::from_ymd(i64::from(number(year)?), number(month)?, number(day)?)
    }

    /// Midnight in Beijing.
    pub fn start(self) -> SystemTime {
        self.at(0)
    }

    /// So many minutes past midnight in Beijing.
    pub fn at(self, minute: u32) -> SystemTime {
        from_parts(
            i64::from(self.0) * SECONDS_PER_DAY + i64::from(minute) * 60 - BEIJING_OFFSET,
            0,
        )
    }

    pub fn succ(self) -> Self {
        self + 1
    }

    pub fn pred(self) -> Self {
        self - 1
    }

    /// 1 for Monday through 7 for Sunday. 1970-01-01 was a Thursday.
    pub fn weekday(self) -> u32 {
        ((self.0 + 3).rem_euclid(7) + 1) as u32
    }

    /// `%Y %m %d`, and anything else copied as it is.
    pub fn format(self, pattern: &str) -> String {
        format_seconds(i64::from(self.0) * SECONDS_PER_DAY, pattern)
    }
}

impl fmt::Display for Day {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.format("%Y-%m-%d"))
    }
}

impl Add<i32> for Day {
    type Output = Self;

    fn add(self, days: i32) -> Self {
        Self(self.0 + days)
    }
}

impl Sub<i32> for Day {
    type Output = Self;

    fn sub(self, days: i32) -> Self {
        Self(self.0 - days)
    }
}

/// The days from the later back to the earlier.
impl Sub for Day {
    type Output = i32;

    fn sub(self, earlier: Self) -> i32 {
        self.0 - earlier.0
    }
}

impl Serialize for Day {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Day {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        Self::parse(&text).ok_or_else(|| D::Error::custom(format!("invalid date: {text}")))
    }
}

impl<'a> FromSql<'a> for Day {
    fn from_sql(_: &Type, raw: &'a [u8]) -> Result<Self, Box<dyn Error + Sync + Send>> {
        Ok(Self(i32::from_be_bytes(raw.try_into()?) + POSTGRES_EPOCH))
    }

    accepts!(DATE);
}

impl ToSql for Day {
    fn to_sql(&self, _: &Type, out: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        out.extend_from_slice(&(self.0 - POSTGRES_EPOCH).to_be_bytes());
        Ok(IsNull::No)
    }

    accepts!(DATE);
    to_sql_checked!();
}

/// Serde adapter for an instant in the RFC 3339 form above.
pub mod rfc3339 {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    use std::time::SystemTime;

    pub fn serialize<S: Serializer>(time: &SystemTime, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&super::format_rfc3339(*time))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<SystemTime, D::Error> {
        let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        super::parse_rfc3339(&text)
            .ok_or_else(|| D::Error::custom(format!("invalid RFC 3339 timestamp: {text}")))
    }

    /// The same for an optional instant, `null` when there is none.
    pub mod option {
        use serde::{Deserialize, Deserializer, Serializer, de::Error};
        use std::time::SystemTime;

        pub fn serialize<S: Serializer>(
            time: &Option<SystemTime>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            match time {
                Some(time) => super::serialize(time, serializer),
                None => serializer.serialize_none(),
            }
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<SystemTime>, D::Error> {
            Option::<std::borrow::Cow<'de, str>>::deserialize(deserializer)?
                .map(|text| {
                    super::super::parse_rfc3339(&text).ok_or_else(|| {
                        D::Error::custom(format!("invalid RFC 3339 timestamp: {text}"))
                    })
                })
                .transpose()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Day, days_from_civil, format_beijing, format_rfc3339, format_utc, from_parts, parse_rfc3339,
    };
    use std::time::SystemTime;
    use tokio_postgres::types::{FromSql, ToSql, Type};

    #[test]
    fn writes_the_shortest_exact_fraction() {
        let at = |seconds: i64, nanos: u32| format_rfc3339(from_parts(seconds, nanos));
        assert_eq!(at(1_783_814_400, 0), "2026-07-12T00:00:00Z");
        assert_eq!(at(1_783_814_400, 120_000_000), "2026-07-12T00:00:00.120Z");
        assert_eq!(
            at(1_783_814_400, 123_456_000),
            "2026-07-12T00:00:00.123456Z"
        );
        assert_eq!(at(1_783_814_400, 1), "2026-07-12T00:00:00.000000001Z");
        assert_eq!(at(-1, 500_000_000), "1969-12-31T23:59:59.500Z");
        assert_eq!(at(951_782_400, 0), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn reads_offsets_separators_and_fractions() {
        let utc = from_parts(1_783_814_400, 123_000_000);
        for text in [
            "2026-07-12T00:00:00.123Z",
            "2026-07-12t00:00:00.123z",
            "2026-07-12 08:00:00.123+08:00",
            "2026-07-12T08:00:00.1230+0800",
            "2026-07-11T19:30:00.123000000999-04:30",
        ] {
            assert_eq!(parse_rfc3339(text), Some(utc), "{text}");
        }
        for text in [
            "2026-07-12T00:00:00",
            "2026-02-29T00:00:00Z",
            "2026-07-12T24:00:00Z",
            "2026-07-12T00:00:61Z",
            "２026-07-12T00:00:00Z",
            "2026-07-12T00:00:00.Z",
            "2026-07-12T00:00:00+8:00",
            "2026-7-12T00:00:00Z",
        ] {
            assert_eq!(parse_rfc3339(text), None, "{text}");
        }
    }

    #[test]
    fn calendar_round_trips_across_centuries() {
        for days in (-800_000..800_000).step_by(37) {
            let (year, month, day) = super::civil_from_days(days);
            assert_eq!(days_from_civil(year, month, day), days);
        }
    }

    #[test]
    fn counts_microseconds_both_ways() {
        for micros in [0, 1, -1, 1_783_814_400_123_456, -86_400_000_001] {
            assert_eq!(super::unix_micros(super::from_unix_micros(micros)), micros);
        }
    }

    #[test]
    fn keeps_the_beijing_calendar() {
        // 2026-07-11 16:30 UTC is 00:30 on the 12th in Beijing.
        let late = from_parts(1_783_787_400, 0);
        assert_eq!(format_utc(late, "%Y-%m-%d %H:%M"), "2026-07-11 16:30");
        assert_eq!(format_beijing(late, "%m-%d %H:%M"), "07-12 00:30");
        assert_eq!(super::beijing_minute(late), 30);
        let day = Day::of(late);
        assert_eq!(day.to_string(), "2026-07-12");
        assert_eq!(day.start(), from_parts(1_783_785_600, 0));
        assert_eq!(day.at(6 * 60), from_parts(1_783_807_200, 0));
        assert_eq!(Day::of(day.start()), day);
        assert_eq!(Day::of(day.start() - super::MINUTE), day.pred());
        assert_eq!(day.weekday(), 7, "a Sunday");
        assert_eq!(day.succ().weekday(), 1);
        assert_eq!(day.succ() - day.pred(), 2);
        assert_eq!(day.format("%m-%d"), "07-12");
        assert_eq!(Day::parse("2026-07-12"), Some(day));
        assert_eq!(Day::parse("2026-02-29"), None);
        assert_eq!(Day::parse("2026-7-12"), Some(day));
        assert_eq!(Day::parse("26-07-12"), None);
        assert_eq!(Day::parse("2026-07-012"), None);
        assert!(Day::of(SystemTime::now()) >= day);
    }

    #[test]
    fn a_day_is_a_postgres_date() {
        let day = Day::parse("2026-07-12").unwrap();
        let mut bytes = bytes::BytesMut::new();
        day.to_sql(&Type::DATE, &mut bytes).unwrap();
        // 2000-01-01 is day zero there.
        assert_eq!(
            i32::from_be_bytes(bytes[..].try_into().unwrap()),
            day - Day::parse("2000-01-01").unwrap()
        );
        assert_eq!(Day::from_sql(&Type::DATE, &bytes).unwrap(), day);
        assert_eq!(serde_json::to_string(&day).unwrap(), "\"2026-07-12\"");
        assert_eq!(serde_json::from_str::<Day>("\"2026-07-12\"").unwrap(), day);
    }
}
