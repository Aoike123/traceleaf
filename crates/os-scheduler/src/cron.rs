//! Five-field UTC cron schedules and proleptic Gregorian calendar conversions.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Datelike, Month, NaiveDate, NaiveDateTime, Timelike, Utc};
use croner::Cron;
use croner::parser::{CronParser, Seconds, Year};
use serde::{Deserialize, Serialize};
use thiserror::Error;

const SECONDS_PER_DAY: i64 = 86_400;
const MAX_SEARCH_YEARS: i32 = 40;
// Gregorian dates and weekdays repeat together every 400 years. Working within
// one cycle keeps the full public year range within chrono's and croner's limits.
const CYCLE_YEARS: i64 = 400;
const CYCLE_DAYS: i64 = 146_097;
const CYCLE_SECONDS: i64 = CYCLE_DAYS * SECONDS_PER_DAY;

fn cycle_date(days: i64) -> NaiveDate {
    NaiveDate::from_epoch_days(days.rem_euclid(CYCLE_DAYS) as i32).expect("date in 1970..=2369")
}

fn cycle_utc(seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(seconds.rem_euclid(CYCLE_SECONDS), 0).expect("time in 1970..=2369")
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CronError {
    #[error("invalid cron expression: expected 5 whitespace-separated fields, got {0}")]
    InvalidFieldCount(usize),
    #[error("invalid {field} token '{token}': {reason}")]
    InvalidFieldToken {
        field: &'static str,
        token: String,
        reason: String,
    },
    #[error("invalid UTC datetime: {0}")]
    InvalidDateTime(String),
}

/// UTC date and time with second precision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "RawUtcDateTime", into = "RawUtcDateTime")]
pub struct UtcDateTime {
    year: i32,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
}

#[derive(Serialize, Deserialize)]
struct RawUtcDateTime {
    year: i32,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
}

impl TryFrom<RawUtcDateTime> for UtcDateTime {
    type Error = CronError;

    fn try_from(raw: RawUtcDateTime) -> Result<Self, Self::Error> {
        Self::new(
            raw.year, raw.month, raw.day, raw.hour, raw.minute, raw.second,
        )
    }
}

impl From<UtcDateTime> for RawUtcDateTime {
    fn from(dt: UtcDateTime) -> Self {
        Self {
            year: dt.year,
            month: dt.month,
            day: dt.day,
            hour: dt.hour,
            minute: dt.minute,
            second: dt.second,
        }
    }
}

impl UtcDateTime {
    pub fn new(
        year: i32,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
    ) -> Result<Self, CronError> {
        if !(1..=12).contains(&month) {
            return Err(CronError::InvalidDateTime(format!(
                "month {month} out of range 1..=12"
            )));
        }
        let max_day = days_in_month(year, month);
        if day == 0 || day > max_day {
            return Err(CronError::InvalidDateTime(format!(
                "day {day} out of range 1..={max_day} for {year:04}-{month:02}"
            )));
        }
        if hour > 23 {
            return Err(CronError::InvalidDateTime(format!(
                "hour {hour} out of range 0..=23"
            )));
        }
        if minute > 59 {
            return Err(CronError::InvalidDateTime(format!(
                "minute {minute} out of range 0..=59"
            )));
        }
        if second > 59 {
            return Err(CronError::InvalidDateTime(format!(
                "second {second} out of range 0..=59"
            )));
        }
        Ok(Self {
            year,
            month,
            day,
            hour,
            minute,
            second,
        })
    }

    #[must_use]
    pub fn year(&self) -> i32 {
        self.year
    }

    #[must_use]
    pub fn month(&self) -> u8 {
        self.month
    }

    #[must_use]
    pub fn day(&self) -> u8 {
        self.day
    }

    #[must_use]
    pub fn hour(&self) -> u8 {
        self.hour
    }

    #[must_use]
    pub fn minute(&self) -> u8 {
        self.minute
    }

    #[must_use]
    pub fn second(&self) -> u8 {
        self.second
    }

    fn try_from_cycle(time: DateTime<Utc>, cycles: i64) -> Result<Self, CronError> {
        let full_year = cycles
            .checked_mul(CYCLE_YEARS)
            .and_then(|offset| i64::from(time.year()).checked_add(offset))
            .ok_or_else(|| CronError::InvalidDateTime("year overflow".into()))?;
        let year = i32::try_from(full_year).map_err(|_| {
            CronError::InvalidDateTime(format!("year {full_year} out of i32 range"))
        })?;
        Ok(Self {
            year,
            month: time.month() as u8,
            day: time.day() as u8,
            hour: time.hour() as u8,
            minute: time.minute() as u8,
            second: time.second() as u8,
        })
    }

    /// Convert Unix epoch seconds into [`UtcDateTime`], returning an error if
    /// the resulting proleptic Gregorian year exceeds `i32` bounds.
    pub fn try_from_epoch_secs(epoch_secs: i64) -> Result<Self, CronError> {
        Self::try_from_cycle(cycle_utc(epoch_secs), epoch_secs.div_euclid(CYCLE_SECONDS))
    }

    pub fn from_epoch_secs(epoch_secs: i64) -> Self {
        let time = cycle_utc(epoch_secs);
        let cycles = epoch_secs.div_euclid(CYCLE_SECONDS);
        let full_year = i64::from(time.year()).saturating_add(cycles.saturating_mul(CYCLE_YEARS));
        let year = i32::try_from(full_year.clamp(i64::from(i32::MIN), i64::from(i32::MAX)))
            .unwrap_or(if full_year < 0 { i32::MIN } else { i32::MAX });
        Self {
            year,
            month: time.month() as u8,
            day: time.day() as u8,
            hour: time.hour() as u8,
            minute: time.minute() as u8,
            second: time.second() as u8,
        }
    }

    pub fn to_epoch_secs(&self) -> i64 {
        let days = days_from_civil(self.year.into(), self.month.into(), self.day.into());
        days * SECONDS_PER_DAY
            + i64::from(self.hour) * 3_600
            + i64::from(self.minute) * 60
            + i64::from(self.second)
    }

    /// Convert Unix epoch milliseconds into [`UtcDateTime`], returning an error
    /// if the resulting proleptic Gregorian year exceeds `i32` bounds.
    pub fn try_from_epoch_ms(epoch_ms: i64) -> Result<Self, CronError> {
        Self::try_from_epoch_secs(epoch_ms.div_euclid(1_000))
    }

    pub fn from_epoch_ms(epoch_ms: i64) -> Self {
        Self::from_epoch_secs(epoch_ms.div_euclid(1_000))
    }

    pub fn to_epoch_ms(&self) -> i64 {
        self.to_epoch_secs().saturating_mul(1_000)
    }

    /// Day of week in cron convention: `0 = Sunday ..= 6 = Saturday`.
    pub fn weekday(&self) -> u8 {
        let days = days_from_civil(self.year.into(), self.month.into(), self.day.into());
        cycle_date(days).weekday().num_days_from_sunday() as u8
    }
}

impl fmt::Display for UtcDateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }
}

