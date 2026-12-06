//! Pure-Rust 5-field UTC cron parser, calendar arithmetic, and next-run evaluator.
//!
//! Avoids external date crates by implementing Howard Hinnant's civil-from-days /
//! days-from-civil integer algorithms directly for `UtcDateTime`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

const SECONDS_PER_MINUTE: i64 = 60;
const SECONDS_PER_HOUR: i64 = 3_600;
const SECONDS_PER_DAY: i64 = 86_400;
const MAX_SEARCH_YEARS: i32 = 40;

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

/// Pure-Rust UTC date and time representation without external date crates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct UtcDateTime {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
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

    pub fn from_epoch_secs(epoch_secs: i64) -> Self {
        let days = epoch_secs.div_euclid(SECONDS_PER_DAY);
        let secs_of_day = epoch_secs.rem_euclid(SECONDS_PER_DAY);
        let (year, month, day) = civil_from_days(days);
        let hour = (secs_of_day / SECONDS_PER_HOUR) as u8;
        let minute = ((secs_of_day % SECONDS_PER_HOUR) / SECONDS_PER_MINUTE) as u8;
        let second = (secs_of_day % SECONDS_PER_MINUTE) as u8;
        Self {
            year,
            month,
            day,
            hour,
            minute,
            second,
        }
    }

    pub fn to_epoch_secs(&self) -> i64 {
        let days = days_from_civil(i64::from(self.year), i64::from(self.month), i64::from(self.day));
        days * SECONDS_PER_DAY
            + i64::from(self.hour) * SECONDS_PER_HOUR
            + i64::from(self.minute) * SECONDS_PER_MINUTE
            + i64::from(self.second)
    }

    pub fn from_epoch_ms(epoch_ms: i64) -> Self {
        Self::from_epoch_secs(epoch_ms.div_euclid(1_000))
    }

    pub fn to_epoch_ms(&self) -> i64 {
        self.to_epoch_secs().saturating_mul(1_000)
    }

    /// Day of week in cron convention: `0 = Sunday ..= 6 = Saturday`.
    pub fn weekday(&self) -> u8 {
        let days = days_from_civil(i64::from(self.year), i64::from(self.month), i64::from(self.day));
        // 1970-01-01 (days = 0) was Thursday (4).
        (days + 4).rem_euclid(7) as u8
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
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

pub fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Converts days since 1970-01-01 UTC into proleptic Gregorian `(year, month, day)`.
pub fn civil_from_days(days_since_unix_epoch: i64) -> (i32, u8, u8) {
    let z = days_since_unix_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (y + if m <= 2 { 1 } else { 0 }) as i32;
    (year, m as u8, d as u8)
}

/// Converts proleptic Gregorian `(year, month, day)` into days since 1970-01-01 UTC.
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CronField {
    mask: u64,
    is_wildcard: bool,
}

impl CronField {
    fn matches(&self, value: u8) -> bool {
        value < 64 && (self.mask & (1_u64 << value)) != 0
    }

    fn parse(
        spec: &str,
        field_name: &'static str,
        min: u8,
        max: u8,
        normalize_sunday: bool,
    ) -> Result<Self, CronError> {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return Err(CronError::InvalidFieldToken {
                field: field_name,
                token: spec.to_string(),
                reason: "empty field".to_string(),
            });
        }

        let is_wildcard = trimmed == "*";
        let mut mask = 0_u64;

        for part in trimmed.split(',') {
            if part.is_empty() {
                return Err(CronError::InvalidFieldToken {
                    field: field_name,
                    token: spec.to_string(),
                    reason: "empty list entry".to_string(),
                });
            }

            let (range_part, step) = match part.split_once('/') {
                Some((lhs, rhs)) => {
                    if rhs.contains('/') {
                        return Err(CronError::InvalidFieldToken {
                            field: field_name,
                            token: part.to_string(),
                            reason: "multiple '/' in token".to_string(),
                        });
                    }
                    let step_val: u8 = rhs.parse().map_err(|_| CronError::InvalidFieldToken {
                        field: field_name,
                        token: part.to_string(),
                        reason: "invalid step integer".to_string(),
                    })?;
                    if step_val == 0 {
                        return Err(CronError::InvalidFieldToken {
                            field: field_name,
                            token: part.to_string(),
                            reason: "step must be >= 1".to_string(),
                        });
                    }
                    (lhs, step_val)
                }
                None => (part, 1),
            };

            let (start, end) = if range_part == "*" {
                (min, if normalize_sunday { 6 } else { max })
            } else if let Some((lo_str, hi_str)) = range_part.split_once('-') {
                let lo = parse_bound(lo_str, field_name, min, max)?;
                let hi = parse_bound(hi_str, field_name, min, max)?;
                if lo > hi {
                    return Err(CronError::InvalidFieldToken {
                        field: field_name,
                        token: part.to_string(),
                        reason: format!("range start {lo} > end {hi}"),
                    });
                }
                (lo, hi)
            } else {
                let single = parse_bound(range_part, field_name, min, max)?;
                if step == 1 {
                    (single, single)
                } else {
                    (single, if normalize_sunday { 6 } else { max })
                }
            };

            let mut cur = start;
            while cur <= end {
                let bit_val = if normalize_sunday && cur == 7 { 0 } else { cur };
                mask |= 1_u64 << bit_val;
                match cur.checked_add(step) {
                    Some(next) => cur = next,
                    None => break,
                }
            }
        }

        if mask == 0 {
            return Err(CronError::InvalidFieldToken {
                field: field_name,
                token: spec.to_string(),
                reason: "field matched zero values".to_string(),
            });
        }

        Ok(Self { mask, is_wildcard })
    }
}

