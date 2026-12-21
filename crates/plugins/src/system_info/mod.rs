//! System info — locale, time zone, formatting preferences and the
//! device wall clock.
//!
//! Three latest-value early-event streams back the surface so late
//! subscribers see the current value on attach:
//!
//! - [`SYSTEM_INFO_LOCALE_CHANNEL`] — [`Locale`] (BCP-47 + layout
//!   direction).
//! - [`SYSTEM_INFO_TIMEZONE_CHANNEL`] — [`TimeZone`] (IANA id + offset
//!   + DST).
//! - [`SYSTEM_INFO_FORMATS_CHANNEL`] — [`Formats`] (24h, first day of
//!   week, measurement, currency, separators, calendar).
//! - [`SYSTEM_INFO_LANGUAGES_CHANNEL`] — [`PreferredLanguages`], the
//!   languages the person wants interfaces in, most preferred first. It
//!   is not [`Locale`]: on macOS, iOS and Windows the formatting region
//!   and the interface languages are separate settings, and every
//!   platform keeps a list to fall back through. Android publishes the
//!   app's `Configuration.locales` (the per-app language of Android 13+
//!   when one is set), Apple `Locale.preferredLanguages`, Windows
//!   `GetUserPreferredUILanguages`, Linux `LANGUAGE` then `LC_ALL`,
//!   `LC_MESSAGES` and `LANG`.
//!
//! The runtime observers push updates when the user changes OS settings
//! (`ACTION_LOCALE_CHANGED` / `ACTION_TIMEZONE_CHANGED` /
//! `ACTION_TIME_CHANGED` on Android,
//! `NSLocale.currentLocaleDidChangeNotification` /
//! `NSSystemTimeZoneDidChange` on Apple). Desktop targets (Linux /
//! macOS / Windows) expose [`SystemInfoPublisher`], a pure-Rust sampler
//! the app drives from its event loop. Other targets have no publisher.
//!
//! `now_utc_millis` and `uptime_millis` read the OS clocks in Rust on
//! every call; every other value needs a publisher.

use std::sync::Arc;
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
use std::time::{SystemTime, UNIX_EPOCH};

use istmo_core::{IstmoError, Plugin, Runtime};
use istmo_macros::message;

use crate::early::{EarlyStream, LatestClient, LatestValue};

pub mod tables;
mod uptime;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub mod publisher;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use publisher::SystemInfoPublisher;

/// Plugin id of the system info streams.
pub const SYSTEM_INFO_PLUGIN_ID: &str = "istmo.system_info";
/// Early-event channel of [`Locale`].
pub const SYSTEM_INFO_LOCALE_CHANNEL: &str = "istmo.system_info.locale";
/// Early-event channel of [`TimeZone`].
pub const SYSTEM_INFO_TIMEZONE_CHANNEL: &str = "istmo.system_info.timezone";
/// Early-event channel of [`Formats`].
pub const SYSTEM_INFO_FORMATS_CHANNEL: &str = "istmo.system_info.formats";
/// Early-event channel of [`PreferredLanguages`].
pub const SYSTEM_INFO_LANGUAGES_CHANNEL: &str = "istmo.system_info.languages";

/// The user's language and region.
#[message(wincode = "::wincode")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Locale {
    /// Canonical BCP-47 tag, e.g. `es-AR`, `zh-Hans-CN`.
    pub bcp47: String,
    /// Primary language subtag, lower-cased: `es`, `zh`.
    pub language: String,
    /// ISO 3166-1 alpha-2 or UN M.49 region, upper-cased: `AR`.
    pub region: Option<String>,
    /// ISO 15924 script, Title-cased: `Latn`, `Hans`.
    pub script: Option<String>,
    pub direction: LayoutDirection,
}

/// The languages the person wants interfaces in, most preferred first.
#[message(wincode = "::wincode")]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct PreferredLanguages {
    /// BCP-47 tags as the platform reports them (`es-AR`, `en`,
    /// `zh-Hans-CN`); never empty once published.
    pub tags: Vec<String>,
}

