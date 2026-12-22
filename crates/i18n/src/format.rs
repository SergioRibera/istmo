//! Locale-aware formatting: numbers, percentages, dates, times,
//! weekdays, relative days, durations and units.
//!
//! A [`Formatter`] is a snapshot for one language and one set of
//! regional preferences. Names and patterns (`d MMM y`, `{0} kg`) come
//! from CLDR for the interface language; separators, the clock, the
//! first day of the week and the unit system come from the user's
//! regional settings ([`FormatPreferences`], filled from istmo's
//! `Formats` when the [`I18n`](crate::I18n) follows the system), with
//! CLDR's defaults for the region where the system says nothing.

mod datetime;
mod number;
mod units;

use std::fmt;
use std::sync::Arc;

use intl_pluralrules::{PluralRuleType, PluralRules};
use unic_langid::LanguageIdentifier;

pub use datetime::{DatePattern, DateStyle, DurationStyle, MonthWidth, WeekdayWidth};
pub use units::{
    Distance, DistanceUnit, Energy, EnergyUnit, Length, LengthUnit, Mass, MassUnit, UnitPreferences,
};

use crate::Language;
use crate::calendar::Weekday;
use crate::cldr::{self, LocaleData};

/// Which system of units the user measures in, as istmo's
/// `MeasurementSystem` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MeasurementSystem {
    /// Kilograms, kilometres, centimetres.
    #[default]
    Metric,
    /// Pounds, miles, inches.
    UsCustomary,
    /// Miles on the road, metric weights and lengths: what the United
    /// Kingdom uses day to day.
    UkImperial,
}

/// The user's regional settings. Every field is optional: what is
/// `None` comes from CLDR's defaults for [`region`](Self::region) (or
/// the interface language when there is no region).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct FormatPreferences {
    /// ISO 3166 region (`AR`, `US`), for the defaults below.
    pub region: Option<String>,
    /// Whether times use a 24-hour clock.
    pub uses_24h: Option<bool>,
    /// First day of the week.
    pub first_day_of_week: Option<Weekday>,
    /// Decimal separator.
    pub decimal_separator: Option<String>,
    /// Digit group separator.
    pub group_separator: Option<String>,
    /// System of units.
    pub measurement: Option<MeasurementSystem>,
    /// Per-quantity unit choices, over [`measurement`](Self::measurement).
    pub units: UnitPreferences,
    /// Replace the narrow and regular no-break spaces CLDR puts in
    /// patterns (`10 %`, `3:00 PM`) with plain spaces, for fonts that
    /// lack those characters.
    pub plain_spaces: bool,
}

impl FormatPreferences {
    /// `self`, with every field `None` taken from `fallback`.
    #[must_use]
    pub fn or(self, fallback: &Self) -> Self {
        Self {
            region: self.region.or_else(|| fallback.region.clone()),
            uses_24h: self.uses_24h.or(fallback.uses_24h),
            first_day_of_week: self.first_day_of_week.or(fallback.first_day_of_week),
            decimal_separator: self
                .decimal_separator
                .or_else(|| fallback.decimal_separator.clone()),
            group_separator: self
                .group_separator
                .or_else(|| fallback.group_separator.clone()),
            measurement: self.measurement.or(fallback.measurement),
            units: self.units.or(fallback.units),
            plain_spaces: self.plain_spaces || fallback.plain_spaces,
        }
    }
}

/// How many fraction digits a number shows: at least `min`, at most
/// `max`, trailing zeros beyond `min` dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fraction {
    min: u8,
    max: u8,
}

impl Fraction {
    /// Whole numbers.
    pub const NONE: Self = Self { min: 0, max: 0 };

    /// Up to `max` digits, trailing zeros dropped.
    #[must_use]
    pub const fn up_to(max: u8) -> Self {
        Self { min: 0, max }
    }

    /// Exactly `digits` digits.
    #[must_use]
    pub const fn exactly(digits: u8) -> Self {
        Self {
            min: digits,
            max: digits,
        }
    }

    /// At least `min` and at most `max` digits (`max` is raised to
    /// `min`).
    #[must_use]
    pub const fn between(min: u8, max: u8) -> Self {
        Self {
            min,
            max: if max < min { min } else { max },
        }
    }

    /// The minimum.
    #[must_use]
    pub const fn min(self) -> u8 {
        self.min
    }

    /// The maximum.
    #[must_use]
    pub const fn max(self) -> u8 {
        self.max
    }
}

/// A CLDR plural category: which form of a word a number takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Plural {
    /// `zero`.
    Zero,
    /// `one`.
    One,
    /// `two`.
    Two,
    /// `few`.
    Few,
    /// `many`.
    Many,
    /// `other`.
    Other,
}

impl Plural {
    /// The CLDR keyword (`one`, `other`, …), as Fluent selectors spell it.
    #[must_use]
    pub const fn keyword(self) -> &'static str {
        match self {
            Self::Zero => "zero",
            Self::One => "one",
            Self::Two => "two",
            Self::Few => "few",
            Self::Many => "many",
            Self::Other => "other",
        }
    }
}

/// Formatting for one language and one set of regional preferences.
/// Cheap to clone.
#[derive(Clone)]
pub struct Formatter {
    inner: Arc<Inner>,
}

struct Inner {
    language: Language,
    preferences: FormatPreferences,
    data: &'static LocaleData,
    plurals: PluralRules,
    decimal: String,
    group: String,
    uses_24h: bool,
    first_day: Weekday,
    units: units::Resolved,
}

