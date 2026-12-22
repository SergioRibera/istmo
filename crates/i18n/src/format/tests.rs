use std::time::Duration;

use super::{
    DatePattern, DateStyle, DurationStyle, FormatPreferences, Formatter, Fraction,
    MeasurementSystem, MonthWidth, Plural, WeekdayWidth,
};
use crate::calendar::{Date, Time, Weekday};
use crate::format::{Distance, Energy, EnergyUnit, Length, Mass, MassUnit};

fn formatter(tag: &str) -> Formatter {
    Formatter::new(&tag.parse().unwrap(), &FormatPreferences::default())
}

fn with(tag: &str, edit: impl FnOnce(&mut FormatPreferences)) -> Formatter {
    let mut preferences = FormatPreferences::default();
    edit(&mut preferences);
    Formatter::new(&tag.parse().unwrap(), &preferences)
}

fn day() -> Date {
    Date::new(2026, 12, 22).unwrap()
}

#[test]
fn numbers_use_language_separators_and_grouping() {
    let en = formatter("en");
    assert_eq!(en.number(1_234_567.891, Fraction::up_to(2)), "1,234,567.89");
    assert_eq!(en.number(-0.004, Fraction::up_to(2)), "0");
    assert_eq!(en.number(-12.5, Fraction::exactly(2)), "-12.50");
    assert_eq!(en.integer(1000), "1,000");
    let es = formatter("es");
    // Spanish groups only from five digits (minimumGroupingDigits 2).
    assert_eq!(es.integer(1234), "1234");
    assert_eq!(es.number(12_345.5, Fraction::up_to(1)), "12.345,5");
    let fr = formatter("fr");
    assert_eq!(fr.integer(12_345), "12\u{202f}345");
    let plain = with("fr", |p| p.plain_spaces = true);
    assert_eq!(plain.integer(12_345), "12 345");
}

#[test]
fn system_separators_win() {
    let es = with("es", |p| {
        p.decimal_separator = Some(".".into());
        p.group_separator = Some(",".into());
    });
    assert_eq!(es.number(12_345.5, Fraction::up_to(1)), "12,345.5");
}

#[test]
fn percentages_follow_the_language_pattern() {
    assert_eq!(formatter("en").percent(0.256, Fraction::NONE), "26%");
    assert_eq!(formatter("es").percent(0.25, Fraction::NONE), "25\u{a0}%");
    assert_eq!(
        formatter("de").percent(0.125, Fraction::up_to(1)),
        "12,5\u{a0}%"
    );
}

#[test]
fn plurals_come_from_cldr() {
    let en = formatter("en");
    assert_eq!(en.plural(1.0, Fraction::NONE), Plural::One);
    assert_eq!(en.plural(1.0, Fraction::exactly(1)), Plural::Other);
    let fr = formatter("fr");
    assert_eq!(fr.plural(0.0, Fraction::NONE), Plural::One);
    let pl = formatter("pl");
    assert_eq!(pl.plural(3.0, Fraction::NONE), Plural::Few);
}

#[test]
fn dates_in_each_style() {
    let en = formatter("en");
    assert_eq!(en.date(day(), DateStyle::Short), "12/22/26");
    assert_eq!(en.date(day(), DateStyle::Medium), "Dec 22, 2026");
    assert_eq!(
        en.date(day(), DateStyle::Full),
        "Tuesday, December 22, 2026"
    );
    let es = formatter("es");
    assert_eq!(es.date(day(), DateStyle::Long), "22 de diciembre de 2026");
    assert_eq!(
        es.date_pattern(day(), DatePattern::WeekdayMonthDay),
        "mar, 22 dic"
    );
    let de = formatter("de");
    assert_eq!(de.date(day(), DateStyle::Medium), "22.12.2026");
    assert_eq!(de.date_pattern(day(), DatePattern::MonthDay), "22. Dez.");
    assert_eq!(
        formatter("en-GB").date(day(), DateStyle::Medium),
        "22 Dec 2026"
    );
    let british = with("en", |p| p.region = Some("GB".into()));
    assert_eq!(british.date(day(), DateStyle::Short), "22/12/2026");
    assert_eq!(
        formatter("pt-PT").date(day(), DateStyle::Medium),
        "22/12/2026"
    );
    let pt = formatter("pt");
    assert_eq!(
        pt.date_pattern(day(), DatePattern::YearMonth),
        "dezembro de 2026"
    );
}

#[test]
fn times_follow_the_clock() {
    let afternoon = Time::new(15, 7, 9).unwrap();
    assert_eq!(formatter("en").time(afternoon), "3:07\u{202f}PM");
    assert_eq!(formatter("en-GB").time(afternoon), "15:07");
    assert_eq!(formatter("es").time(afternoon), "15:07");
    assert_eq!(formatter("de").time_with_seconds(afternoon), "15:07:09");
    let twelve = with("es", |p| p.uses_24h = Some(false));
    assert_eq!(
        twelve.time(Time::new(0, 5, 0).unwrap()),
        "12:05\u{202f}a.\u{202f}m."
    );
    let plain = with("en", |p| p.plain_spaces = true);
    assert_eq!(plain.time(afternoon), "3:07 PM");
}

