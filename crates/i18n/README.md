# istmo-i18n

Localization for [istmo](https://github.com/SergioRibera/istmo) apps,
framework-agnostic:

- **Fluent catalogs** under `locales/<language>/*.ftl`, embedded at
  compile time. The build script refuses files that do not parse,
  duplicate messages, and languages that miss messages of the reference
  language, add messages it lacks or read other variables in one.
- **Interface language** negotiated from the app's choice and the
  system's preferred languages (istmo `SystemInfoClient`, feature
  `istmo`) against the languages the app ships, with a change feed and a
  generation counter to remount views on.
- **Formatting** with CLDR names and patterns and the user's regional
  settings: numbers, percentages, dates, times, weekdays and the first
  day of the week, relative days, durations, and units (kg/lb, km/mi,
  kcal/kJ, cm/in).

```toml
[dependencies]
istmo-i18n = "0.1.1-alpha.14"

[build-dependencies]
istmo-i18n = { version = "0.1.1-alpha.14", default-features = false }
```

```rust
// build.rs
fn main() {
    istmo_i18n::build::emit();
}

// lib.rs
istmo_i18n::catalog!();

fn greet(system: &istmo::plugins::SystemInfoClient) -> std::io::Result<String> {
    let i18n = istmo_i18n::I18n::global();
    i18n.set_supported(CATALOG.languages());
    let _follower = i18n.follow_system(system)?;
    Ok(istmo_i18n::t!("sets-done", count = 3))
}
```

The embedded CLDR subset covers English (and `en-001`), Spanish,
Portuguese (and `pt-PT`), French, German and Italian; other languages
format with English names and patterns, their own plural rules and the
system's separators. `tools/fetch-cldr.sh` regenerates it.

Guide: <https://sergioribera.rs/istmo/advanced/localization/>.

CLDR data: Unicode License v3. Code: MIT OR Apache-2.0.