impl fmt::Debug for Formatter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Formatter")
            .field("language", &self.inner.language)
            .field("data", &self.inner.data.language)
            .field("decimal", &self.inner.decimal)
            .field("group", &self.inner.group)
            .field("uses_24h", &self.inner.uses_24h)
            .field("first_day", &self.inner.first_day)
            .field("units", &self.inner.units)
            .finish_non_exhaustive()
    }
}

impl Formatter {
    /// Formatting in `language` with `preferences`.
    ///
    /// Names and patterns come from the embedded CLDR tables of the
    /// language's primary subtag (English when it has none:
    /// [`Self::covers`]), in the regional variant CLDR has for English
    /// outside the United States (`en-001`) and Portuguese outside Brazil
    /// (`pt-PT`); the region is the preferences' or else the language
    /// tag's. Plural rules come from CLDR for every language.
    #[must_use]
    pub fn new(language: &Language, preferences: &FormatPreferences) -> Self {
        let region = preferences
            .region
            .as_deref()
            .or_else(|| language.region())
            .map(str::to_ascii_uppercase);
        let data = LocaleData::for_language(language.primary(), region.as_deref());
        let english: LanguageIdentifier = LanguageIdentifier::from_parts(
            unic_langid::subtags::Language::from_bytes(b"en")
                .expect("invariant: `en` is a language subtag"),
            None,
            None,
            &[],
        );
        let plurals = PluralRules::create(language.id().clone(), PluralRuleType::CARDINAL)
            .or_else(|_| PluralRules::create(english, PluralRuleType::CARDINAL))
            .expect("invariant: intl_pluralrules covers English");
        let uses_24h = preferences.uses_24h.unwrap_or_else(|| {
            region.as_deref().map_or_else(
                // No region: CLDR's bare `en` is the United States and
                // the only language here whose default clock is 12-hour.
                || language.primary() != "en",
                |region| !cldr::region_prefers_12h(region),
            )
        });
        let first_day = preferences.first_day_of_week.unwrap_or_else(|| {
            region
                .as_deref()
                .map_or(Weekday::Monday, cldr::first_day_for_region)
        });
        let units = units::Resolved::new(preferences, region.as_deref());
        Self {
            inner: Arc::new(Inner {
                language: language.clone(),
                data,
                plurals,
                decimal: preferences
                    .decimal_separator
                    .clone()
                    .unwrap_or_else(|| data.decimal.to_owned()),
                group: preferences
                    .group_separator
                    .clone()
                    .unwrap_or_else(|| data.group.to_owned()),
                uses_24h,
                first_day,
                units,
                preferences: preferences.clone(),
            }),
        }
    }

    /// Whether the embedded CLDR tables have names and patterns for
    /// `language` (English, Spanish, Portuguese, French, German and
    /// Italian); others format in English with their own separators and
    /// plural rules.
    #[must_use]
    pub fn covers(language: &Language) -> bool {
        LocaleData::covers(language.primary())
    }

    /// Primary subtags of the languages the CLDR tables cover.
    pub fn covered_languages() -> impl Iterator<Item = &'static str> {
        LocaleData::languages()
    }

    /// CLDR release of the embedded tables.
    #[must_use]
    pub const fn cldr_version() -> &'static str {
        cldr::CLDR_VERSION
    }

    /// The language formatted in.
    #[must_use]
    pub fn language(&self) -> &Language {
        &self.inner.language
    }

    /// The preferences this formatter was made with.
    #[must_use]
    pub fn preferences(&self) -> &FormatPreferences {
        &self.inner.preferences
    }

    /// The plural category of `value` shown with `fraction`.
    #[must_use]
    pub fn plural(&self, value: f64, fraction: Fraction) -> Plural {
        let (int, frac) = number::digits(value.abs(), fraction);
        self.plural_of_digits(&int, &frac)
    }

    fn plural_of_digits(&self, int: &str, frac: &str) -> Plural {
        let operands = if frac.is_empty() {
            int.to_owned()
        } else {
            format!("{int}.{frac}")
        };
        match self.inner.plurals.select(operands.as_str()) {
            Ok(intl_pluralrules::PluralCategory::ZERO) => Plural::Zero,
            Ok(intl_pluralrules::PluralCategory::ONE) => Plural::One,
            Ok(intl_pluralrules::PluralCategory::TWO) => Plural::Two,
            Ok(intl_pluralrules::PluralCategory::FEW) => Plural::Few,
            Ok(intl_pluralrules::PluralCategory::MANY) => Plural::Many,
            Ok(intl_pluralrules::PluralCategory::OTHER) | Err(_) => Plural::Other,
        }
    }

    /// `pattern` (a CLDR `{0}` pattern picked by plural category) for
    /// `value`, the number formatted with `fraction`.
    fn counted(&self, counted: cldr::Counted, value: f64, fraction: Fraction) -> String {
        let (int, frac) = number::digits(value.abs(), fraction);
        let plural = self.plural_of_digits(&int, &frac);
        let text = self.number(value, fraction);
        self.finish(cldr::fill(cldr::pick(counted, plural.keyword()), &text))
    }

    /// `text` with no-break spaces made plain when asked to.
    fn finish(&self, text: String) -> String {
        if self.inner.preferences.plain_spaces && text.contains(['\u{a0}', '\u{202f}']) {
            text.replace(['\u{a0}', '\u{202f}'], " ")
        } else {
            text
        }
    }
}

#[cfg(test)]
mod tests;
