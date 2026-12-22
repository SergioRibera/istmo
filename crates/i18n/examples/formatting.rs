//! Prints the same values formatted for a few languages and regions.
//!
//! `cargo run -p istmo-i18n --example formatting`

use std::time::Duration;

use istmo_i18n::format::{
    DatePattern, DateStyle, Distance, DurationStyle, Energy, Mass, WeekdayWidth,
};
use istmo_i18n::{Date, FormatPreferences, Formatter, Fraction, I18n, Language, Time};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let date = Date::new(2026, 12, 22)?;
    let time = Time::new(18, 30, 0)?;
    for tag in [
        "en-US", "en-GB", "es-AR", "pt-BR", "fr-FR", "de-DE", "it-IT",
    ] {
        let language: Language = tag.parse()?;
        let fmt = Formatter::new(&language, &FormatPreferences::default());
        let week: Vec<_> = fmt
            .week()
            .iter()
            .map(|day| fmt.weekday_name(*day, WeekdayWidth::Short))
            .collect();
        println!("{tag}");
        println!("  number    {}", fmt.number(12_345.678, Fraction::up_to(2)));
        println!("  percent   {}", fmt.percent(0.425, Fraction::NONE));
        println!("  date      {}", fmt.date(date, DateStyle::Medium));
        println!("  full      {}", fmt.date(date, DateStyle::Full));
        println!(
            "  short     {}",
            fmt.date_pattern(date, DatePattern::WeekdayMonthDay)
        );
        println!("  time      {}", fmt.time(time));
        println!("  week      {}", week.join(" "));
        println!(
            "  relative  {} / {}",
            fmt.relative_day(-1),
            fmt.relative_day(4)
        );
        println!(
            "  duration  {} / {}",
            fmt.duration(Duration::from_secs(4_215), DurationStyle::Short),
            fmt.duration(Duration::from_secs(4_215), DurationStyle::Clock)
        );
        println!(
            "  weight    {}",
            fmt.mass(Mass::from_kilograms(82.5), Fraction::up_to(1))
        );
        println!(
            "  distance  {}",
            fmt.distance(Distance::from_meters(5_000.0), Fraction::up_to(1))
        );
        println!(
            "  energy    {}",
            fmt.energy(Energy::from_kilocalories(320.0), Fraction::NONE)
        );
    }

    // The app ships English and Spanish; the system asks for Catalan,
    // then Argentine Spanish: the interface is Spanish, English behind.
    let i18n = I18n::default();
    i18n.set_supported(["en".parse()?, "es".parse()?]);
    i18n.set_system_languages(["ca".parse()?, "es-AR".parse()?]);
    println!("chain {:?}", i18n.fallback_chain());
    Ok(())
}
