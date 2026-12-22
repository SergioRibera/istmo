//! Dates, times, weekdays, relative days and durations.

use std::time::Duration;

use super::{Formatter, Fraction};
use crate::calendar::{Date, Time, Weekday};
use crate::cldr;

/// The standard CLDR date lengths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DateStyle {
    /// `12/22/26`, `22/12/26`.
    Short,
    /// `Dec 22, 2026`, `22 dic 2026`.
    Medium,
    /// `December 22, 2026`, `22 de diciembre de 2026`.
    Long,
    /// `Tuesday, December 22, 2026`, `martes, 22 de diciembre de 2026`.
    Full,
}

/// Dates without some of their fields, in the language's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DatePattern {
    /// Day and abbreviated month: `Dec 22`, `22 dic`.
    MonthDay,
    /// Abbreviated weekday, day and month: `Tue, Dec 22`, `mar, 22 dic`.
    WeekdayMonthDay,
    /// Day and full month: `December 22`, `22 de diciembre`.
    MonthDayLong,
    /// Full month and year: `December 2026`, `diciembre de 2026`.
    YearMonth,
    /// Day and month as numbers: `12/22`, `22/12`.
    NumericMonthDay,
}

/// Width of a month name standing alone (a calendar header).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MonthWidth {
    /// `January`, `enero`.
    Wide,
    /// `Jan`, `ene`.
    Abbreviated,
}

/// Width of a weekday name standing alone (a week strip, a column).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WeekdayWidth {
    /// `Monday`, `lunes`.
    Wide,
    /// `Mon`, `lun`.
    Abbreviated,
    /// `Mo`, `LU`.
    Short,
    /// `M`, `L`.
    Narrow,
}

/// How a [`Duration`] is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DurationStyle {
    /// Short unit names: `1 hr, 5 min`, `1 h y 5 min`.
    Short,
    /// Narrow unit names: `1h 5m`, `1h 5min`.
    Narrow,
    /// A clock: `1:05:00`, or `5:07` under an hour.
    Clock,
}

impl Formatter {
    /// Whether times use a 24-hour clock.
    #[must_use]
    pub fn uses_24h(&self) -> bool {
        self.inner.uses_24h
    }

    /// The first day of the week.
    #[must_use]
    pub fn first_day_of_week(&self) -> Weekday {
        self.inner.first_day
    }

    /// The seven days in the order the user's week runs.
    #[must_use]
    pub fn week(&self) -> [Weekday; 7] {
        Weekday::week_from(self.inner.first_day)
    }

