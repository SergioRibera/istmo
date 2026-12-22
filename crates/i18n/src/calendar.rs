//! Civil dates, times of day and weekdays: just enough calendar to format
//! with, so the crate takes no date library. Convert from yours (`jiff`,
//! `chrono`, `time`) with [`Date::new`] and [`Time::new`].

use std::fmt;

/// A day of the week.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Weekday {
    /// Monday, ISO day 1.
    Monday,
    /// Tuesday, ISO day 2.
    Tuesday,
    /// Wednesday, ISO day 3.
    Wednesday,
    /// Thursday, ISO day 4.
    Thursday,
    /// Friday, ISO day 5.
    Friday,
    /// Saturday, ISO day 6.
    Saturday,
    /// Sunday, ISO day 7.
    Sunday,
}

impl Weekday {
    /// Every day, Monday first.
    pub const ALL: [Self; 7] = [
        Self::Monday,
        Self::Tuesday,
        Self::Wednesday,
        Self::Thursday,
        Self::Friday,
        Self::Saturday,
        Self::Sunday,
    ];

    /// The ISO 8601 number: Monday = 1 … Sunday = 7.
    #[must_use]
    pub const fn iso(self) -> u8 {
        match self {
            Self::Monday => 1,
            Self::Tuesday => 2,
            Self::Wednesday => 3,
            Self::Thursday => 4,
            Self::Friday => 5,
            Self::Saturday => 6,
            Self::Sunday => 7,
        }
    }

    /// The day with ISO number `iso` (Monday = 1 … Sunday = 7), the
    /// numbering istmo's `Formats::first_day_of_week` uses.
    #[must_use]
    pub const fn from_iso(iso: u8) -> Option<Self> {
        match iso {
            1 => Some(Self::Monday),
            2 => Some(Self::Tuesday),
            3 => Some(Self::Wednesday),
            4 => Some(Self::Thursday),
            5 => Some(Self::Friday),
            6 => Some(Self::Saturday),
            7 => Some(Self::Sunday),
            _ => None,
        }
    }

    /// The day after this one.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Monday => Self::Tuesday,
            Self::Tuesday => Self::Wednesday,
            Self::Wednesday => Self::Thursday,
            Self::Thursday => Self::Friday,
            Self::Friday => Self::Saturday,
            Self::Saturday => Self::Sunday,
            Self::Sunday => Self::Monday,
        }
    }

    /// Position in Monday-first arrays.
    pub(crate) const fn index(self) -> usize {
        self.iso() as usize - 1
    }

    /// The seven days starting at `first`.
    #[must_use]
    pub fn week_from(first: Self) -> [Self; 7] {
        let mut day = first;
        std::array::from_fn(|_| {
            let current = day;
            day = day.next();
            current
        })
    }
}

/// Why a [`Date`] or [`Time`] was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarError {
    /// The month is not 1–12.
    Month(u8),
    /// The day does not exist in that month.
    Day {
        /// Year asked for.
        year: i32,
        /// Month asked for.
        month: u8,
        /// Day asked for.
        day: u8,
    },
    /// Hour above 23, minute above 59 or second above 59.
    Time {
        /// Hour asked for.
        hour: u8,
        /// Minute asked for.
        minute: u8,
        /// Second asked for.
        second: u8,
    },
}

impl fmt::Display for CalendarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Month(month) => write!(f, "month {month} is not 1-12"),
            Self::Day { year, month, day } => {
                write!(f, "{year:04}-{month:02} has no day {day}")
            }
            Self::Time {
                hour,
                minute,
                second,
            } => write!(f, "{hour:02}:{minute:02}:{second:02} is not a time of day"),
        }
    }
}

impl std::error::Error for CalendarError {}

/// A day in the proleptic Gregorian calendar, without time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Date {
    year: i32,
    month: u8,
    day: u8,
}

impl Date {
    /// The date `year`-`month`-`day`.
    ///
    /// # Errors
    ///
    /// [`CalendarError::Month`] or [`CalendarError::Day`] when the day
    /// does not exist.
    pub const fn new(year: i32, month: u8, day: u8) -> Result<Self, CalendarError> {
        if month < 1 || month > 12 {
            return Err(CalendarError::Month(month));
        }
        if day < 1 || day > days_in_month(year, month) {
            return Err(CalendarError::Day { year, month, day });
        }
        Ok(Self { year, month, day })
    }

