//! Quantities in SI, shown in the units the user measures in.

use super::{FormatPreferences, Formatter, Fraction, MeasurementSystem};
use crate::cldr::{self, Counted};

const KG_PER_POUND: f64 = 0.453_592_37;
const KM_PER_MILE: f64 = 1.609_344;
const CM_PER_INCH: f64 = 2.54;
const KJ_PER_KCAL: f64 = 4.184;

/// Regions whose food labels count energy in kilojoules.
const KILOJOULE_REGIONS: &[&str] = &["AU", "NZ"];

/// Unit for body and load weights.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MassUnit {
    /// Kilograms.
    Kilogram,
    /// Pounds (avoirdupois).
    Pound,
}

/// Unit for distances travelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DistanceUnit {
    /// Kilometres.
    Kilometer,
    /// Miles.
    Mile,
}

/// Unit for food and exercise energy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EnergyUnit {
    /// Kilocalories (the "Calories" of food labels).
    Kilocalorie,
    /// Kilojoules.
    Kilojoule,
}

/// Unit for body lengths (height, girths).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LengthUnit {
    /// Centimetres.
    Centimeter,
    /// Inches.
    Inch,
}

/// The unit for each quantity, when the user or the app chose one
/// over the [`MeasurementSystem`] default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct UnitPreferences {
    /// Weights.
    pub mass: Option<MassUnit>,
    /// Distances.
    pub distance: Option<DistanceUnit>,
    /// Energy.
    pub energy: Option<EnergyUnit>,
    /// Body lengths.
    pub length: Option<LengthUnit>,
}

impl UnitPreferences {
    /// `self`, with every field `None` taken from `fallback`.
    #[must_use]
    pub fn or(self, fallback: Self) -> Self {
        Self {
            mass: self.mass.or(fallback.mass),
            distance: self.distance.or(fallback.distance),
            energy: self.energy.or(fallback.energy),
            length: self.length.or(fallback.length),
        }
    }
}

/// The units a [`Formatter`] shows each quantity in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Resolved {
    mass: MassUnit,
    distance: DistanceUnit,
    energy: EnergyUnit,
    length: LengthUnit,
}

impl Resolved {
    pub(super) fn new(preferences: &FormatPreferences, region: Option<&str>) -> Self {
        let system = preferences.measurement.unwrap_or(match region {
            Some("US" | "LR" | "MM") => MeasurementSystem::UsCustomary,
            Some("GB") => MeasurementSystem::UkImperial,
            _ => MeasurementSystem::Metric,
        });
        let (mass, distance, length) = match system {
            MeasurementSystem::Metric => (
                MassUnit::Kilogram,
                DistanceUnit::Kilometer,
                LengthUnit::Centimeter,
            ),
            MeasurementSystem::UsCustomary => {
                (MassUnit::Pound, DistanceUnit::Mile, LengthUnit::Inch)
            }
            MeasurementSystem::UkImperial => (
                MassUnit::Kilogram,
                DistanceUnit::Mile,
                LengthUnit::Centimeter,
            ),
        };
        let energy = if region.is_some_and(|r| KILOJOULE_REGIONS.contains(&r)) {
            EnergyUnit::Kilojoule
        } else {
            EnergyUnit::Kilocalorie
        };
        let chosen = preferences.units;
        Self {
            mass: chosen.mass.unwrap_or(mass),
            distance: chosen.distance.unwrap_or(distance),
            energy: chosen.energy.unwrap_or(energy),
            length: chosen.length.unwrap_or(length),
        }
    }
}

/// A weight.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Default)]
pub struct Mass {
    kilograms: f64,
}

impl Mass {
    /// `kilograms` kg.
    #[must_use]
    pub const fn from_kilograms(kilograms: f64) -> Self {
        Self { kilograms }
    }

    /// `value` in `unit` (what the user typed).
    #[must_use]
    pub fn from_unit(value: f64, unit: MassUnit) -> Self {
        match unit {
            MassUnit::Kilogram => Self::from_kilograms(value),
            MassUnit::Pound => Self::from_kilograms(value * KG_PER_POUND),
        }
    }