    /// The name of `day` standing alone.
    #[must_use]
    pub fn weekday_name(&self, day: Weekday, width: WeekdayWidth) -> &'static str {
        let tables = self.inner.data;
        let names = match width {
            WeekdayWidth::Wide => &tables.weekdays_standalone_wide,
            WeekdayWidth::Abbreviated => &tables.weekdays_standalone_abbreviated,
            WeekdayWidth::Short => &tables.weekdays_standalone_short,
            WeekdayWidth::Narrow => &tables.weekdays_standalone_narrow,
        };
        names[day.index()]
    }

    /// The name of `month` (1–12) standing alone, `None` outside 1–12.
    #[must_use]
    pub fn month_name(&self, month: u8, width: MonthWidth) -> Option<&'static str> {
        let tables = self.inner.data;
        let names = match width {
            MonthWidth::Wide => &tables.months_standalone_wide,
            MonthWidth::Abbreviated => &tables.months_standalone_abbreviated,
        };
        names.get(usize::from(month).checked_sub(1)?).copied()
    }

    /// `date` in one of the standard lengths.
    #[must_use]
    pub fn date(&self, date: Date, style: DateStyle) -> String {
        let tables = self.inner.data;
        let pattern = match style {
            DateStyle::Short => tables.date_short,
            DateStyle::Medium => tables.date_medium,
            DateStyle::Long => tables.date_long,
            DateStyle::Full => tables.date_full,
        };
        self.render(pattern, Some(date), None)
    }

    /// `date` with some fields left out.
    #[must_use]
    pub fn date_pattern(&self, date: Date, pattern: DatePattern) -> String {
        let tables = self.inner.data;
        let pattern = match pattern {
            DatePattern::MonthDay => tables.month_day,
            DatePattern::WeekdayMonthDay => tables.weekday_month_day,
            DatePattern::MonthDayLong => tables.month_day_long,
            DatePattern::YearMonth => tables.year_month,
            DatePattern::NumericMonthDay => tables.numeric_month_day,
        };
        self.render(pattern, Some(date), None)
    }

    /// Hours and minutes, on the user's clock: `3:07 PM`, `15:07`.
    #[must_use]
    pub fn time(&self, time: Time) -> String {
        let tables = self.inner.data;
        let pattern = if self.inner.uses_24h {
            tables.hm24
        } else {
            tables.hm12
        };
        self.render(pattern, None, Some(time))
    }

    /// Hours, minutes and seconds, on the user's clock.
    #[must_use]
    pub fn time_with_seconds(&self, time: Time) -> String {
        let tables = self.inner.data;
        let pattern = if self.inner.uses_24h {
            tables.hms24
        } else {
            tables.hms12
        };
        self.render(pattern, None, Some(time))
    }

    /// A day `days` from today: `today`, `yesterday`, `tomorrow` (and
    /// the two-day words some languages have, like `anteayer`), else
    /// `in 3 days` / `3 days ago`.
    #[must_use]
    pub fn relative_day(&self, days: i64) -> String {
        let tables = self.inner.data;
        if let Ok(offset) = i8::try_from(days)
            && let Some((_, word)) = tables.relative_days.iter().find(|(d, _)| *d == offset)
        {
            return self.finish((*word).to_owned());
        }
        let counted = if days < 0 {
            tables.days_past
        } else {
            tables.days_future
        };
        #[expect(clippy::cast_precision_loss, reason = "day counts are far below 2^53")]
        let count = days.unsigned_abs() as f64;
        self.counted(counted, count, Fraction::NONE)
    }

    /// [`relative_day`](Self::relative_day) of `date` seen from `today`.
    #[must_use]
    pub fn relative_date(&self, date: Date, today: Date) -> String {
        self.relative_day(today.days_until(date))
    }

    /// `duration`, to the second. Unit styles name hours and minutes, and
    /// seconds only under an hour, leaving out zero parts (`1 h, 5 min`,
    /// `45 s`); the clock style shows `h:mm:ss`, or `m:ss` under an hour.
    #[must_use]
    pub fn duration(&self, duration: Duration, style: DurationStyle) -> String {
        let total = duration.as_secs();
        let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
        let tables = self.inner.data;
        let (units, list) = match style {
            DurationStyle::Clock => {
                return if hours > 0 {
                    format!("{hours}:{minutes:02}:{seconds:02}")
                } else {
                    format!("{minutes}:{seconds:02}")
                };
            }
            DurationStyle::Short => (&tables.durations_short, &tables.unit_list_short),
            DurationStyle::Narrow => (&tables.durations_narrow, &tables.unit_list_narrow),
        };
        #[expect(
            clippy::cast_precision_loss,
            reason = "hours, minutes and seconds of a duration are far below 2^53"
        )]
        let part = |counted: cldr::Counted, value: u64| {
            self.counted(counted, value as f64, Fraction::NONE)
        };
        let mut parts = Vec::with_capacity(3);
        if hours > 0 {
            parts.push(part(units.hour, hours));
        }
        if minutes > 0 {
            parts.push(part(units.minute, minutes));
        }
        if hours == 0 && (seconds > 0 || minutes == 0) {
            parts.push(part(units.second, seconds));
        }
        self.finish(list.join(&parts))
    }

    /// `pattern` (CLDR date pattern syntax) filled from `date` and `time`.
    fn render(&self, pattern: &str, date: Option<Date>, time: Option<Time>) -> String {
        let tables = self.inner.data;
        let mut out = String::with_capacity(pattern.len() + 16);
        let mut chars = pattern.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\'' {
                if chars.peek() == Some(&'\'') {
                    chars.next();
                    out.push('\'');
                    continue;
                }
                for literal in chars.by_ref() {
                    if literal == '\'' {
                        break;
                    }
                    out.push(literal);
                }
                continue;
            }
            if !ch.is_ascii_alphabetic() {
                out.push(ch);
                continue;
            }
            let mut width = 1;
            while chars.peek() == Some(&ch) {
                chars.next();
                width += 1;
            }
            Self::field(&mut out, ch, width, date, time, tables);
        }
        self.finish(out)
    }

    fn field(
        out: &mut String,
        letter: char,
        width: usize,
        date: Option<Date>,
        time: Option<Time>,
        tables: &cldr::LocaleData,
    ) {
        use std::fmt::Write as _;

        let month = date.map(|d| usize::from(d.month()) - 1);
        let hour = time.map(Time::hour);
        // Writing to a `String` cannot fail.
        let _ = match (letter, width) {
            ('y', 2) => date.map(|d| write!(out, "{:02}", d.year().rem_euclid(100))),
            ('y', _) => date.map(|d| write!(out, "{}", d.year())),
            ('M' | 'L', 1) => date.map(|d| write!(out, "{}", d.month())),
            ('M' | 'L', 2) => date.map(|d| write!(out, "{:02}", d.month())),
            ('M', 3) => month
                .map(|m| out.push_str(tables.months_abbreviated[m]))
                .map(Ok),
            ('M', _) => month.map(|m| out.push_str(tables.months_wide[m])).map(Ok),
            ('L', 3) => month
                .map(|m| out.push_str(tables.months_standalone_abbreviated[m]))
                .map(Ok),
            ('L', _) => month
                .map(|m| out.push_str(tables.months_standalone_wide[m]))
                .map(Ok),
            ('d', 1) => date.map(|d| write!(out, "{}", d.day())),
            ('d', _) => date.map(|d| write!(out, "{:02}", d.day())),
            ('E' | 'c', 4) => date
                .map(|d| out.push_str(tables.weekdays_wide[d.weekday().index()]))
                .map(Ok),
            ('E' | 'c', 5) => date
                .map(|d| out.push_str(tables.weekdays_standalone_narrow[d.weekday().index()]))
                .map(Ok),
            ('E' | 'c', 6) => date
                .map(|d| out.push_str(tables.weekdays_standalone_short[d.weekday().index()]))
                .map(Ok),
            ('E' | 'c', _) => date
                .map(|d| out.push_str(tables.weekdays_abbreviated[d.weekday().index()]))
                .map(Ok),
            ('H', 1) => hour.map(|h| write!(out, "{h}")),
            ('H', _) => hour.map(|h| write!(out, "{h:02}")),
            ('h', w) => hour.map(|h| {
                let h12 = match h % 12 {
                    0 => 12,
                    other => other,
                };
                if w == 1 {
                    write!(out, "{h12}")
                } else {
                    write!(out, "{h12:02}")
                }
            }),
            ('m', 1) => time.map(|t| write!(out, "{}", t.minute())),
            ('m', _) => time.map(|t| write!(out, "{:02}", t.minute())),
            ('s', 1) => time.map(|t| write!(out, "{}", t.second())),
            ('s', _) => time.map(|t| write!(out, "{:02}", t.second())),
            ('a', _) => hour
                .map(|h| out.push_str(if h < 12 { tables.am } else { tables.pm }))
                .map(Ok),
            // `tools/cldr.py` refuses patterns with other letters.
            (other, _) => {
                for _ in 0..width {
                    out.push(other);
                }
                None
            }
        };
    }
}