pub fn is_leap_year(year: i32) -> bool {
    NaiveDate::from_ymd_opt(year.rem_euclid(400), 2, 29).is_some()
}

pub fn days_in_month(year: i32, month: u8) -> u8 {
    Month::try_from(month)
        .ok()
        .and_then(|month| month.num_days(year.rem_euclid(400)))
        .unwrap_or(0)
}

/// Converts days since 1970-01-01 UTC into proleptic Gregorian `(year, month, day)`.
pub fn civil_from_days(days_since_unix_epoch: i64) -> (i32, u8, u8) {
    let date = cycle_date(days_since_unix_epoch);
    let year = i64::from(date.year()) + days_since_unix_epoch.div_euclid(CYCLE_DAYS) * CYCLE_YEARS;
    (year as i32, date.month() as u8, date.day() as u8)
}

/// Converts proleptic Gregorian `(year, month, day)` into days since 1970-01-01 UTC.
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let month0 = month - 1;
    let year = year + month0.div_euclid(12);
    let first = NaiveDate::from_ymd_opt(
        year.rem_euclid(CYCLE_YEARS) as i32,
        month0.rem_euclid(12) as u32 + 1,
        1,
    )
    .expect("valid month in a Gregorian cycle");
    year.div_euclid(CYCLE_YEARS) * CYCLE_DAYS + i64::from(first.to_epoch_days()) + (day - 1)
}

const FIELDS: [(&str, u8); 5] = [
    ("minute", 59),
    ("hour", 23),
    ("day_of_month", 31),
    ("month", 12),
    ("day_of_week", 6),
];

