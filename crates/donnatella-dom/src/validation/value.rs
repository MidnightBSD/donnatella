//! HTML input value parsing for constraints.

use std::borrow::Cow;

use regress::{Flags, Regex};
use time::{Date, Month, Time, Weekday};

pub(super) const MILLIS_PER_DAY: i64 = 86_400_000;
const UNIX_EPOCH_JULIAN_DAY: i64 = 2_440_588;

pub(super) fn trim_html_space(value: &str) -> &str {
    value.trim_matches(['\t', '\n', '\x0c', '\r', ' '])
}

pub(super) fn pattern_mismatch(kind: &str, input: &str, multiple: bool, pattern: &str) -> bool {
    let input = if input.contains(['\r', '\n']) {
        Cow::Owned(input.replace(['\r', '\n'], ""))
    } else {
        Cow::Borrowed(input)
    };
    let value = if matches!(kind, "email" | "url") { trim_html_space(&input) } else { &input };
    if value.is_empty() {
        return false;
    }
    let flags = Flags { unicode: true, unicode_sets: true, ..Flags::default() };
    // Check the standalone pattern before wrapping it. Otherwise a malformed
    // pattern with an unmatched closing parenthesis can escape the group.
    if Regex::with_flags(pattern, flags).is_err() {
        return false;
    }
    let Ok(regex) = Regex::with_flags(&format!("^(?:{pattern})$"), flags) else { return false };
    if kind == "email" && multiple {
        value.split(',').any(|address| regex.find(trim_html_space(address)).is_none())
    } else {
        regex.find(value).is_none()
    }
}

fn is_email_address(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else { return false };
    !local.is_empty()
        && local.bytes().all(|byte| byte.is_ascii_alphanumeric() || b".!#$%&'*+/=?^_`{|}~-".contains(&byte))
        && domain.split('.').all(|label| {
            let bytes = label.as_bytes();
            bytes.len() <= 63
                && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
                && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
                && bytes.iter().all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
        })
}

