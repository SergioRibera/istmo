---
title: Localization
description: Fluent catalogs checked at build time, an interface language that follows the system, and CLDR formatting of numbers, dates, durations and units with istmo-i18n.
sidebar:
  order: 5
---

`istmo-i18n` is the localization layer for istmo apps. It is a plain
crate, not a plugin: nothing crosses the bus except the system info it
reads. It has three parts:

- **Messages** in [Fluent](https://projectfluent.org/) files, embedded
  at compile time and checked by the build script.
- **The interface language**, negotiated from the app's choice and the
  system's preferred languages, with a feed that tells the UI when to
  re-render.
- **Formatting** of numbers, percentages, dates, times, weekdays,
  relative days, durations and units, with CLDR names and patterns and
  the user's regional settings.

It knows nothing about UI toolkits: views read strings and a generation
counter.

## Catalogs

```toml
[dependencies]
istmo-i18n = "0.1.1-alpha.14"

[build-dependencies]
istmo-i18n = { version = "0.1.1-alpha.14", default-features = false }
```

Put one folder per language under `locales/`, with any number of `.ftl`
files in each:

```text
locales/
  en/app.ftl
  en/workouts.ftl
  es/app.ftl
  es/workouts.ftl
```

```ftl
# locales/en/workouts.ftl
sets-done = { $count ->
    [one] { $count } set done
   *[other] { $count } sets done
}
progress = { NUMBER($ratio, style: "percent") } of the goal
```

```rust
// build.rs
fn main() {
    istmo_i18n::build::emit();
}

// lib.rs
istmo_i18n::catalog!();

let title = istmo_i18n::t!("home-title");
let done = istmo_i18n::t!("sets-done", count = 3);
let goal = istmo_i18n::t!("progress", ratio = 0.75);
```

`build::emit` fails the build when a file does not parse, a message is
defined twice, a folder name is not a language tag, or a language:

- lacks a message of the reference language (`en` by default),
- has a message the reference language does not have, or
- reads other variables in a message than the reference language.

`build::emit_with(&Options::default().with_reference("es").with_dir("i18n"))`
changes the reference language and the folder. `CATALOG.check()` runs
the same checks on the embedded sources, for a test.

`t!` arguments that are numbers select plural forms and are shown with
the user's separators (`12.500 series` in Spanish); anything else is
shown through `Display`. `Arg::number_with(2.0, Fraction::exactly(1))`
fixes the fraction digits (`2.0` is not `one` in English). A missing
message falls back through the language chain, then the reference
language, then shows its id (and logs a warning).

Isolation marks (`U+2068`/`U+2069`) around placeables are off for
left-to-right languages, since canvas text engines draw them as stray
glyphs, and on for right-to-left ones.

## The interface language

`I18n::global()` is the instance `t!` reads. Tell it which languages the
app ships, then follow the system:

```rust
use istmo::plugins::SystemInfoClient;
use istmo_i18n::I18n;

let i18n = I18n::global();
i18n.set_supported(CATALOG.languages());
let follower = i18n.follow_system(&SystemInfoClient::acquire()?)?;
```

`follow_system` reads the retained preferred languages, locale and
formats at once, then follows their streams on a thread
(`istmo-i18n-system`) until the follower is dropped. On desktop the
values come from `SystemInfoPublisher`, which the app ticks; on Android
and iOS the runtime publishes them.

The fallback chain is the negotiation of, most preferred first:

1. the app's choice, `i18n.set_language(Some("es".parse()?))` (a
   language picker; `None` follows the system again),
2. the system's preferred languages (`PreferredLanguages`, or the
   `Locale` on runtimes without the list),

against the shipped languages, ending at the default language (English;
`I18n::new(default)` for another). `es-AR` takes `es`, `pt` takes `pt-BR`
when that is all there is.

Every change of the chain or of the regional preferences bumps
`i18n.generation()` and wakes `i18n.changes()` (`recv`, `recv_async`,
`try_recv`; wake-ups coalesce). Key the localized part of the UI on the
generation to remount it after a change:

```rust
let changes = i18n.changes();
std::thread::spawn(move || loop {
    let generation = changes.recv();
    ui.post(move |state| state.i18n_generation = generation);
});
```

Tests that render several languages at once use a local `I18n::new` and
`CATALOG.text_in(&i18n, id, &args)`, or `CATALOG.text_for(&language, id,
&args)`, instead of the global instance.

## Formatting

`i18n.formatter()` gives a `Formatter` for the interface language and
the merged regional preferences (the app's `set_format_overrides` over
the system's). `Formatter::new(&language, &preferences)` builds one
directly.

```rust
use std::time::Duration;
use istmo_i18n::format::{DatePattern, DateStyle, DurationStyle, Mass, WeekdayWidth};
use istmo_i18n::{Date, Fraction, Time};

let fmt = i18n.formatter();
fmt.number(12_345.678, Fraction::up_to(2));       // 12,345.68 / 12.345,68
fmt.percent(0.425, Fraction::NONE);               // 42% / 42 %
fmt.date(day, DateStyle::Medium);                 // Dec 22, 2026 / 22 dic 2026
fmt.date_pattern(day, DatePattern::WeekdayMonthDay); // Tue, Dec 22 / mar, 22 dic
fmt.time(Time::new(18, 30, 0)?);                  // 6:30 PM / 18:30
fmt.week();                                       // the seven days from the first one
fmt.weekday_name(day.weekday(), WeekdayWidth::Short);
fmt.relative_day(-1);                             // yesterday / ayer
fmt.duration(Duration::from_secs(4_215), DurationStyle::Short); // 1 hr, 10 min
fmt.duration(Duration::from_secs(95), DurationStyle::Clock);    // 1:35
fmt.mass(Mass::from_kilograms(82.5), Fraction::up_to(1));       // 181.9 lb / 82,5 kg
```

| What | From the language (CLDR) | From the regional settings |
|---|---|---|
| Numbers | separators and grouping rules when the system gives none | decimal and group separators |
| Percentages | pattern (`#,##0 %`) | separators |
| Dates | month and weekday names, patterns | the region picks `en-001` (`22 Dec 2026`) or `pt-PT` |
| Times | `h:mm a` / `H:mm` patterns, AM/PM | 12 or 24-hour clock |
| Weeks | weekday names | first day of the week |
| Relative days | `yesterday`, `anteayer`, `in {0} days` | — |
| Durations | unit names and list pattern | — |
| Units | `{0} kg`, `{0} lb` | unit system |

Units are typed and stored in SI: `Mass`, `Distance`, `Energy`
(kilocalories) and `Length`, each with `from_unit`/`in_unit` for what
the user types. The shown unit follows the measurement system: metric
is kg, km, cm; US customary is lb, mi, in; the UK is kg, mi, cm.
Energy is kcal, except kJ in Australia and New Zealand.
`FormatPreferences::units` overrides any of them (a unit picker), and
`mass_label(unit)` gives the bare symbol for an input field.

Where the regional settings say nothing, CLDR's defaults for the region
apply (`weekData` for the first day, `timeData` for the clock).
`plain_spaces` replaces the no-break spaces CLDR puts in patterns
(`3:00 PM`, `25 %`) with plain ones, for fonts without those characters.

The CLDR tables are a small embedded subset (CLDR 49): English
(with `en-001`), Spanish, Portuguese (with `pt-PT`), French, German and
Italian, a few tens of kilobytes. Other languages get English names and patterns,
their own plural rules, and the system's separators.
`crates/i18n/tools/fetch-cldr.sh` regenerates the tables; a new
language is one entry there and one in `tools/cldr.py`.
