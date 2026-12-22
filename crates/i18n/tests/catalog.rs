//! Lookups through the fallback chain, `t!` argument kinds and the
//! catalog checks, on catalogs embedded like `catalog!` does.

use istmo_i18n::format::{FormatPreferences, Mass};
use istmo_i18n::{Arg, Catalog, Embedded, Fraction, I18n, Language, t};

const EMBEDDED: Embedded = (
    "en",
    &[
        ("en", &[("app.ftl", include_str!("locales/en/app.ftl"))]),
        ("es", &[("app.ftl", include_str!("locales/es/app.ftl"))]),
    ],
);

// What `istmo_i18n::catalog!()` declares, from the build script's list.
static CATALOG: Catalog = Catalog::new(EMBEDDED);

fn lang(tag: &str) -> Language {
    tag.parse().unwrap()
}

#[test]
fn embedded_catalogs_pass_the_checks() {
    assert!(CATALOG.check().is_clean(), "{}", CATALOG.check());
    assert_eq!(CATALOG.languages(), [lang("en"), lang("es")]);
    assert_eq!(CATALOG.reference(), lang("en"));
}

#[test]
fn lookups_follow_the_chain_with_plurals_and_numbers() {
    let i18n = I18n::default();
    i18n.set_supported(CATALOG.languages());
    i18n.set_system_languages([lang("es-AR")]);
    assert_eq!(i18n.language(), lang("es"));
    assert_eq!(
        CATALOG.text_in(&i18n, "home-title", &[]),
        "Te damos la bienvenida a Myos"
    );
    assert_eq!(
        CATALOG.text_in(&i18n, "sets-done", &[("count", Arg::from(1_i64))]),
        "1 serie hecha"
    );
    assert_eq!(
        CATALOG.text_in(&i18n, "sets-done", &[("count", Arg::number(12_500.0))]),
        "12.500 series hechas"
    );
    assert_eq!(
        CATALOG.text_in(&i18n, "progress", &[("ratio", Arg::number(0.75))]),
        "75\u{a0}% del objetivo"
    );
    let weight = i18n
        .formatter()
        .mass(Mass::from_kilograms(82.5), Fraction::up_to(1));
    assert_eq!(
        CATALOG.text_in(&i18n, "lifted", &[("weight", Arg::text(weight))]),
        "Hoy levantaste 82,5 kg"
    );
    // A Spanish user whose system writes numbers the English way.
    let mut regional = FormatPreferences::default();
    regional.decimal_separator = Some(".".into());
    regional.group_separator = Some(",".into());
    i18n.set_system_formats(regional);
    assert_eq!(
        CATALOG.text_in(&i18n, "sets-done", &[("count", Arg::number(12_500.0))]),
        "12,500 series hechas"
    );
    i18n.set_language(Some(lang("en")));
    assert_eq!(CATALOG.text_in(&i18n, "home-title", &[]), "Welcome to Myos");
    assert_eq!(CATALOG.text_in(&i18n, "missing-id", &[]), "missing-id");
    assert_eq!(
        CATALOG.text_for(&lang("es"), "only-english", &[]),
        "Solo en inglés"
    );
    assert_eq!(
        CATALOG.text_for(&lang("ja"), "home-title", &[]),
        "Welcome to Myos"
    );
}

// The only test touching the process-wide instance `t!` reads.
#[test]
fn t_macro_reads_the_global_instance() {
    let global = I18n::global();
    global.set_supported(CATALOG.languages());
    global.set_language(Some(lang("es")));
    assert_eq!(t!("home-title"), "Te damos la bienvenida a Myos");
    assert_eq!(t!("sets-done", count = 2_u32), "2 series hechas");
    assert_eq!(t!("sets-done", count = 1.5_f64), "1,5 series hechas");
    let name = String::from("Ana");
    assert_eq!(t!("lifted", weight = name), "Hoy levantaste Ana");
    assert_eq!(
        t!(
            "lifted",
            weight = Arg::number_with(2.0, Fraction::exactly(1))
        ),
        "Hoy levantaste 2,0"
    );
    global.set_language(None);
}

#[test]
fn checks_report_out_of_step_catalogs() {
    let broken: Embedded = (
        "en",
        &[
            ("en", &[("a.ftl", "a = A { $x }\nb = B\n")]),
            ("es", &[("a.ftl", "a = A { $y }\nc = C\n")]),
        ],
    );
    let report = Catalog::new(broken).check();
    let text = report.to_string();
    assert_eq!(report.problems.len(), 3, "{text}");
    assert!(text.contains("es: `b` is missing"), "{text}");
    assert!(
        text.contains("es: `c` is not in the reference language"),
        "{text}"
    );
    assert!(text.contains("es: `a` reads"), "{text}");
}