/// Translate the scheduler's numeric shorthand to croner's strict range syntax.
fn croner_field(spec: &str, field: &'static str, last: u8) -> Result<String, CronError> {
    let invalid = |token: &str, reason: &str| CronError::InvalidFieldToken {
        field,
        token: token.to_owned(),
        reason: reason.to_owned(),
    };
    let mut entries = Vec::new();
    for entry in spec.split(',') {
        if entry.is_empty() {
            return Err(invalid(spec, "empty list entry"));
        }
        // croner also understands names and modifiers. The scheduler accepts
        // only unsigned byte operands (including Rust's optional leading '+').
        for operand in entry.split(['-', '/']) {
            if operand != "*" && operand.parse::<u8>().is_err() {
                return Err(invalid(operand, "expected non-negative integer"));
            }
        }
        let entry = entry.replace('+', "");
        if let Some((start, step)) = entry.split_once('/')
            && let Ok(start) = start.parse::<u8>()
            && let Ok(step) = step.parse::<u8>()
        {
            match step {
                1 => entries.push(start.to_string()),
                // Sunday 7 is an alias. An implicit weekday range ends at 6.
                2.. if field == "day_of_week" && start == 7 => continue,
                _ => entries.push(format!("{start}-{last}/{step}")),
            }
        } else if entry == "*" && spec != "*" {
            // Only a whole-field '*' is unrestricted for DOM/DOW matching.
            entries.push("*/1".to_owned());
        } else {
            entries.push(entry);
        }
    }
    if entries.is_empty() {
        return Err(invalid(spec, "field matched zero values"));
    }
    Ok(entries.join(","))
}

/// Compiled 5-field UTC cron expression (`minute hour day_of_month month day_of_week`).
///
/// When both day fields are restricted a date matches if either field matches.
/// A literal `*` in either day field leaves the other as the sole restriction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CronExpr {
    raw: String,
    cron: Cron,
}

impl CronExpr {
    pub fn parse(expr: &str) -> Result<Self, CronError> {
        let fields: Vec<_> = expr.split_whitespace().collect();
        if fields.len() != FIELDS.len() {
            return Err(CronError::InvalidFieldCount(fields.len()));
        }
        let parser = CronParser::builder()
            .seconds(Seconds::Disallowed)
            .year(Year::Disallowed)
            .dom_and_dow(false)
            .build();
        let compiled = fields
            .iter()
            .zip(FIELDS)
            .map(|(spec, (name, last))| croner_field(spec, name, last))
            .collect::<Result<Vec<_>, _>>()?;
        let cron = parser.parse(&compiled.join(" ")).map_err(|error| {
            // croner reports component errors without a field index.
            let (field, token) = compiled
                .iter()
                .enumerate()
                .find_map(|(index, field)| {
                    let mut probe = ["*"; 5];
                    probe[index] = field;
                    parser
                        .parse(&probe.join(" "))
                        .is_err()
                        .then_some((FIELDS[index].0, fields[index]))
                })
                .unwrap_or(("expression", expr));
            CronError::InvalidFieldToken {
                field,
                token: token.to_owned(),
                reason: error.to_string(),
            }
        })?;
        Ok(Self {
            raw: fields.join(" "),
            cron,
        })
    }

    pub fn as_str(&self) -> &str {
        &self.raw
    }

    pub fn matches(&self, dt: &UtcDateTime) -> bool {
        // Five-field matches cover the whole minute. Use a year with the same
        // calendar inside croner's supported range, including for BCE dates.
        let year = 2000 + dt.year.rem_euclid(400);
        let minute: Option<NaiveDateTime> =
            NaiveDate::from_ymd_opt(year, dt.month.into(), dt.day.into())
                .and_then(|date| date.and_hms_opt(dt.hour.into(), dt.minute.into(), 0));
        minute.is_some_and(|minute| {
            self.cron
                .is_time_matching(&minute.and_utc())
                .unwrap_or(false)
        })
    }

    /// Returns the earliest matching UTC minute strictly after `after`, within 40 years.
    pub fn next_after(&self, after: &UtcDateTime) -> Option<UtcDateTime> {
        let start_secs = (after.to_epoch_secs().div_euclid(60) + 1) * 60;
        let start = cycle_utc(start_secs);
        // Bound the wildcard year component so even an impossible date stops
        // searching at the scheduler's horizon.
        let mut cron = self.cron.clone();
        cron.pattern.years.max = (start.year() + MAX_SEARCH_YEARS) as u16;
        let next = cron.find_next_occurrence(&start, true).ok()?;
        let cycles = start_secs.div_euclid(CYCLE_SECONDS);
        UtcDateTime::try_from_cycle(next, cycles).ok()
    }