#[test]
fn weeks_and_names() {
    let en = formatter("en-US");
    assert_eq!(en.first_day_of_week(), Weekday::Sunday);
    assert_eq!(en.week()[1], Weekday::Monday);
    assert_eq!(formatter("es-ES").first_day_of_week(), Weekday::Monday);
    let custom = with("en", |p| p.first_day_of_week = Some(Weekday::Saturday));
    assert_eq!(custom.week()[0], Weekday::Saturday);
    let es = formatter("es");
    assert_eq!(
        es.weekday_name(Weekday::Monday, WeekdayWidth::Wide),
        "lunes"
    );
    assert_eq!(
        es.weekday_name(Weekday::Wednesday, WeekdayWidth::Narrow),
        "X"
    );
    assert_eq!(es.month_name(1, MonthWidth::Wide), Some("enero"));
    assert_eq!(es.month_name(13, MonthWidth::Wide), None);
    assert_eq!(
        formatter("ja").weekday_name(Weekday::Monday, WeekdayWidth::Abbreviated),
        "Mon"
    );
}

#[test]
fn relative_days() {
    let en = formatter("en");
    assert_eq!(en.relative_day(0), "today");
    assert_eq!(en.relative_day(-1), "yesterday");
    assert_eq!(en.relative_day(1), "tomorrow");
    assert_eq!(en.relative_day(3), "in 3 days");
    assert_eq!(en.relative_day(-1000), "1,000 days ago");
    let es = formatter("es");
    assert_eq!(es.relative_day(-2), "anteayer");
    assert_eq!(es.relative_day(-5), "hace 5 días");
    assert_eq!(
        es.relative_date(Date::new(2026, 12, 23).unwrap(), day()),
        "mañana"
    );
}

#[test]
fn durations_in_each_style() {
    let long = Duration::from_secs(3600 + 5 * 60 + 9);
    let short = Duration::from_secs(90);
    let en = formatter("en");
    assert_eq!(en.duration(long, DurationStyle::Short), "1 hr, 5 min");
    assert_eq!(en.duration(long, DurationStyle::Narrow), "1h 5m");
    assert_eq!(en.duration(short, DurationStyle::Narrow), "1m 30s");
    assert_eq!(en.duration(long, DurationStyle::Clock), "1:05:09");
    assert_eq!(en.duration(short, DurationStyle::Clock), "1:30");
    assert_eq!(en.duration(Duration::ZERO, DurationStyle::Short), "0 sec");
    assert_eq!(
        formatter("es").duration(long, DurationStyle::Short),
        "1 h y 5 min"
    );
    assert_eq!(
        formatter("de").duration(long, DurationStyle::Short),
        "1 Std., 5 Min."
    );
}

#[test]
fn units_follow_the_measurement_system() {
    let metric = formatter("es");
    assert_eq!(
        metric.mass(Mass::from_kilograms(80.25), Fraction::up_to(1)),
        "80,2 kg"
    );
    assert_eq!(
        metric.distance(Distance::from_meters(5200.0), Fraction::up_to(1)),
        "5,2 km"
    );
    assert_eq!(
        metric.length(Length::from_centimeters(175.0), Fraction::NONE),
        "175 cm"
    );
    assert_eq!(
        metric.energy(Energy::from_kilocalories(250.0), Fraction::NONE),
        "250 kcal"
    );
    let us = formatter("en-US");
    assert_eq!(us.mass_unit(), MassUnit::Pound);
    assert_eq!(
        us.mass(Mass::from_kilograms(100.0), Fraction::up_to(1)),
        "220.5 lb"
    );
    assert_eq!(
        us.distance(Distance::from_meters(1609.344), Fraction::up_to(1)),
        "1 mi"
    );
    assert_eq!(
        us.length(Length::from_centimeters(2.54), Fraction::NONE),
        "1 in"
    );
    let uk = with("en", |p| {
        p.measurement = Some(MeasurementSystem::UkImperial);
    });
    assert_eq!(uk.mass_unit(), MassUnit::Kilogram);
    assert_eq!(
        uk.distance(Distance::from_meters(1609.344), Fraction::NONE),
        "1 mi"
    );
    let au = formatter("en-AU");
    assert_eq!(au.energy_unit(), EnergyUnit::Kilojoule);
    assert_eq!(
        au.energy(Energy::from_kilocalories(250.0), Fraction::NONE),
        "1,046 kJ"
    );
    let chosen = with("en-US", |p| p.units.mass = Some(MassUnit::Kilogram));
    assert_eq!(
        chosen.mass(Mass::from_kilograms(80.0), Fraction::NONE),
        "80 kg"
    );
    assert_eq!(us.mass_label(MassUnit::Pound), "lb");
    assert_eq!(formatter("fr").mass_label(MassUnit::Kilogram), "kg");
    let round_trip = Mass::from_unit(220.462_262_185, MassUnit::Pound);
    assert!((round_trip.kilograms() - 100.0).abs() < 1e-9);
}
