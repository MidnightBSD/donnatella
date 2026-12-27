//! HTML input value parsing for constraints.

use std::borrow::Cow;

use regress::{Flags, Regex};
use time::{Date, Month, Time, Weekday};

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

    pub(super) fn temporal_value(self, value: &str) -> Option<i64> {
        match self {
            Self::Number | Self::Range => None,
            Self::Date => Some(day_number(parse_date(value)?)),
            Self::Time => Some(i64::from(time_millis(parse_time(value)?))),
            Self::DateTime => {
                let (date, time) = value.split_once(['T', ' '])?;
                Some(day_number(parse_date(date)?) * 86_400_000 + i64::from(time_millis(parse_time(time)?)))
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
    i64::from(date.to_julian_day() - 2_440_588)
}

fn time_millis(time: Time) -> u32 {
    ((u32::from(time.hour()) * 60 + u32::from(time.minute())) * 60 + u32::from(time.second())) * 1000
        + u32::from(time.millisecond())
}
