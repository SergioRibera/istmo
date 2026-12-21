//! Pure-Rust desktop sampler for [`super::SystemInfoClient`].
//!
//! Call [`SystemInfoPublisher::install`] once at startup and tick from
//! an event loop (or on OS change notifications). Linux reads env +
//! `/etc/localtime`; macOS calls Foundation via `objc2`
//! (`NSLocale.preferredLanguages` for the interface languages); Windows
//! uses `GetUserDefaultLocaleName` + `GetDynamicTimeZoneInformation` +
//! `GetLocaleInfoEx` + `GetUserPreferredUILanguages` via `windows-sys`.
//!
//! Values are coarse by design — accurate wall-clock offset / DST on
//! Linux requires a tz database crate (`chrono-tz`, `time-tz`); this
//! sampler reports the IANA id and leaves offset at `0, is_dst =
//! false` so downstream can resolve precisely with the tz library of
//! its choice. Windows reports IANA-shaped `TimeZoneKeyName` which
//! may be a Windows id — downstream can map via CLDR
//! `windowsZones.xml`.

use std::sync::Arc;

use istmo_core::{IstmoError, Runtime};

use super::{Formats, Locale, PreferredLanguages, TimeZone};
use crate::early::LatestPublisher;

/// Publishes the host's locale, time zone and formats.
#[derive(Debug)]
pub struct SystemInfoPublisher {
    locale: LatestPublisher<Locale>,
    timezone: LatestPublisher<TimeZone>,
    formats: LatestPublisher<Formats>,
    languages: LatestPublisher<PreferredLanguages>,
}

impl SystemInfoPublisher {
    /// Publisher bound to `runtime`.
    ///
    /// # Errors
    ///
    /// [`IstmoError::PluginNotDeclared`] when enforcement is on and the
    /// plugin was not declared.
    pub fn install(runtime: &Arc<Runtime>) -> Result<Self, IstmoError> {
        Ok(Self {
            locale: LatestPublisher::install(runtime)?,
            timezone: LatestPublisher::install(runtime)?,
            formats: LatestPublisher::install(runtime)?,
            languages: LatestPublisher::install(runtime)?,
        })
    }

    /// Sample the host and publish what changed. Safe to call every
    /// frame: each value publishes only on change.
    pub fn tick(&mut self) {
        if let Some(sample) = sample() {
            self.locale.publish_if_changed(sample.locale);
            self.timezone.publish_if_changed(sample.timezone);
            self.formats.publish_if_changed(sample.formats);
            self.languages.publish_if_changed(sample.languages);
        }
    }
}

#[derive(Debug)]
struct Sample {
    locale: Locale,
    timezone: TimeZone,
    formats: Formats,
    languages: PreferredLanguages,
}