impl PreferredLanguages {
    /// The first tag whose primary language subtag `accept` takes, and
    /// that subtag: what an app with a fixed set of translations shows.
    ///
    /// ```
    /// # use istmo_plugins::PreferredLanguages;
    /// let langs = PreferredLanguages { tags: vec!["fr-CA".into(), "es-AR".into()] };
    /// assert_eq!(langs.first_of(|lang| matches!(lang, "en" | "es")), Some("es"));
    /// ```
    #[must_use]
    pub fn first_of(&self, mut accept: impl FnMut(&str) -> bool) -> Option<&str> {
        self.tags.iter().find_map(|tag| {
            let primary = tag.split(['-', '_']).next().unwrap_or_default();
            accept(primary).then_some(primary)
        })
    }
}

#[message(wincode = "::wincode")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LayoutDirection {
    #[default]
    Ltr,
    Rtl,
}

#[message(wincode = "::wincode")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TimeZone {
    /// IANA id, e.g. `America/Argentina/Buenos_Aires`. Platforms that
    /// only expose a Windows id must map to IANA before publishing
    /// (ICU `ucal_getDefaultTimeZone` on Windows 10+ returns IANA).
    pub id: String,
    /// Current UTC offset in seconds. Negative west of UTC.
    pub offset_seconds: i32,
    /// Whether the current offset already reflects DST.
    pub is_dst: bool,
    /// Short abbreviation (`ART`, `PDT`). Best-effort — fall back to
    /// the IANA id when the platform cannot provide one.
    pub abbreviation: String,
}

#[message(wincode = "::wincode")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Formats {
    pub uses_24h: bool,
    /// ISO weekday where Monday = 1, Sunday = 7.
    pub first_day_of_week: u8,
    pub measurement: MeasurementSystem,
    pub temperature_unit: TemperatureUnit,
    /// ISO 4217, when derivable. `None` for unknown regions.
    pub currency_code: Option<String>,
    pub decimal_separator: String,
    pub group_separator: String,
    pub calendar: CalendarSystem,
}

#[message(wincode = "::wincode")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MeasurementSystem {
    #[default]
    Metric,
    UsCustomary,
    UkImperial,
}

#[message(wincode = "::wincode")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TemperatureUnit {
    #[default]
    Celsius,
    Fahrenheit,
}

#[message(wincode = "::wincode")]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum CalendarSystem {
    #[default]
    Gregorian,
    Buddhist,
    Japanese,
    Islamic,
    Hebrew,
    Persian,
    /// Any other CLDR calendar identifier reported by the platform.
    Other(String),
}

impl LatestValue for Locale {
    const PLUGIN_ID: &'static str = SYSTEM_INFO_PLUGIN_ID;
    const CHANNEL: &'static str = SYSTEM_INFO_LOCALE_CHANNEL;
}

impl LatestValue for TimeZone {
    const PLUGIN_ID: &'static str = SYSTEM_INFO_PLUGIN_ID;
    const CHANNEL: &'static str = SYSTEM_INFO_TIMEZONE_CHANNEL;
}

impl LatestValue for Formats {
    const PLUGIN_ID: &'static str = SYSTEM_INFO_PLUGIN_ID;
    const CHANNEL: &'static str = SYSTEM_INFO_FORMATS_CHANNEL;
}

impl LatestValue for PreferredLanguages {
    const PLUGIN_ID: &'static str = SYSTEM_INFO_PLUGIN_ID;
    const CHANNEL: &'static str = SYSTEM_INFO_LANGUAGES_CHANNEL;
}

/// Locales as they are published.
pub type LocaleStream = EarlyStream<Locale>;

/// Time zones as they are published.
pub type TimeZoneStream = EarlyStream<TimeZone>;

/// Formatting preferences as they are published.
pub type FormatsStream = EarlyStream<Formats>;

/// Preferred languages as they are published.
pub type LanguagesStream = EarlyStream<PreferredLanguages>;