pub(super) fn type_mismatch(kind: &str, input: &str, multiple: bool) -> bool {
    if kind.eq_ignore_ascii_case("email") && multiple {
        let value = trim_html_space(input);
        return !value.is_empty() && value.split(',').any(|address| !is_email_address(trim_html_space(address)));
    }
    let single = input.replace(['\r', '\n'], "");
    let value = trim_html_space(&single);
    if kind.eq_ignore_ascii_case("email") {
        !value.is_empty() && !is_email_address(value)
    } else {
        !value.is_empty() && url::Url::parse(value).is_err()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum NumericType {
    Number,
    Range,
    Date,
    Time,
    DateTime,
    Month,
    Week,
}

impl NumericType {
    pub(super) fn for_kind(kind: &str) -> Option<Self> {
        match kind.to_ascii_lowercase().as_str() {
            "number" => Some(Self::Number),
            "range" => Some(Self::Range),
            "date" => Some(Self::Date),
            "time" => Some(Self::Time),
            "datetime-local" => Some(Self::DateTime),
            "month" => Some(Self::Month),
            "week" => Some(Self::Week),
            _ => None,
        }
    }

    pub(super) fn parse(self, value: &str) -> Option<f64> {
        match self {
            Self::Number | Self::Range => parse_number(value),
            _ => self.temporal_value(value).map(|value| value as f64),
        }
    }

    pub(super) fn number_scale(self) -> f64 {
        match self {
            Self::Date | Self::Week => MILLIS_PER_DAY as f64,
            _ => 1.0,
        }
    }

    pub(super) fn supports_date(self) -> bool {
        matches!(self, Self::Date | Self::Month | Self::Week | Self::Time)
    }

    pub(super) fn parse_date_millis(self, value: &str) -> Option<i64> {
        match self {
            Self::Date | Self::Week => Some(self.temporal_value(value)? * MILLIS_PER_DAY),
            Self::Month => {
                let (year, month) = parse_month(value)?;
                let day = Date::from_calendar_date(year, month, 1).ok()?;
                Some(day_number(day) * MILLIS_PER_DAY)
            }
            Self::Time => self.temporal_value(value),
            _ => None,
        }
    }

    pub(super) fn format_date_millis(self, millis: i64) -> Option<String> {
        let day = millis.div_euclid(MILLIS_PER_DAY);
        match self {
            Self::Date => format_date(date_from_day(day)?),
            Self::Month => {
                let (year, month, _) = date_from_day(day)?.to_calendar_date();
                (year > 0).then(|| format!("{year:04}-{:02}", u8::from(month)))
            }
            Self::Week => format_week(date_from_day(day)?),
            Self::Time => Some(format_time(millis.rem_euclid(MILLIS_PER_DAY))),
            _ => None,
        }
    }

    pub(super) fn format_number(self, number: f64) -> Option<String> {
        if !number.is_finite() {
            return None;
        }
        Some(match self {
            Self::Number | Self::Range => (number + 0.0).to_string(),
            Self::Time => format_time((number.trunc().rem_euclid(MILLIS_PER_DAY as f64) as i64)
                % MILLIS_PER_DAY),
            Self::Date => format_date(date_from_day(bounded_integer(
                (number / self.number_scale()).floor(),
            )?)?)?,
            Self::Week => {
                let date = date_from_day(bounded_integer((number / self.number_scale()).floor())?)?;
                format_week(date)?
            }
            Self::Month => {
                let months = bounded_integer(number.trunc())?;
                let year = months.div_euclid(12) + 1970;
                let month = months.rem_euclid(12) + 1;
                if !(1..=999_999).contains(&year) {
                    return None;
                }
                format!("{year:04}-{month:02}")
            }
            Self::DateTime => Self::format_datetime_millis(bounded_integer(number.trunc())?)?,
        })
    }

    pub(super) fn format_datetime_millis(millis: i64) -> Option<String> {
        let date = format_date(date_from_day(millis.div_euclid(MILLIS_PER_DAY))?)?;
        let time = format_time(millis.rem_euclid(MILLIS_PER_DAY));
        Some(format!("{date}T{time}"))
    }

    pub(super) fn temporal_value(self, value: &str) -> Option<i64> {
        match self {
            Self::Number | Self::Range => None,
            Self::Date => Some(day_number(parse_date(value)?)),
            Self::Time => Some(i64::from(time_millis(parse_time(value)?))),
            Self::DateTime => {
                let (date, time) = value.split_once(['T', ' '])?;
                Some(day_number(parse_date(date)?) * MILLIS_PER_DAY + i64::from(time_millis(parse_time(time)?)))
            }
            Self::Month => {
                let (year, month) = parse_month(value)?;
                Some(i64::from(year - 1970) * 12 + i64::from(u8::from(month) - 1))
            }
            Self::Week => {
                let (year, week) = value.split_once("-W")?;
                let week = Date::from_iso_week_date(parse_year(year)?, two_digits(week)?, Weekday::Monday).ok()?;
                Some(day_number(week))
            }
        }
    }
}

fn parse_number(value: &str) -> Option<f64> {
    let mantissa = value.split(['e', 'E']).next()?;
    if value.starts_with('+') || mantissa.ends_with('.') {
        return None;
    }
    value.parse::<f64>().ok().filter(|number| number.is_finite())
}

fn parse_year(value: &str) -> Option<i32> {
    if value.len() < 4 || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse::<i32>().ok().filter(|&year| year > 0)
}

fn two_digits(value: &str) -> Option<u8> {
    let [a, b] = value.as_bytes() else { return None };
    (a.is_ascii_digit() && b.is_ascii_digit()).then(|| (a - b'0') * 10 + (b - b'0'))
}

fn parse_month(value: &str) -> Option<(i32, Month)> {
    let (year, month) = value.split_once('-')?;
    Some((parse_year(year)?, Month::try_from(two_digits(month)?).ok()?))
}

fn parse_date(value: &str) -> Option<Date> {
    let (year_month, day) = value.rsplit_once('-')?;
    let (year, month) = parse_month(year_month)?;
    Date::from_calendar_date(year, month, two_digits(day)?).ok()
}

fn parse_time(value: &str) -> Option<Time> {
    let (hour, rest) = value.split_once(':')?;
    let (minute, second_and_fraction) = rest.split_once(':').unwrap_or((rest, "00"));
    let (second, fraction) = match second_and_fraction.split_once('.') {
        Some((second, fraction)) if (1..=3).contains(&fraction.len())
            && fraction.bytes().all(|byte| byte.is_ascii_digit()) => {
            let millis = fraction.parse::<u16>().ok()? * 10u16.pow(3 - fraction.len() as u32);
            (second, millis)
        }
        Some(_) => return None,
        None => (second_and_fraction, 0),
    };
    Time::from_hms_milli(two_digits(hour)?, two_digits(minute)?, two_digits(second)?, fraction).ok()
}

fn day_number(date: Date) -> i64 {
    i64::from(date.to_julian_day()) - UNIX_EPOCH_JULIAN_DAY
}

fn bounded_integer(value: f64) -> Option<i64> {
    (value.abs() < i64::MAX as f64).then_some(value as i64)
}

fn date_from_day(day: i64) -> Option<Date> {
    let julian = i32::try_from(day.checked_add(UNIX_EPOCH_JULIAN_DAY)?).ok()?;
    Date::from_julian_day(julian).ok()
}

fn format_date(date: Date) -> Option<String> {
    let (year, month, day) = date.to_calendar_date();
    (year > 0).then(|| format!("{year:04}-{:02}-{day:02}", u8::from(month)))
}

fn format_week(date: Date) -> Option<String> {
    let (year, week, _) = date.to_iso_week_date();
    (year > 0).then(|| format!("{year:04}-W{week:02}"))
}

fn format_time(millis: i64) -> String {
    let hour = millis / 3_600_000;
    let minute = millis / 60_000 % 60;
    let second = millis / 1000 % 60;
    let fraction = millis % 1000;
    if fraction != 0 {
        format!("{hour:02}:{minute:02}:{second:02}.{fraction:03}")
            .trim_end_matches('0')
            .to_owned()
    } else if second != 0 {
        format!("{hour:02}:{minute:02}:{second:02}")
    } else {
        format!("{hour:02}:{minute:02}")
    }
}

fn time_millis(time: Time) -> u32 {
    ((u32::from(time.hour()) * 60 + u32::from(time.minute())) * 60 + u32::from(time.second())) * 1000
        + u32::from(time.millisecond())
}