/// `tags` with duplicates dropped (first kept), or the sampled locale's
/// tag when the platform listed none.
fn languages(tags: impl IntoIterator<Item = String>, locale: &Locale) -> PreferredLanguages {
    let mut out: Vec<String> = Vec::new();
    for tag in tags {
        if !tag.is_empty() && !out.contains(&tag) {
            out.push(tag);
        }
    }
    if out.is_empty() {
        out.push(locale.bcp47.clone());
    }
    PreferredLanguages { tags: out }
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "only the Apple sampler can fail; the signature is shared"
)]
fn sample() -> Option<Sample> {
    #[cfg(target_os = "linux")]
    {
        Some(linux::sample())
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        apple::sample()
    }
    #[cfg(target_os = "windows")]
    {
        Some(windows::sample())
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "ios",
        target_os = "windows"
    )))]
    {
        // WASM / BSDs: no pure-Rust path yet. Wire a native bridge
        // (same pattern as Android / iOS plugin backends) and publish
        // directly via `Runtime::publish_early_latest`.
        None
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::fs;

    use super::super::{
        CalendarSystem, Formats, Locale, TimeZone,
        tables::{
            canonicalize_tag, currency_for_region, direction_from_language, measurement_for_region,
            parse_bcp47, temperature_for_region,
        },
    };
    use super::Sample;

    pub(super) fn sample() -> Sample {
        let raw_locale = read_env_locale();
        let (language, script, region) = parse_bcp47(&raw_locale);
        let direction = direction_from_language(&language);
        let bcp47 = canonicalize_tag(&language, script.as_deref(), region.as_deref());

        let locale = Locale {
            bcp47,
            language: language.clone(),
            region: region.clone(),
            script,
            direction,
        };

        let timezone = TimeZone {
            id: read_timezone_id().unwrap_or_else(|| "UTC".into()),
            offset_seconds: 0,
            is_dst: false,
            abbreviation: String::new(),
        };

        let (decimal_separator, group_separator) = separators_for(&language);
        let formats = Formats {
            uses_24h: uses_24h_for(&language, region.as_deref()),
            first_day_of_week: first_day_of_week_for(region.as_deref()),
            measurement: measurement_for_region(region.as_deref()),
            temperature_unit: temperature_for_region(region.as_deref()),
            currency_code: currency_for_region(region.as_deref()).map(str::to_owned),
            decimal_separator,
            group_separator,
            calendar: CalendarSystem::Gregorian,
        };

        let languages = super::languages(read_env_languages(), &locale);
        Sample {
            locale,
            timezone,
            formats,
            languages,
        }
    }

    /// gettext's order: `LANGUAGE` (a colon list) unless the locale is
    /// `C`/`POSIX`, then the locale of messages itself.
    fn read_env_languages() -> Vec<String> {
        let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .find_map(|key| std::env::var(key).ok().filter(|v| !v.is_empty()));
        let posix = locale
            .as_deref()
            .is_some_and(|l| l == "C" || l == "POSIX" || l.starts_with("C."));
        let mut tags = Vec::new();
        if !posix && let Ok(list) = std::env::var("LANGUAGE") {
            tags.extend(list.split(':').filter(|t| !t.is_empty()).map(to_tag));
        }
        if let Some(locale) = locale.filter(|_| !posix) {
            tags.push(to_tag(&locale));
        }
        tags
    }

    fn to_tag(posix: &str) -> String {
        let (language, script, region) = parse_bcp47(posix);
        canonicalize_tag(&language, script.as_deref(), region.as_deref())
    }

    fn read_env_locale() -> String {
        for key in ["LC_ALL", "LC_MESSAGES", "LANG", "LANGUAGE"] {
            if let Ok(v) = std::env::var(key) {
                let head = v.split(':').next().unwrap_or(&v);
                if !head.is_empty() && head != "C" && head != "POSIX" {
                    return head.to_string();
                }
            }
        }
        "en-US".to_string()
    }

    const ZONEINFO_MARKER: &str = "zoneinfo/";

    fn read_timezone_id() -> Option<String> {
        if let Ok(tz) = std::env::var("TZ")
            && !tz.is_empty()
        {
            return Some(tz.trim_start_matches(':').to_string());
        }
        let link = fs::read_link("/etc/localtime").ok()?;
        let s = link.to_str()?;
        s.find(ZONEINFO_MARKER)
            .map(|i| s[i + ZONEINFO_MARKER.len()..].to_string())
    }

    /// Heuristic — most Latin / Germanic / Slavic locales default to
    /// 24h; US-English + a few derivatives default to 12h.
    fn uses_24h_for(language: &str, region: Option<&str>) -> bool {
        !matches!(
            (language, region),
            ("en", Some("US" | "AU" | "CA" | "NZ" | "PH")) | ("es", Some("MX" | "US"))
        )
    }

    /// ISO weekday: Monday = 1, Sunday = 7. Most of Europe + ISO 8601
    /// uses Monday; US / Canada / most Latin America / parts of Asia
    /// use Sunday; Middle East uses Saturday.
    fn first_day_of_week_for(region: Option<&str>) -> u8 {
        match region {
            Some(
                "US" | "CA" | "MX" | "BR" | "AR" | "CL" | "CO" | "PE" | "VE" | "JP" | "KR" | "CN"
                | "TW" | "HK" | "IL" | "ZA" | "PH" | "TH",
            ) => 7,
            Some(
                "AF" | "BH" | "DZ" | "EG" | "IQ" | "JO" | "KW" | "LY" | "OM" | "QA" | "SA" | "SD"
                | "SY" | "YE",
            ) => 6,
            _ => 1,
        }
    }

    fn separators_for(language: &str) -> (String, String) {
        match language {
            "en" | "zh" | "ja" | "ko" | "th" => (".".into(), ",".into()),
            _ => (",".into(), ".".into()),
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
#[allow(unsafe_code)]
mod apple {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};

    use super::super::{
        CalendarSystem, Formats, Locale, MeasurementSystem, TimeZone,
        tables::{
            canonicalize_tag, currency_for_region, direction_from_language, measurement_for_region,
            parse_bcp47, temperature_for_region,
        },
    };
    use super::Sample;

    /// Runs inside its own pool: every `NSString` read below is
    /// autoreleased, and a tick driven from a plain thread (no run loop
    /// draining a pool) would otherwise leak them one batch per tick.
    pub(super) fn sample() -> Option<Sample> {
        objc2::rc::autoreleasepool(|_| sample_in_pool())
    }

    fn sample_in_pool() -> Option<Sample> {
        // SAFETY: `NSLocale`, `NSTimeZone`, `NSCalendar` singletons
        // returned by `autoupdating*` are retained by Foundation for
        // the process lifetime. Every message send is null-checked;
        // NSString → Rust `String` goes through `UTF8String` whose
        // buffer is valid until the next autorelease pool drains —
        // we copy into an owned `String` immediately.
        let locale_obj = unsafe { autoupdating_locale() }?;
        let bcp47 = unsafe { locale_identifier(locale_obj) }?;
        let (language, script, region) = parse_bcp47(&bcp47);
        let canonical = canonicalize_tag(&language, script.as_deref(), region.as_deref());
        let direction = direction_from_language(&language);

        let uses_metric: bool = unsafe { msg_send![locale_obj, usesMetricSystem] };
        let measurement = if uses_metric {
            MeasurementSystem::Metric
        } else {
            measurement_for_region(region.as_deref())
        };

        let decimal_separator =
            unsafe { decimal_separator(locale_obj) }.unwrap_or_else(|| ".".into());
        let group_separator =
            unsafe { grouping_separator(locale_obj) }.unwrap_or_else(|| ",".into());
        let currency = unsafe { currency_code(locale_obj) }
            .or_else(|| currency_for_region(region.as_deref()).map(str::to_owned));

        let tz_obj = unsafe { local_time_zone() }?;
        let tz_id = unsafe { tz_name(tz_obj) }.unwrap_or_else(|| "UTC".into());
        let offset_seconds: isize = unsafe { msg_send![tz_obj, secondsFromGMT] };
        let is_dst: bool = unsafe { msg_send![tz_obj, isDaylightSavingTime] };
        let abbreviation = unsafe { tz_abbreviation(tz_obj) }.unwrap_or_default();

        let (first_day_of_week, calendar_system) =
            unsafe { autoupdating_calendar() }.map_or((1, CalendarSystem::Gregorian), |c| {
                let fw: isize = unsafe { msg_send![c, firstWeekday] };
                let id = unsafe { calendar_identifier(c) }.unwrap_or_else(|| "gregorian".into());
                (apple_weekday_to_iso(fw), calendar_from_id(&id))
            });

        let locale = Locale {
            bcp47: canonical,
            language: language.clone(),
            region: region.clone(),
            script,
            direction,
        };

        let timezone = TimeZone {
            id: tz_id,
            offset_seconds: i32::try_from(offset_seconds).unwrap_or(0),
            is_dst,
            abbreviation,
        };

        let formats = Formats {
            uses_24h: !locale_has_am_pm(&language, region.as_deref()),
            first_day_of_week,
            measurement,
            temperature_unit: temperature_for_region(region.as_deref()),
            currency_code: currency,
            decimal_separator,
            group_separator,
            calendar: calendar_system,
        };

        let preferred = unsafe { preferred_languages() };
        let languages = super::languages(preferred, &locale);
        Some(Sample {
            locale,
            timezone,
            formats,
            languages,
        })
    }

    /// `NSLocale.preferredLanguages`: the interface languages of System
    /// Settings, most preferred first.
    unsafe fn preferred_languages() -> Vec<String> {
        let Some(cls) = AnyClass::get(c"NSLocale") else {
            return Vec::new();
        };
        let array: *mut AnyObject = unsafe { msg_send![cls, preferredLanguages] };
        if array.is_null() {
            return Vec::new();
        }
        let count: usize = unsafe { msg_send![array, count] };
        (0..count)
            .filter_map(|i| {
                let item: *mut AnyObject = unsafe { msg_send![array, objectAtIndex: i] };
                unsafe { ns_string_to_rust(item) }
            })
            .collect()
    }

    unsafe fn autoupdating_locale() -> Option<*mut AnyObject> {
        let cls = AnyClass::get(c"NSLocale")?;
        let obj: *mut AnyObject = unsafe { msg_send![cls, autoupdatingCurrentLocale] };
        (!obj.is_null()).then_some(obj)
    }

    unsafe fn local_time_zone() -> Option<*mut AnyObject> {
        let cls = AnyClass::get(c"NSTimeZone")?;
        let obj: *mut AnyObject = unsafe { msg_send![cls, localTimeZone] };
        (!obj.is_null()).then_some(obj)
    }

    unsafe fn autoupdating_calendar() -> Option<*mut AnyObject> {
        let cls = AnyClass::get(c"NSCalendar")?;
        let obj: *mut AnyObject = unsafe { msg_send![cls, autoupdatingCurrentCalendar] };
        (!obj.is_null()).then_some(obj)
    }

    unsafe fn locale_identifier(obj: *mut AnyObject) -> Option<String> {
        let ns: *mut AnyObject = unsafe { msg_send![obj, localeIdentifier] };
        unsafe { ns_string_to_rust(ns) }
    }

    unsafe fn decimal_separator(obj: *mut AnyObject) -> Option<String> {
        let ns: *mut AnyObject = unsafe { msg_send![obj, decimalSeparator] };
        unsafe { ns_string_to_rust(ns) }
    }

    unsafe fn grouping_separator(obj: *mut AnyObject) -> Option<String> {
        let ns: *mut AnyObject = unsafe { msg_send![obj, groupingSeparator] };
        unsafe { ns_string_to_rust(ns) }
    }

    unsafe fn currency_code(obj: *mut AnyObject) -> Option<String> {
        let ns: *mut AnyObject = unsafe { msg_send![obj, currencyCode] };
        unsafe { ns_string_to_rust(ns) }
    }

    unsafe fn tz_name(obj: *mut AnyObject) -> Option<String> {
        let ns: *mut AnyObject = unsafe { msg_send![obj, name] };
        unsafe { ns_string_to_rust(ns) }
    }

    unsafe fn tz_abbreviation(obj: *mut AnyObject) -> Option<String> {
        let ns: *mut AnyObject = unsafe { msg_send![obj, abbreviation] };
        unsafe { ns_string_to_rust(ns) }
    }

    unsafe fn calendar_identifier(obj: *mut AnyObject) -> Option<String> {
        let ns: *mut AnyObject = unsafe { msg_send![obj, calendarIdentifier] };
        unsafe { ns_string_to_rust(ns) }
    }

    unsafe fn ns_string_to_rust(ns: *mut AnyObject) -> Option<String> {
        if ns.is_null() {
            return None;
        }
        let bytes: *const std::ffi::c_char = unsafe { msg_send![ns, UTF8String] };
        if bytes.is_null() {
            return None;
        }
        let c_str = unsafe { std::ffi::CStr::from_ptr(bytes) };
        c_str.to_str().ok().map(ToOwned::to_owned)
    }

    /// Apple weekday: 1 = Sunday … 7 = Saturday. ISO: 1 = Monday … 7 =
    /// Sunday.
    fn apple_weekday_to_iso(apple: isize) -> u8 {
        match apple {
            1 => 7,
            n if (2..=7).contains(&n) => u8::try_from(n - 1).unwrap_or(1),
            _ => 1,
        }
    }

    fn calendar_from_id(id: &str) -> CalendarSystem {
        match id {
            "gregorian" => CalendarSystem::Gregorian,
            "buddhist" => CalendarSystem::Buddhist,
            "japanese" => CalendarSystem::Japanese,
            "islamic" | "islamic-civil" | "islamic-umalqura" | "islamic-tbla" | "islamic-rgsa" => {
                CalendarSystem::Islamic
            }
            "hebrew" => CalendarSystem::Hebrew,
            "persian" => CalendarSystem::Persian,
            other => CalendarSystem::Other(other.to_owned()),
        }
    }

    fn locale_has_am_pm(language: &str, region: Option<&str>) -> bool {
        matches!(
            (language, region),
            ("en", Some("US" | "AU" | "CA" | "NZ" | "PH")) | ("es", Some("MX" | "US"))
        )
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
mod windows {
    use windows_sys::Win32::Globalization::{
        GetLocaleInfoEx, GetUserDefaultLocaleName, GetUserPreferredUILanguages,
        LOCALE_IFIRSTDAYOFWEEK, LOCALE_SDECIMAL, LOCALE_SINTLSYMBOL, LOCALE_STHOUSAND,
        LOCALE_STIMEFORMAT, MUI_LANGUAGE_NAME,
    };
    use windows_sys::Win32::System::SystemServices::LOCALE_NAME_MAX_LENGTH;
    use windows_sys::Win32::System::Time::{
        DYNAMIC_TIME_ZONE_INFORMATION, GetDynamicTimeZoneInformation,
    };

    use super::super::{
        CalendarSystem, Formats, Locale, TimeZone,
        tables::{
            canonicalize_tag, currency_for_region, direction_from_language, measurement_for_region,
            parse_bcp47, temperature_for_region,
        },
    };
    use super::Sample;

    pub(super) fn sample() -> Sample {
        let bcp47 = user_default_locale().unwrap_or_else(|| "en-US".to_owned());
        let (language, script, region) = parse_bcp47(&bcp47);
        let canonical = canonicalize_tag(&language, script.as_deref(), region.as_deref());
        let direction = direction_from_language(&language);

        let (tz_id, offset_seconds, is_dst, abbreviation) = timezone_info();
        let timezone = TimeZone {
            id: tz_id,
            offset_seconds,
            is_dst,
            abbreviation,
        };

        let decimal_separator =
            locale_string(&bcp47, LOCALE_SDECIMAL).unwrap_or_else(|| ".".into());
        let group_separator = locale_string(&bcp47, LOCALE_STHOUSAND).unwrap_or_else(|| ",".into());
        let currency_code = locale_string(&bcp47, LOCALE_SINTLSYMBOL)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| currency_for_region(region.as_deref()).map(str::to_owned));
        let uses_24h = locale_string(&bcp47, LOCALE_STIMEFORMAT)
            .is_some_and(|fmt| fmt.contains('H') && !fmt.contains('h'));
        // Windows `LOCALE_IFIRSTDAYOFWEEK` returns 0 = Monday … 6 =
        // Sunday; ISO target is 1 = Monday … 7 = Sunday, so the
        // mapping is a direct `+ 1`.
        let first_day_of_week = locale_integer(&bcp47, LOCALE_IFIRSTDAYOFWEEK)
            .and_then(|v| u8::try_from(v + 1).ok())
            .filter(|v| (1..=7).contains(v))
            .unwrap_or(1);

        let formats = Formats {
            uses_24h,
            first_day_of_week,
            measurement: measurement_for_region(region.as_deref()),
            temperature_unit: temperature_for_region(region.as_deref()),
            currency_code,
            decimal_separator,
            group_separator,
            calendar: CalendarSystem::Gregorian,
        };

        let locale = Locale {
            bcp47: canonical,
            language,
            region,
            script,
            direction,
        };

        let languages = super::languages(preferred_ui_languages(), &locale);
        Sample {
            locale,
            timezone,
            formats,
            languages,
        }
    }

    /// `GetUserPreferredUILanguages`: the display languages of Settings,
    /// most preferred first, as a double-NUL-terminated list of names.
    fn preferred_ui_languages() -> Vec<String> {
        let mut count = 0u32;
        let mut len = 0u32;
        // SAFETY: a null buffer with a zero length asks for the length in
        // UTF-16 units, written to `len`.
        let sized = unsafe {
            GetUserPreferredUILanguages(
                MUI_LANGUAGE_NAME,
                &raw mut count,
                std::ptr::null_mut(),
                &raw mut len,
            )
        };
        if sized == 0 || len == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u16; usize::try_from(len).unwrap_or(0)];
        // SAFETY: `buf` holds the `len` units the first call asked for.
        let filled = unsafe {
            GetUserPreferredUILanguages(
                MUI_LANGUAGE_NAME,
                &raw mut count,
                buf.as_mut_ptr(),
                &raw mut len,
            )
        };
        if filled == 0 {
            return Vec::new();
        }
        buf.split(|&unit| unit == 0)
            .filter(|name| !name.is_empty())
            .filter_map(wide_to_string)
            .collect()
    }

    /// Length the Win32 call returned, minus the NUL terminator; `None`
    /// for the `<= 0` failure values.
    fn written_chars(written: i32) -> Option<usize> {
        usize::try_from(written)
            .ok()
            .filter(|&n| n > 0)
            .map(|n| n - 1)
    }

    fn user_default_locale() -> Option<String> {
        let mut buf = [0u16; LOCALE_NAME_MAX_LENGTH as usize];
        let len = i32::try_from(buf.len()).ok()?;
        // SAFETY: Win32 call writes up to `len` wide chars into `buf`
        // or returns 0 on failure.
        let written = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), len) };
        wide_to_string(buf.get(..written_chars(written)?)?)
    }

    fn locale_string(locale: &str, lctype: u32) -> Option<String> {
        let wide_locale = to_wide_z(locale);
        // SAFETY: First call with cchData = 0 asks for the required buffer
        // size. Second call fills a correctly-sized buffer.
        let needed =
            unsafe { GetLocaleInfoEx(wide_locale.as_ptr(), lctype, std::ptr::null_mut(), 0) };
        let mut buf = vec![0u16; written_chars(needed)? + 1];
        // SAFETY: `buf` holds `needed` wide chars, the size the first
        // call asked for.
        let written =
            unsafe { GetLocaleInfoEx(wide_locale.as_ptr(), lctype, buf.as_mut_ptr(), needed) };
        wide_to_string(buf.get(..written_chars(written)?)?)
    }

    fn locale_integer(locale: &str, lctype: u32) -> Option<i32> {
        const LOCALE_RETURN_NUMBER: u32 = 0x2000_0000;
        let wide_locale = to_wide_z(locale);
        let mut value: i32 = 0;
        // SAFETY: With LOCALE_RETURN_NUMBER OR'd into LCType, GetLocaleInfoEx
        // writes a single i32 into the provided buffer (cast as *mut u16).
        let written = unsafe {
            GetLocaleInfoEx(
                wide_locale.as_ptr(),
                lctype | LOCALE_RETURN_NUMBER,
                (&raw mut value).cast::<u16>(),
                // An i32 is two UTF-16 units.
                2,
            )
        };
        if written <= 0 {
            return None;
        }
        Some(value)
    }

    fn timezone_info() -> (String, i32, bool, String) {
        let mut info: DYNAMIC_TIME_ZONE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: Writes DYNAMIC_TIME_ZONE_INFORMATION fields; return
        // value is TIME_ZONE_ID_UNKNOWN=0 (no DST info; `Bias` alone
        // valid), TIME_ZONE_ID_STANDARD=1, or TIME_ZONE_ID_DAYLIGHT=2.
        let kind = unsafe { GetDynamicTimeZoneInformation(&raw mut info) };
        let is_dst = kind == 2;
        // When `kind == 0` DST bias fields are not meaningful — use
        // `Bias` alone. Standard = Bias + StandardBias; Daylight =
        // Bias + DaylightBias.
        let bias_minutes = match kind {
            0 => info.Bias,
            2 => info.Bias + info.DaylightBias,
            _ => info.Bias + info.StandardBias,
        };
        let offset_seconds = -bias_minutes * 60;
        let id = wide_to_string(&info.TimeZoneKeyName).unwrap_or_else(|| "UTC".into());
        let abbreviation = if is_dst {
            wide_to_string(&info.DaylightName).unwrap_or_default()
        } else {
            wide_to_string(&info.StandardName).unwrap_or_default()
        };
        (id, offset_seconds, is_dst, abbreviation)
    }

    fn to_wide_z(s: &str) -> Vec<u16> {
        let mut v: Vec<u16> = s.encode_utf16().collect();
        v.push(0);
        v
    }

    fn wide_to_string(wide: &[u16]) -> Option<String> {
        let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
        let slice = &wide[..end];
        if slice.is_empty() {
            return None;
        }
        String::from_utf16(slice).ok()
    }
}