    /// In kilograms.
    #[must_use]
    pub const fn kilograms(self) -> f64 {
        self.kilograms
    }

    /// In `unit`.
    #[must_use]
    pub fn in_unit(self, unit: MassUnit) -> f64 {
        match unit {
            MassUnit::Kilogram => self.kilograms,
            MassUnit::Pound => self.kilograms / KG_PER_POUND,
        }
    }
}

/// A distance travelled.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Default)]
pub struct Distance {
    meters: f64,
}

impl Distance {
    /// `meters` m.
    #[must_use]
    pub const fn from_meters(meters: f64) -> Self {
        Self { meters }
    }

    /// `value` in `unit`.
    #[must_use]
    pub fn from_unit(value: f64, unit: DistanceUnit) -> Self {
        match unit {
            DistanceUnit::Kilometer => Self::from_meters(value * 1000.0),
            DistanceUnit::Mile => Self::from_meters(value * KM_PER_MILE * 1000.0),
        }
    }

    /// In metres.
    #[must_use]
    pub const fn meters(self) -> f64 {
        self.meters
    }

    /// In `unit`.
    #[must_use]
    pub fn in_unit(self, unit: DistanceUnit) -> f64 {
        match unit {
            DistanceUnit::Kilometer => self.meters / 1000.0,
            DistanceUnit::Mile => self.meters / 1000.0 / KM_PER_MILE,
        }
    }
}

/// Food or exercise energy.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Default)]
pub struct Energy {
    kilocalories: f64,
}

impl Energy {
    /// `kilocalories` kcal.
    #[must_use]
    pub const fn from_kilocalories(kilocalories: f64) -> Self {
        Self { kilocalories }
    }

    /// `value` in `unit`.
    #[must_use]
    pub fn from_unit(value: f64, unit: EnergyUnit) -> Self {
        match unit {
            EnergyUnit::Kilocalorie => Self::from_kilocalories(value),
            EnergyUnit::Kilojoule => Self::from_kilocalories(value / KJ_PER_KCAL),
        }
    }

    /// In kilocalories.
    #[must_use]
    pub const fn kilocalories(self) -> f64 {
        self.kilocalories
    }

    /// In `unit`.
    #[must_use]
    pub fn in_unit(self, unit: EnergyUnit) -> f64 {
        match unit {
            EnergyUnit::Kilocalorie => self.kilocalories,
            EnergyUnit::Kilojoule => self.kilocalories * KJ_PER_KCAL,
        }
    }
}

/// A body length.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Default)]
pub struct Length {
    centimeters: f64,
}

impl Length {
    /// `centimeters` cm.
    #[must_use]
    pub const fn from_centimeters(centimeters: f64) -> Self {
        Self { centimeters }
    }

    /// `value` in `unit`.
    #[must_use]
    pub fn from_unit(value: f64, unit: LengthUnit) -> Self {
        match unit {
            LengthUnit::Centimeter => Self::from_centimeters(value),
            LengthUnit::Inch => Self::from_centimeters(value * CM_PER_INCH),
        }
    }

    /// In centimetres.
    #[must_use]
    pub const fn centimeters(self) -> f64 {
        self.centimeters
    }

    /// In `unit`.
    #[must_use]
    pub fn in_unit(self, unit: LengthUnit) -> f64 {
        match unit {
            LengthUnit::Centimeter => self.centimeters,
            LengthUnit::Inch => self.centimeters / CM_PER_INCH,
        }
    }
}

const fn mass_patterns(units: &cldr::Units, unit: MassUnit) -> Counted {
    match unit {
        MassUnit::Kilogram => units.kilogram,
        MassUnit::Pound => units.pound,
    }
}

const fn distance_patterns(units: &cldr::Units, unit: DistanceUnit) -> Counted {
    match unit {
        DistanceUnit::Kilometer => units.kilometer,
        DistanceUnit::Mile => units.mile,
    }
}

const fn energy_patterns(units: &cldr::Units, unit: EnergyUnit) -> Counted {
    match unit {
        EnergyUnit::Kilocalorie => units.kilocalorie,
        EnergyUnit::Kilojoule => units.kilojoule,
    }
}

