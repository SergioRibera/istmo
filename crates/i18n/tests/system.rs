//! `I18n::follow_system` against a mock runtime publishing system info.
#![cfg(feature = "istmo")]

use std::sync::Arc;
use std::time::Duration;

use istmo_core::{Runtime, codec};
use istmo_i18n::{I18n, Language, Weekday};
use istmo_plugins::{
    CalendarSystem, Formats, LayoutDirection, Locale, MeasurementSystem, PreferredLanguages,
    SYSTEM_INFO_FORMATS_CHANNEL, SYSTEM_INFO_LANGUAGES_CHANNEL, SYSTEM_INFO_LOCALE_CHANNEL,
    SystemInfoClient, TemperatureUnit,
};

fn publish<T: codec::Encode>(rt: &Arc<Runtime>, channel: &str, value: &T) {
    rt.publish_early_latest(channel, codec::encode(value).unwrap());
}

fn lang(tag: &str) -> Language {
    tag.parse().unwrap()
}

fn formats(uses_24h: bool, decimal: &str) -> Formats {
    Formats {
        uses_24h,
        first_day_of_week: 7,
        measurement: MeasurementSystem::UsCustomary,
        temperature_unit: TemperatureUnit::Fahrenheit,
        currency_code: None,
        decimal_separator: decimal.into(),
        group_separator: String::new(),
        calendar: CalendarSystem::Gregorian,
    }
}

#[test]
fn follows_languages_locale_and_formats() {
    let init = Runtime::mock();
    let rt = init.runtime;
    publish(
        &rt,
        SYSTEM_INFO_LOCALE_CHANNEL,
        &Locale {
            bcp47: "es-US".into(),
            language: "es".into(),
            region: Some("US".into()),
            script: None,
            direction: LayoutDirection::Ltr,
        },
    );
    publish(&rt, SYSTEM_INFO_FORMATS_CHANNEL, &formats(false, ","));
    let client = SystemInfoClient::from_runtime(&rt).unwrap();

    let i18n = I18n::default();
    i18n.set_supported([lang("en"), lang("es")]);
    let changes = i18n.changes();
    let follower = i18n.follow_system(&client).unwrap();
    // No language list yet: the locale's language.
    assert_eq!(i18n.language(), lang("es"));
    let fmt = i18n.formatter();
    assert!(!fmt.uses_24h());
    assert_eq!(fmt.first_day_of_week(), Weekday::Sunday);
    assert_eq!(fmt.number(1.5, istmo_i18n::Fraction::up_to(1)), "1,5");
    assert_eq!(fmt.mass_label(fmt.mass_unit()), "lb");
    while changes.try_recv().is_some() {}

    publish(
        &rt,
        SYSTEM_INFO_LANGUAGES_CHANNEL,
        &PreferredLanguages {
            tags: vec!["fr-FR".into(), "en-GB".into()],
        },
    );
    let start = std::time::Instant::now();
    while i18n.language() != lang("en") {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "languages not followed"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(changes.recv() > 0);

    publish(&rt, SYSTEM_INFO_FORMATS_CHANNEL, &formats(true, "."));
    while !i18n.formatter().uses_24h() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "formats not followed"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    // Dropping joins the thread: later publishes are not applied.
    drop(follower);
    publish(&rt, SYSTEM_INFO_FORMATS_CHANNEL, &formats(false, "."));
    assert!(i18n.formatter().uses_24h());
}