/// Reader for the locale, time zone and formats the platform publishes,
/// plus the wall clock and uptime.
#[derive(Debug, Clone)]
pub struct SystemInfoClient {
    locale: LatestClient<Locale>,
    timezone: LatestClient<TimeZone>,
    formats: LatestClient<Formats>,
    languages: LatestClient<PreferredLanguages>,
}

impl Plugin for SystemInfoClient {
    const PLUGIN_ID: &'static str = SYSTEM_INFO_PLUGIN_ID;
}

impl SystemInfoClient {
    /// Client bound to the process-wide runtime.
    ///
    /// # Errors
    ///
    /// Fails when no global runtime is installed or the plugin was not
    /// declared.
    pub fn acquire() -> Result<Self, IstmoError> {
        Self::from_runtime(&Runtime::global()?)
    }

    /// Client bound to `rt`.
    ///
    /// # Errors
    ///
    /// [`IstmoError::PluginNotDeclared`] when enforcement is on and the
    /// plugin was not declared.
    pub fn from_runtime(rt: &Arc<Runtime>) -> Result<Self, IstmoError> {
        Ok(Self {
            locale: LatestClient::from_runtime(rt)?,
            timezone: LatestClient::from_runtime(rt)?,
            formats: LatestClient::from_runtime(rt)?,
            languages: LatestClient::from_runtime(rt)?,
        })
    }

    /// The retained locale, `None` before the first publish.
    ///
    /// # Errors
    ///
    /// [`IstmoError::Codec`] when the retained payload does not decode.
    pub fn current_locale(&self) -> Result<Option<Locale>, IstmoError> {
        self.locale.current()
    }

    /// The retained time zone, `None` before the first publish.
    ///
    /// # Errors
    ///
    /// [`IstmoError::Codec`] when the retained payload does not decode.
    pub fn current_timezone(&self) -> Result<Option<TimeZone>, IstmoError> {
        self.timezone.current()
    }

    /// The retained formats, `None` before the first publish.
    ///
    /// # Errors
    ///
    /// [`IstmoError::Codec`] when the retained payload does not decode.
    pub fn current_formats(&self) -> Result<Option<Formats>, IstmoError> {
        self.formats.current()
    }

    /// Subscribe to locale changes, starting with the retained value.
    #[must_use]
    pub fn locale_stream(&self) -> LocaleStream {
        self.locale.stream()
    }

    /// Subscribe to time zone changes, starting with the retained value.
    #[must_use]
    pub fn timezone_stream(&self) -> TimeZoneStream {
        self.timezone.stream()
    }

    /// Subscribe to formats changes, starting with the retained value.
    #[must_use]
    pub fn formats_stream(&self) -> FormatsStream {
        self.formats.stream()
    }

    /// The retained preferred languages, `None` before the first publish
    /// (and on runtimes whose native side predates the stream: fall back
    /// to [`current_locale`](Self::current_locale) there).
    ///
    /// # Errors
    ///
    /// [`IstmoError::Codec`] when the retained payload does not decode.
    pub fn current_languages(&self) -> Result<Option<PreferredLanguages>, IstmoError> {
        self.languages.current()
    }

    /// Subscribe to changes of the preferred languages, starting with the
    /// retained value.
    #[must_use]
    pub fn languages_stream(&self) -> LanguagesStream {
        self.languages.stream()
    }

    /// Unix-epoch milliseconds. Pure Rust, no FFI.
    #[must_use]
    pub fn now_utc_millis(&self) -> i64 {
        // The browser has no system clock behind `SystemTime` (it panics).
        #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
        {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "`Date.now()` is a whole number of milliseconds within i64"
            )]
            let now = js_sys::Date::now() as i64;
            now
        }
        #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
        {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        }
    }

    /// Milliseconds since the device booted, read from the OS clock on
    /// every call. `None` on targets without a reader (anything but
    /// Linux, Android, Apple and Windows) or when the clock read fails.
    #[must_use]
    pub fn uptime_millis(&self) -> Option<u64> {
        uptime::uptime_millis()
    }
}