    pub fn next_after_ms(&self, after_ms: i64) -> Option<i64> {
        let dt = UtcDateTime::try_from_epoch_ms(after_ms).ok()?;
        self.next_after(&dt)?.to_epoch_secs().checked_mul(1_000)
    }
}

impl fmt::Display for CronExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)
    }
}

impl FromStr for CronExpr {
    type Err = CronError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl TryFrom<String> for CronExpr {
    type Error = CronError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<CronExpr> for String {
    fn from(value: CronExpr) -> Self {
        value.raw
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_fields_match_either_restricted_day_for_the_whole_minute() {
        for (expr, count) in [("0 * * * * *", 6), ("0 * * * * * 2026", 7)] {
            assert_eq!(
                CronExpr::parse(expr),
                Err(CronError::InvalidFieldCount(count))
            );
        }
        let cron = CronExpr::parse("30 8 15 * 1").unwrap();
        assert!(cron.matches(&UtcDateTime::new(2026, 6, 22, 8, 30, 42).unwrap())); // Monday
        assert!(cron.matches(&UtcDateTime::new(2026, 7, 15, 8, 30, 59).unwrap())); // Wednesday
        assert!(!cron.matches(&UtcDateTime::new(2026, 7, 16, 8, 30, 0).unwrap()));
    }

    #[test]
    fn utc_epoch_roundtrip_and_weekdays() {
        let unix_epoch = UtcDateTime::from_epoch_secs(0);
        assert_eq!(unix_epoch, UtcDateTime::new(1970, 1, 1, 0, 0, 0).unwrap());
        assert_eq!(unix_epoch.weekday(), 4); // Thursday
        assert_eq!(unix_epoch.to_epoch_secs(), 0);

        let leap_day = UtcDateTime::new(2024, 2, 29, 23, 59, 45).unwrap();
        assert_eq!(leap_day.weekday(), 4);
        assert_eq!(
            UtcDateTime::from_epoch_secs(leap_day.to_epoch_secs()),
            leap_day
        );

        let before_epoch = UtcDateTime::new(1969, 12, 31, 23, 59, 59).unwrap();
        assert_eq!(before_epoch.to_epoch_secs(), -1);
        assert_eq!(UtcDateTime::from_epoch_secs(-1), before_epoch);
        assert_eq!(before_epoch.weekday(), 3); // Wednesday
    }

    #[test]
    fn parse_supports_wildcards_ranges_lists_and_steps() {
        let cron = CronExpr::parse("*/15 9-17/2 1,15,28 * 1-5").unwrap();
        assert_eq!(cron.as_str(), "*/15 9-17/2 1,15,28 * 1-5");

        // 2026-06-15 is a Monday (weekday = 1)
        let match_mon = UtcDateTime::new(2026, 6, 15, 11, 30, 0).unwrap();
        assert!(cron.matches(&match_mon));

        // 2026-06-14 is a Sunday, day=14 -> neither dom nor dow matches
        let no_match_sun = UtcDateTime::new(2026, 6, 14, 11, 30, 0).unwrap();
        assert!(!cron.matches(&no_match_sun));

        // 2026-06-14 has dom=14 (miss), but 2026-06-15 has dom=15 and weekday=1
        // 10:30 fails hour step 9-17/2 (9,11,13,15,17)
        let miss_hour = UtcDateTime::new(2026, 6, 15, 10, 30, 0).unwrap();
        assert!(!cron.matches(&miss_hour));
    }

    #[test]
    fn parse_rejects_malformed_expressions() {
        assert!(matches!(
            CronExpr::parse("* * * *"),
            Err(CronError::InvalidFieldCount(4))
        ));
        assert!(CronExpr::parse("*/0 * * * *").is_err());
        assert!(CronExpr::parse("60 * * * *").is_err());
        assert!(CronExpr::parse("* * 0 * *").is_err());
        assert!(CronExpr::parse("* * * 13 *").is_err());
        assert!(CronExpr::parse("10-5 * * * *").is_err());
        assert!(CronExpr::parse("* * * * 8").is_err());
    }

    #[test]
    fn sunday_seven_normalizes_to_zero() {
        let cron = CronExpr::parse("30 8 * * 7").unwrap();
        // 2026-06-07 is Sunday
        let sun = UtcDateTime::new(2026, 6, 7, 8, 30, 0).unwrap();
        assert_eq!(sun.weekday(), 0);
        assert!(cron.matches(&sun));
    }

    #[test]
    fn next_after_advances_across_month_and_leap_year() {
        let daily_0830 = CronExpr::parse("30 8 * * *").unwrap();
        let before = UtcDateTime::new(2026, 6, 15, 8, 30, 0).unwrap();
        assert_eq!(
            daily_0830.next_after(&before),
            Some(UtcDateTime::new(2026, 6, 16, 8, 30, 0).unwrap())
        );

        let before_sec = UtcDateTime::new(2026, 6, 15, 8, 29, 59).unwrap();
        assert_eq!(
            daily_0830.next_after(&before_sec),
            Some(UtcDateTime::new(2026, 6, 15, 8, 30, 0).unwrap())
        );

        // Leap day cron: Feb 29 00:00 UTC after 2024-03-01 -> 2028-02-29
        let leap = CronExpr::parse("0 0 29 2 *").unwrap();
        let after_2024 = UtcDateTime::new(2024, 3, 1, 0, 0, 0).unwrap();
        assert_eq!(
            leap.next_after(&after_2024),
            Some(UtcDateTime::new(2028, 2, 29, 0, 0, 0).unwrap())
        );

        // Impossible date Feb 31 returns None
        let impossible = CronExpr::parse("0 0 31 2 *").unwrap();
        assert_eq!(impossible.next_after(&after_2024), None);
    }

    #[test]
    fn clock_extremes_and_cycle_boundaries_never_overflow_or_wrap() {
        let every_min = CronExpr::parse("* * * * *").unwrap();
        assert_eq!(every_min.next_after_ms(i64::MAX), None);
        let after_min = every_min
            .next_after_ms(i64::MIN)
            .expect("next minute after i64::MIN");
        assert!(after_min > i64::MIN);
        assert_eq!(after_min.rem_euclid(60_000), 0);

        assert!(UtcDateTime::try_from_epoch_secs(i64::MAX).is_err());
        assert!(UtcDateTime::try_from_epoch_secs(i64::MIN).is_err());
        let max_year = UtcDateTime::new(i32::MAX, 12, 31, 23, 59, 30).unwrap();
        assert_eq!(every_min.next_after(&max_year), None);

        // Gregorian 400-year cycle boundary: 2369-12-31T23:59:30Z -> 2370-01-01T00:00:00Z
        let end_of_cycle = UtcDateTime::new(2369, 12, 31, 23, 59, 30).unwrap();
        let next = every_min.next_after(&end_of_cycle).unwrap();
        assert_eq!(next, UtcDateTime::new(2370, 1, 1, 0, 0, 0).unwrap());

        // Non-leap century year 2100 skips Feb 29.
        assert!(!is_leap_year(2100));
        assert_eq!(days_in_month(2100, 2), 28);
        let feb_28 = UtcDateTime::new(2100, 2, 28, 23, 59, 0).unwrap();
        let daily_midnight = CronExpr::parse("0 0 * * *").unwrap();
        assert_eq!(
            daily_midnight.next_after(&feb_28),
            Some(UtcDateTime::new(2100, 3, 1, 0, 0, 0).unwrap())
        );

        // JSON wire roundtrip preserves format and rejects invalid dates.
        let json = serde_json::to_value(end_of_cycle).unwrap();
        assert_eq!(json["year"], 2369);
        assert_eq!(json["month"], 12);
        let roundtrip: UtcDateTime = serde_json::from_value(json).unwrap();
        assert_eq!(roundtrip, end_of_cycle);
        assert_eq!(roundtrip.year(), 2369);
        assert_eq!(roundtrip.month(), 12);
        assert_eq!(roundtrip.day(), 31);
        assert_eq!(roundtrip.hour(), 23);
        assert_eq!(roundtrip.minute(), 59);
        assert_eq!(roundtrip.second(), 30);

        let bad_json = serde_json::json!({
            "year": 2026,
            "month": 2,
            "day": 30,
            "hour": 0,
            "minute": 0,
            "second": 0
        });
        assert!(serde_json::from_value::<UtcDateTime>(bad_json).is_err());
    }
}
