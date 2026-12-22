//! Instants and quantities as integers of one SI-derived unit each.
//!
//! The platforms store doubles in assorted units (kilograms, kilocalories,
//! beats per minute, fractions or percents). The wire carries one integer
//! per quantity, in a unit fine enough for every health value: no float
//! rounding differs between Kotlin, Swift and Rust, and no field leaves its
//! unit implied. The conversion helpers name their unit.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use istmo_macros::message;

/// An instant, in milliseconds since the Unix epoch (UTC).
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Timestamp {
    /// Milliseconds since 1970-01-01T00:00:00Z; negative before it.
    pub unix_millis: i64,
}

impl Timestamp {
    /// The instant `unix_millis` milliseconds after the epoch.
    #[must_use]
    pub const fn from_unix_millis(unix_millis: i64) -> Self {
        Self { unix_millis }
    }

    /// The current time of the system clock.
    #[must_use]
    pub fn now() -> Self {
        Self::from(SystemTime::now())
    }

    /// This instant as a [`SystemTime`].
    #[must_use]
    pub fn to_system_time(self) -> SystemTime {
        let magnitude = Duration::from_millis(self.unix_millis.unsigned_abs());
        if self.unix_millis >= 0 {
            UNIX_EPOCH + magnitude
        } else {
            UNIX_EPOCH - magnitude
        }
    }
}

/// Saturates at the `i64` range (about 292 million years either side).
impl From<SystemTime> for Timestamp {
    fn from(time: SystemTime) -> Self {
        let millis = |d: Duration| i64::try_from(d.as_millis()).unwrap_or(i64::MAX);
        match time.duration_since(UNIX_EPOCH) {
            Ok(after) => Self::from_unix_millis(millis(after)),
            Err(before) => Self::from_unix_millis(millis(before.duration()).saturating_neg()),
        }
    }
}

/// A span of time, `start` included, `end` excluded.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Interval {
    /// First instant of the span.
    pub start: Timestamp,
    /// First instant after the span; never before `start`.
    pub end: Timestamp,
}

impl Interval {
    /// The span from `start` to `end`, or `None` when `end` is before
    /// `start`.
    #[must_use]
    pub const fn new(start: Timestamp, end: Timestamp) -> Option<Self> {
        if end.unix_millis < start.unix_millis {
            None
        } else {
            Some(Self { start, end })
        }
    }

    /// The span's length; zero for a malformed span.
    #[must_use]
    pub fn duration(self) -> Duration {
        let millis = self.end.unix_millis.saturating_sub(self.start.unix_millis);
        Duration::from_millis(u64::try_from(millis).unwrap_or(0))
    }

    /// Whether `end` is not before `start`.
    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.end.unix_millis >= self.start.unix_millis
    }
}

/// Round a non-negative value to an integer count, saturating; negative
/// and NaN inputs become zero.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "`as` saturates float to integer casts and maps NaN to zero"
)]
fn round_to_u64(value: f64) -> u64 {
    value.round() as u64
}

/// Exact for every count below 2^53, far beyond any health quantity.
#[expect(
    clippy::cast_precision_loss,
    reason = "health quantities stay far below 2^53"
)]
const fn to_f64(value: u64) -> f64 {
    value as f64
}

/// A mass, in grams.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Mass {
    /// Grams.
    pub grams: u64,
}

impl Mass {
    /// `grams` grams.
    #[must_use]
    pub const fn from_grams(grams: u64) -> Self {
        Self { grams }
    }

    /// `kilograms` rounded to the gram.
    #[must_use]
    pub fn from_kilograms(kilograms: f64) -> Self {
        Self::from_grams(round_to_u64(kilograms * 1_000.0))
    }

    /// The mass in kilograms.
    #[must_use]
    pub fn kilograms(self) -> f64 {
        to_f64(self.grams) / 1_000.0
    }
}

/// A length or distance, in millimetres.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Length {
    /// Millimetres.
    pub millimeters: u64,
}

impl Length {
    /// `millimeters` millimetres.
    #[must_use]
    pub const fn from_millimeters(millimeters: u64) -> Self {
        Self { millimeters }
    }

    /// `meters` rounded to the millimetre.
    #[must_use]
    pub fn from_meters(meters: f64) -> Self {
        Self::from_millimeters(round_to_u64(meters * 1_000.0))
    }

    /// The length in metres.
    #[must_use]
    pub fn meters(self) -> f64 {
        to_f64(self.millimeters) / 1_000.0
    }
}

/// Joules in one thermochemical kilocalorie, the "Calorie" of food labels
/// and both platforms' energy unit.
const JOULES_PER_KILOCALORIE: f64 = 4_184.0;

/// An amount of energy, in joules.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Energy {
    /// Joules.
    pub joules: u64,
}

impl Energy {
    /// `joules` joules.
    #[must_use]
    pub const fn from_joules(joules: u64) -> Self {
        Self { joules }
    }

    /// `kilocalories` (kcal, the food "Calorie") rounded to the joule.
    #[must_use]
    pub fn from_kilocalories(kilocalories: f64) -> Self {
        Self::from_joules(round_to_u64(kilocalories * JOULES_PER_KILOCALORIE))
    }

    /// The energy in kilocalories.
    #[must_use]
    pub fn kilocalories(self) -> f64 {
        to_f64(self.joules) / JOULES_PER_KILOCALORIE
    }
}

/// A heart rate, in beats per minute.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct HeartRate {
    /// Beats per minute. Health Connect accepts 1 to 300.
    pub beats_per_minute: u16,
}

impl HeartRate {
    /// `beats_per_minute` beats per minute.
    #[must_use]
    pub const fn from_beats_per_minute(beats_per_minute: u16) -> Self {
        Self { beats_per_minute }
    }
}

/// A share of a whole, in basis points: 10 000 is 100 %.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Proportion {
    /// Hundredths of a percent; at most 10 000.
    pub basis_points: u16,
}

impl Proportion {
    /// The whole.
    pub const WHOLE: Self = Self {
        basis_points: 10_000,
    };

    /// `basis_points` hundredths of a percent.
    #[must_use]
    pub const fn from_basis_points(basis_points: u16) -> Self {
        Self { basis_points }
    }

    /// `percent` rounded to the basis point and clamped to 0..=100 %.
    #[must_use]
    pub fn from_percent(percent: f64) -> Self {
        let points = round_to_u64(percent * 100.0).min(10_000);
        Self::from_basis_points(u16::try_from(points).unwrap_or(10_000))
    }

    /// The proportion in percent.
    #[must_use]
    pub fn percent(self) -> f64 {
        f64::from(self.basis_points) / 100.0
    }
}