fn parse_bound(raw: &str, field_name: &'static str, min: u8, max: u8) -> Result<u8, CronError> {
    let val: u8 = raw.parse().map_err(|_| CronError::InvalidFieldToken {
        field: field_name,
        token: raw.to_string(),
        reason: "expected non-negative integer".to_string(),
    })?;
    if val < min || val > max {
        return Err(CronError::InvalidFieldToken {
            field: field_name,
            token: raw.to_string(),
            reason: format!("value {val} out of range {min}..={max}"),
        });
    }
    Ok(val)
}

/// Compiled 5-field UTC cron expression (`minute hour day_of_month month day_of_week`).
///
/// Uses standard Vixie cron day semantics: when both `day_of_month` and `day_of_week`
/// are restricted (non-`*`), a date matches if either field matches; when at least one
/// is `*`, both must match.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CronExpr {
    raw: String,
    minutes: CronField,
    hours: CronField,
    days_of_month: CronField,
    months: CronField,
    days_of_week: CronField,
}

impl CronExpr {
    pub fn parse(expr: &str) -> Result<Self, CronError> {
        let parts: Vec<&str> = expr.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(CronError::InvalidFieldCount(parts.len()));
        }
        let minutes = CronField::parse(parts[0], "minute", 0, 59, false)?;
        let hours = CronField::parse(parts[1], "hour", 0, 23, false)?;
        let days_of_month = CronField::parse(parts[2], "day_of_month", 1, 31, false)?;
        let months = CronField::parse(parts[3], "month", 1, 12, false)?;
        let days_of_week = CronField::parse(parts[4], "day_of_week", 0, 7, true)?;

        Ok(Self {
            raw: parts.join(" "),
            minutes,
            hours,
            days_of_month,
            months,
            days_of_week,
        })
    }

    pub fn as_str(&self) -> &str {
        &self.raw
    }

    pub fn matches(&self, dt: &UtcDateTime) -> bool {
        if !self.minutes.matches(dt.minute)
            || !self.hours.matches(dt.hour)
            || !self.months.matches(dt.month)
        {
            return false;
        }

        self.matches_day(dt.day, dt.weekday())
    }

    fn matches_day(&self, day: u8, weekday: u8) -> bool {
        let dom_match = self.days_of_month.matches(day);
        let dow_match = self.days_of_week.matches(weekday);
        if !self.days_of_month.is_wildcard && !self.days_of_week.is_wildcard {
            dom_match || dow_match
        } else {
            dom_match && dow_match
        }
    }

    /// Returns the earliest `UtcDateTime` (with `second = 0`) strictly after `after`
    /// that matches this cron expression, or `None` if no match exists within 40 years.
    pub fn next_after(&self, after: &UtcDateTime) -> Option<UtcDateTime> {
        let next_min_epoch = (after.to_epoch_secs().div_euclid(SECONDS_PER_MINUTE) + 1)
            * SECONDS_PER_MINUTE;
        let start = UtcDateTime::from_epoch_secs(next_min_epoch);
        let max_year = start.year.saturating_add(MAX_SEARCH_YEARS);

        let mut year = start.year;
        let mut month = start.month;
        let mut day = start.day;
        let mut hour = start.hour;
        let mut minute = start.minute;

        while year <= max_year {
            if !self.months.matches(month) {
                month += 1;
                if month > 12 {
                    month = 1;
                    year += 1;
                }
                day = 1;
                hour = 0;
                minute = 0;
                continue;
            }

            let dim = days_in_month(year, month);
            if day > dim {
                month += 1;
                if month > 12 {
                    month = 1;
                    year += 1;
                }
                day = 1;
                hour = 0;
                minute = 0;
                continue;
            }

            let candidate_day = UtcDateTime {
                year,
                month,
                day,
                hour: 0,
                minute: 0,
                second: 0,
            };
            if !self.matches_day(day, candidate_day.weekday()) {
                day += 1;
                hour = 0;
                minute = 0;
                continue;
            }

            if !self.hours.matches(hour) {
                hour += 1;
                minute = 0;
                if hour > 23 {
                    hour = 0;
                    day += 1;
                }
                continue;
            }

            if !self.minutes.matches(minute) {
                minute += 1;
                if minute > 59 {
                    minute = 0;
                    hour += 1;
                    if hour > 23 {
                        hour = 0;
                        day += 1;
                    }
                }
                continue;
            }

            return Some(UtcDateTime {
                year,
                month,
                day,
                hour,
                minute,
                second: 0,
            });
        }

        None
    }

    pub fn next_after_ms(&self, after_ms: i64) -> Option<i64> {
        let dt = UtcDateTime::from_epoch_ms(after_ms);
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
}