const fn length_patterns(units: &cldr::Units, unit: LengthUnit) -> Counted {
    match unit {
        LengthUnit::Centimeter => units.centimeter,
        LengthUnit::Inch => units.inch,
    }
}

/// The unit's symbol alone: its `other` pattern without the number.
fn label(counted: Counted) -> String {
    cldr::pick(counted, "other")
        .replace("{0}", "")
        .trim_matches([' ', '\u{a0}', '\u{202f}'])
        .to_owned()
}

impl Formatter {
    /// The unit weights are shown in.
    #[must_use]
    pub fn mass_unit(&self) -> MassUnit {
        self.inner.units.mass
    }

    /// The unit distances are shown in.
    #[must_use]
    pub fn distance_unit(&self) -> DistanceUnit {
        self.inner.units.distance
    }

    /// The unit energy is shown in.
    #[must_use]
    pub fn energy_unit(&self) -> EnergyUnit {
        self.inner.units.energy
    }

    /// The unit body lengths are shown in.
    #[must_use]
    pub fn length_unit(&self) -> LengthUnit {
        self.inner.units.length
    }

    /// `mass` in the user's unit: `80.5 kg`, `177.5 lb`.
    #[must_use]
    pub fn mass(&self, mass: Mass, fraction: Fraction) -> String {
        self.mass_in(mass, self.mass_unit(), fraction)
    }

    /// `mass` in `unit`.
    #[must_use]
    pub fn mass_in(&self, mass: Mass, unit: MassUnit, fraction: Fraction) -> String {
        let patterns = mass_patterns(&self.inner.data.units, unit);
        self.counted(patterns, mass.in_unit(unit), fraction)
    }

    /// `distance` in the user's unit: `5.2 km`, `3.2 mi`.
    #[must_use]
    pub fn distance(&self, distance: Distance, fraction: Fraction) -> String {
        self.distance_in(distance, self.distance_unit(), fraction)
    }

    /// `distance` in `unit`.
    #[must_use]
    pub fn distance_in(
        &self,
        distance: Distance,
        unit: DistanceUnit,
        fraction: Fraction,
    ) -> String {
        let patterns = distance_patterns(&self.inner.data.units, unit);
        self.counted(patterns, distance.in_unit(unit), fraction)
    }

    /// `energy` in the user's unit: `250 kcal`, `1,046 kJ`.
    #[must_use]
    pub fn energy(&self, energy: Energy, fraction: Fraction) -> String {
        self.energy_in(energy, self.energy_unit(), fraction)
    }

    /// `energy` in `unit`.
    #[must_use]
    pub fn energy_in(&self, energy: Energy, unit: EnergyUnit, fraction: Fraction) -> String {
        let patterns = energy_patterns(&self.inner.data.units, unit);
        self.counted(patterns, energy.in_unit(unit), fraction)
    }

    /// `length` in the user's unit: `175 cm`, `68.9 in`.
    #[must_use]
    pub fn length(&self, length: Length, fraction: Fraction) -> String {
        self.length_in(length, self.length_unit(), fraction)
    }

    /// `length` in `unit`.
    #[must_use]
    pub fn length_in(&self, length: Length, unit: LengthUnit, fraction: Fraction) -> String {
        let patterns = length_patterns(&self.inner.data.units, unit);
        self.counted(patterns, length.in_unit(unit), fraction)
    }

    /// The symbol of a weight unit (`kg`, `lb`), for input fields.
    #[must_use]
    pub fn mass_label(&self, unit: MassUnit) -> String {
        label(mass_patterns(&self.inner.data.units, unit))
    }

    /// The symbol of a distance unit.
    #[must_use]
    pub fn distance_label(&self, unit: DistanceUnit) -> String {
        label(distance_patterns(&self.inner.data.units, unit))
    }

    /// The symbol of an energy unit.
    #[must_use]
    pub fn energy_label(&self, unit: EnergyUnit) -> String {
        label(energy_patterns(&self.inner.data.units, unit))
    }

    /// The symbol of a length unit.
    #[must_use]
    pub fn length_label(&self, unit: LengthUnit) -> String {
        label(length_patterns(&self.inner.data.units, unit))
    }
}