    /// The year (astronomical: 0 is 1 BC).
    #[must_use]
    pub const fn year(self) -> i32 {
        self.year
    }

    /// The month, 1–12.
    #[must_use]
    pub const fn month(self) -> u8 {
        self.month
    }

    /// The day of the month, from 1.
    #[must_use]
    pub const fn day(self) -> u8 {
        self.day
    }

    /// Days since 1970-01-01 (negative before).
    #[must_use]
    pub const fn days_since_epoch(self) -> i64 {
        // Howard Hinnant's `days_from_civil`.
        let year = self.year as i64 - if self.month <= 2 { 1 } else { 0 };
        let era = year.div_euclid(400);
        let year_of_era = year - era * 400;
        let month = self.month as i64;
        let day_of_year =
            (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + self.day as i64 - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        era * 146_097 + day_of_era - 719_468
    }

    /// The day of the week.
    #[must_use]
    pub const fn weekday(self) -> Weekday {
        // 1970-01-01 was a Thursday: three days after a Monday.
        match (self.days_since_epoch() + 3).rem_euclid(7) {
            0 => Weekday::Monday,
            1 => Weekday::Tuesday,
            2 => Weekday::Wednesday,
            3 => Weekday::Thursday,
            4 => Weekday::Friday,
            5 => Weekday::Saturday,
            _ => Weekday::Sunday,
        }
    }

    /// Whole days from `self` to `other`: positive when `other` is later.
    #[must_use]
    pub const fn days_until(self, other: Self) -> i64 {
        other.days_since_epoch() - self.days_since_epoch()
    }
}

/// A time of day, without time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Time {
    hour: u8,
    minute: u8,
    second: u8,
}

impl Time {
    /// The time `hour`:`minute`:`second` (24-hour).
    ///
    /// # Errors
    ///
    /// [`CalendarError::Time`] when a field is out of range.
    pub const fn new(hour: u8, minute: u8, second: u8) -> Result<Self, CalendarError> {
        if hour > 23 || minute > 59 || second > 59 {
            return Err(CalendarError::Time {
                hour,
                minute,
                second,
            });
        }
        Ok(Self {
            hour,
            minute,
            second,
        })
    }

    /// Hour, 0–23.
    #[must_use]
    pub const fn hour(self) -> u8 {
        self.hour
    }

    /// Minute, 0–59.
    #[must_use]
    pub const fn minute(self) -> u8 {
        self.minute
    }

    /// Second, 0–59.
    #[must_use]
    pub const fn second(self) -> u8 {
        self.second
    }
}

const fn is_leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

const fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

#[cfg(test)]
mod tests {
    use super::{CalendarError, Date, Time, Weekday};

    #[test]
    fn dates_are_validated() {
        assert!(Date::new(2024, 2, 29).is_ok());
        assert_eq!(
            Date::new(2023, 2, 29),
            Err(CalendarError::Day {
                year: 2023,
                month: 2,
                day: 29
            })
        );
        assert_eq!(Date::new(2023, 13, 1), Err(CalendarError::Month(13)));
        assert!(Time::new(24, 0, 0).is_err());
    }

    #[test]
    fn weekdays_and_day_counts() {
        let epoch = Date::new(1970, 1, 1).unwrap();
        assert_eq!(epoch.days_since_epoch(), 0);
        assert_eq!(epoch.weekday(), Weekday::Thursday);
        let day = Date::new(2026, 12, 22).unwrap();
        assert_eq!(day.weekday(), Weekday::Tuesday);
        assert_eq!(
            Date::new(1969, 12, 31).unwrap().weekday(),
            Weekday::Wednesday
        );
        assert_eq!(epoch.days_until(Date::new(1971, 1, 1).unwrap()), 365);
        assert_eq!(
            Weekday::week_from(Weekday::Sunday)[..2],
            [Weekday::Sunday, Weekday::Monday]
        );
    }
}
