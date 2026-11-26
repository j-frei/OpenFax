//! Local presentation of Unix timestamps. Archive metadata retains the Unix values.

use chrono::{DateTime, FixedOffset, Local, Utc};
use serde::{Deserialize, Serialize};
use std::io;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeZone {
    #[default]
    Utc,
    Local,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DateFormat {
    #[default]
    Iso,
    DayMonthYear,
    DayMonthYearSlashes,
    MonthDayYear,
}

impl DateFormat {
    pub const ALL: [Self; 4] = [
        Self::Iso,
        Self::DayMonthYear,
        Self::DayMonthYearSlashes,
        Self::MonthDayYear,
    ];

    pub fn example(self) -> &'static str {
        match self {
            Self::Iso => "2026-11-25",
            Self::DayMonthYear => "25.11.2026",
            Self::DayMonthYearSlashes => "25/11/2026",
            Self::MonthDayYear => "11/25/2026",
        }
    }

    fn pattern(self) -> &'static str {
        match self {
            Self::Iso => "%Y-%m-%d",
            Self::DayMonthYear => "%d.%m.%Y",
            Self::DayMonthYearSlashes => "%d/%m/%Y",
            Self::MonthDayYear => "%m/%d/%Y",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeFormat {
    #[default]
    Hours24Seconds,
    Hours24,
    Hours12,
}

impl TimeFormat {
    pub const ALL: [Self; 3] = [Self::Hours24Seconds, Self::Hours24, Self::Hours12];

    pub fn example(self) -> &'static str {
        match self {
            Self::Hours24Seconds => "14:05:09",
            Self::Hours24 => "14:05",
            Self::Hours12 => "02:05 PM",
        }
    }

    fn pattern(self) -> &'static str {
        match self {
            Self::Hours24Seconds => "%H:%M:%S",
            Self::Hours24 => "%H:%M",
            Self::Hours12 => "%I:%M %p",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DateTimeStyle {
    pub zone: TimeZone,
    pub date: DateFormat,
    pub time: TimeFormat,
}

#[derive(Default)]
pub(crate) struct FormattedDateTime {
    pub(crate) date: String,
    pub(crate) time: String,
    pub(crate) zone: String,
}

impl FormattedDateTime {
    pub(crate) fn timestamp(&self) -> String {
        format!("{} {} {}", self.date, self.time, self.zone)
    }
}

impl DateTimeStyle {
    pub fn display(self, unix_seconds: u64) -> io::Result<String> {
        Ok(self.format(unix_seconds)?.timestamp())
    }

    pub(crate) fn format(self, unix_seconds: u64) -> io::Result<FormattedDateTime> {
        let utc = i64::try_from(unix_seconds)
            .ok()
            .and_then(|seconds| DateTime::<Utc>::from_timestamp(seconds, 0))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "Fax timestamp is out of range")
            })?;
        let local = match self.zone {
            TimeZone::Utc => utc.fixed_offset(),
            TimeZone::Local => utc.with_timezone(&Local).fixed_offset(),
        };
        Ok(self.format_at(local))
    }

    fn format_at(self, timestamp: DateTime<FixedOffset>) -> FormattedDateTime {
        let zone = match self.zone {
            TimeZone::Utc => "UTC".into(),
            TimeZone::Local => timestamp.format("%:z").to_string(),
        };
        FormattedDateTime {
            date: timestamp.format(self.date.pattern()).to_string(),
            time: timestamp.format(self.time.pattern()).to_string(),
            zone,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_formats_use_the_supplied_offset_and_allow_date_rollover() {
        let style = DateTimeStyle {
            zone: TimeZone::Local,
            date: DateFormat::DayMonthYear,
            time: TimeFormat::Hours12,
        };
        let timestamp = DateTime::parse_from_rfc3339("2026-11-26T00:05:09+01:00").unwrap();
        let formatted = style.format_at(timestamp);
        assert_eq!(formatted.timestamp(), "26.11.2026 12:05 AM +01:00");
        let utc = DateTimeStyle::default()
            .format(timestamp.timestamp() as u64)
            .unwrap();
        assert_eq!(utc.timestamp(), "2026-11-25 23:05:09 UTC");
        let local = style.format(timestamp.timestamp() as u64).unwrap();
        assert_eq!(
            local.zone,
            timestamp.with_timezone(&Local).format("%:z").to_string()
        );
    }
}
