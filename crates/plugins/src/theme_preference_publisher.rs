//! Pure-Rust desktop sampler for
//! [`ThemePreferenceClient`](super::theme_preference::ThemePreferenceClient).
//!
//! Covers the user's light/dark preference on Linux (XDG desktop portal,
//! then `gsettings`), macOS (`defaults read`) and Windows (Registry
//! `AppsUseLightTheme`), and the text size on Linux (the portal's or
//! `gsettings`' `org.gnome.desktop.interface text-scaling-factor`, which
//! GNOME's Large Text and most portal backends set) and Windows (the
//! Accessibility `TextScaleFactor`, 100 to 225 percent). macOS has no
//! system text size for `AppKit` applications, so its scale stays `1.0`.
//! Accessibility flags and accent-colour pickers vary wildly across
//! desktop DEs; they stay at their defaults.

use std::sync::Arc;
use std::time::{Duration, Instant};

use istmo_core::{IstmoError, Runtime};

use super::theme_preference::{ColorScheme, ThemePreference};
use crate::early::LatestPublisher;

/// Shortest time between two samples.
///
/// Linux samples with a D-Bus round trip and may run `gsettings`, macOS
/// runs `defaults`, far too costly for a per-frame tick; a user toggling
/// dark mode tolerates a two-second lag.
pub const MIN_SAMPLE_INTERVAL: Duration = Duration::from_secs(2);

/// Publishes the host's light/dark preference.
///
/// [`tick`](Self::tick) may be called every frame: it samples at most
/// once per [`MIN_SAMPLE_INTERVAL`] and publishes only on change.
#[derive(Debug)]
pub struct ThemePreferencePublisher {
    publisher: LatestPublisher<ThemePreference>,
    sampled_at: Option<Instant>,
}

impl ThemePreferencePublisher {
    /// Publisher bound to `runtime`.
    ///
    /// # Errors
    ///
    /// [`IstmoError::PluginNotDeclared`] when enforcement is on and the
    /// plugin was not declared.
    pub fn install(runtime: &Arc<Runtime>) -> Result<Self, IstmoError> {
        Ok(Self {
            publisher: LatestPublisher::install(runtime)?,
            sampled_at: None,
        })
    }

    /// Sample the host unless the last sample is younger than
    /// [`MIN_SAMPLE_INTERVAL`], and publish if the preference changed.
    pub fn tick(&mut self) {
        let now = Instant::now();
        if let Some(at) = self.sampled_at
            && now.duration_since(at) < MIN_SAMPLE_INTERVAL
        {
            return;
        }
        self.sampled_at = Some(now);
        self.publisher.publish_if_changed(sample());
    }
}

fn sample() -> ThemePreference {
    ThemePreference {
        color_scheme: color_scheme(),
        accent_color: None,
        high_contrast: false,
        font_scale: font_scale(),
        reduce_motion: false,
        reduce_transparency: false,
        bold_text: false,
        invert_colors: false,
        screen_reader_active: false,
    }
}

/// Text scales outside this range are refused as misreadings.
#[cfg(any(target_os = "linux", target_os = "windows"))]
const FONT_SCALE_RANGE: std::ops::RangeInclusive<f32> = 0.5..=4.0;

/// A text scale as read from the host, `1.0` when it is not a usable
/// number.
#[cfg(any(target_os = "linux", target_os = "windows"))]
fn clamp_font_scale(scale: f64) -> f32 {
    #[allow(clippy::cast_possible_truncation, reason = "scales are small")]
    let scale = scale as f32;
    if scale.is_finite() && FONT_SCALE_RANGE.contains(&scale) {
        scale
    } else {
        1.0
    }
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
fn font_scale() -> f32 {
    #[cfg(target_os = "linux")]
    {
        linux::font_scale()
    }
    #[cfg(target_os = "windows")]
    {
        windows::font_scale()
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
const fn font_scale() -> f32 {
    1.0
}

fn color_scheme() -> ColorScheme {
    #[cfg(target_os = "linux")]
    {
        linux::color_scheme()
    }
    #[cfg(target_os = "macos")]
    {
        macos::color_scheme()
    }
    #[cfg(target_os = "windows")]
    {
        windows::color_scheme()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        ColorScheme::Auto
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::process::Command;
    use std::sync::Mutex;
    use std::time::Duration;

    use istmo_bus::{Bus, error_name, wait};
    use istmo_core::sync::lock;
    use zbus::connection::Builder;
    use zbus::{OwnedVariant, Variant};

    use super::ColorScheme;

    const PORTAL: &str = "org.freedesktop.portal.Desktop";
    const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
    const SETTINGS: &str = "org.freedesktop.portal.Settings";
    const APPEARANCE: &str = "org.freedesktop.appearance";
    const COLOR_SCHEME: &str = "color-scheme";
    const INTERFACE: &str = "org.gnome.desktop.interface";
    const TEXT_SCALING: &str = "text-scaling-factor";
    const UNKNOWN_METHOD: &str = "org.freedesktop.DBus.Error.UnknownMethod";

    /// A hung portal must not stall the sampler past its next tick.
    const PORTAL_TIMEOUT: Duration = Duration::from_millis(500);

    /// The session bus, opened on the first sample and kept: connecting
    /// is the expensive part of a sample.
    static BUS: Mutex<Option<Bus>> = Mutex::new(None);

    pub(super) fn color_scheme() -> ColorScheme {
        // The portal answers on any desktop running xdg-desktop-portal
        // (niri, KDE, wlroots, GNOME); gsettings only knows GNOME schemas.
        match portal_color_scheme() {
            Ok(Some(scheme)) => return scheme,
            Ok(None) => {}
            Err(err) => {
                tracing::debug!(target: "istmo.theme_preference", %err, "portal unavailable, reading gsettings");
                // A dropped bus is reopened on the next sample.
                lock(&BUS).take();
            }
        }
        gsettings_color_scheme()
    }

    /// GNOME's text scaling factor, through the portal (sandboxes,
    /// non-GNOME desktops whose portal backend reads the same key) and
    /// then `gsettings`; `1.0` when neither knows it.
    pub(super) fn font_scale() -> f32 {
        match portal_read(INTERFACE, TEXT_SCALING) {
            Ok(value) => {
                if let Some(scale) = scale_from_portal_value(&value) {
                    return super::clamp_font_scale(scale);
                }
            }
            Err(err) => {
                tracing::debug!(target: "istmo.theme_preference", %err, "portal has no text scale, reading gsettings");
            }
        }
        read_gsettings(INTERFACE, TEXT_SCALING)
            .and_then(|value| scale_from_gsettings(&value))
            .map_or(1.0, super::clamp_font_scale)
    }

    /// `text-scaling-factor` as the portal returns it, through any number
    /// of variant wrappers.
    pub(super) fn scale_from_portal_value(value: &Variant<'_>) -> Option<f64> {
        match value {
            Variant::F64(scale) => Some(*scale),
            Variant::Variant(inner) => scale_from_portal_value(inner),
            _ => None,
        }
    }

    /// `gsettings get` prints a double (`1.25`).
    pub(super) fn scale_from_gsettings(value: &str) -> Option<f64> {
        value.trim().parse().ok()
    }

    fn portal_color_scheme() -> zbus::Result<Option<ColorScheme>> {
        let value = portal_read(APPEARANCE, COLOR_SCHEME)?;
        Ok(scheme_from_portal_value(&value))
    }

    fn portal_read(namespace: &str, key: &str) -> zbus::Result<OwnedVariant> {
        let bus = {
            let mut bus = lock(&BUS);
            if let Some(bus) = bus.as_ref() {
                bus.clone()
            } else {
                let opened = Bus::open(
                    "istmo-theme-bus",
                    Builder::session().method_timeout(PORTAL_TIMEOUT).build(),
                )?;
                *bus = Some(opened.clone());
                opened
            }
        };
        let read = |method: &str| -> zbus::Result<OwnedVariant> {
            wait(bus.call_method(
                Some(PORTAL),
                PORTAL_PATH,
                Some(SETTINGS),
                method,
                &(namespace, key),
            ))?
            .body()
            .deserialize()
        };
        // `ReadOne` arrived with version 2 of the Settings portal; older
        // portals only have the deprecated `Read`, which wraps the value
        // in one more variant.
        let value = match read("ReadOne") {
            Err(err) if error_name(&err).is_some_and(|name| name == UNKNOWN_METHOD) => {
                read("Read")?
            }
            other => other?,
        };
        Ok(value)
    }

    /// `color-scheme` as the portal returns it, through any number of
    /// variant wrappers.
    pub(super) fn scheme_from_portal_value(value: &Variant<'_>) -> Option<ColorScheme> {
        match value {
            Variant::U32(code) => scheme_from_portal_code(*code),
            Variant::Variant(inner) => scheme_from_portal_value(inner),
            _ => None,
        }
    }

    /// `None` for "no preference" (0) and unknown codes, so the caller
    /// falls back to gsettings.
    pub(super) const fn scheme_from_portal_code(code: u32) -> Option<ColorScheme> {
        match code {
            1 => Some(ColorScheme::Dark),
            2 => Some(ColorScheme::Light),
            _ => None,
        }
    }

    fn gsettings_color_scheme() -> ColorScheme {
        // GNOME 42+ exposes `color-scheme` directly; earlier versions key
        // off the `gtk-theme` name suffix.
        if let Some(value) = read_gsettings("org.gnome.desktop.interface", "color-scheme") {
            return scheme_from_gsettings_color_scheme(&value);
        }
        if let Some(theme) = read_gsettings("org.gnome.desktop.interface", "gtk-theme") {
            return scheme_from_gtk_theme(&theme);
        }
        ColorScheme::Auto
    }

    pub(super) fn scheme_from_gsettings_color_scheme(value: &str) -> ColorScheme {
        match value.trim() {
            "'prefer-dark'" | "prefer-dark" => ColorScheme::Dark,
            "'prefer-light'" | "prefer-light" => ColorScheme::Light,
            _ => ColorScheme::Auto,
        }
    }

    pub(super) fn scheme_from_gtk_theme(theme: &str) -> ColorScheme {
        if theme.to_ascii_lowercase().contains("dark") {
            ColorScheme::Dark
        } else {
            ColorScheme::Auto
        }
    }

    fn read_gsettings(schema: &str, key: &str) -> Option<String> {
        let out = Command::new("gsettings")
            .args(["get", schema, key])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        String::from_utf8(out.stdout).ok()
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::process::Command;

    use super::ColorScheme;

    pub(super) fn color_scheme() -> ColorScheme {
        // `defaults read -g AppleInterfaceStyle` prints "Dark" when
        // Dark Mode is enabled and errors otherwise (light / auto).
        let out = Command::new("defaults")
            .args(["read", "-g", "AppleInterfaceStyle"])
            .output();
        match out {
            Ok(o) if o.status.success() => {
                let s = String::from_utf8_lossy(&o.stdout).trim().to_owned();
                if s.eq_ignore_ascii_case("dark") {
                    ColorScheme::Dark
                } else {
                    ColorScheme::Light
                }
            }
            _ => ColorScheme::Light,
        }
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
mod windows {
    use std::mem;
    use std::ptr;

    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_DWORD, RegCloseKey, RegGetValueW,
        RegOpenKeyExW,
    };

    use super::ColorScheme;

    /// Settings > Accessibility > Text size, stored in percent.
    pub(super) fn font_scale() -> f32 {
        read_dword("Software\\Microsoft\\Accessibility", "TextScaleFactor").map_or(1.0, |percent| {
            super::clamp_font_scale(f64::from(percent) / 100.)
        })
    }

    pub(super) fn color_scheme() -> ColorScheme {
        let Some(dword) = read_dword(
            "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
            "AppsUseLightTheme",
        ) else {
            return ColorScheme::Auto;
        };
        // AppsUseLightTheme: 1 = light, 0 = dark.
        if dword == 0 {
            ColorScheme::Dark
        } else {
            ColorScheme::Light
        }
    }

    /// A `DWORD` under `HKEY_CURRENT_USER`.
    fn read_dword(path: &str, value: &str) -> Option<u32> {
        let path_w: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
        let value_w: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
        let mut hkey: HKEY = ptr::null_mut();
        // SAFETY: NUL-terminated UTF-16 paths; `hkey` is out-param.
        let rc = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                path_w.as_ptr(),
                0,
                KEY_READ,
                &raw mut hkey,
            )
        };
        if rc != ERROR_SUCCESS {
            return None;
        }
        let mut dword: u32 = 0;
        let mut size = u32::try_from(mem::size_of::<u32>()).unwrap_or(4);
        // SAFETY: `dword` is a stack-allocated u32; `size` tracks its
        // byte length.
        let rc = unsafe {
            RegGetValueW(
                hkey,
                ptr::null(),
                value_w.as_ptr(),
                RRF_RT_REG_DWORD,
                ptr::null_mut(),
                (&raw mut dword).cast(),
                &raw mut size,
            )
        };
        // SAFETY: `hkey` was opened successfully above.
        unsafe { RegCloseKey(hkey) };
        (rc == ERROR_SUCCESS).then_some(dword)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    use zbus::Variant;

    use super::ColorScheme;
    use super::linux::{
        scale_from_gsettings, scale_from_portal_value, scheme_from_gsettings_color_scheme,
        scheme_from_gtk_theme, scheme_from_portal_code, scheme_from_portal_value,
    };

    #[test]
    fn text_scale_from_portal_and_gsettings() {
        assert_eq!(scale_from_portal_value(&Variant::F64(1.25)), Some(1.25));
        let read = Variant::Variant(Box::new(Variant::F64(2.0)));
        assert_eq!(scale_from_portal_value(&read), Some(2.0));
        assert_eq!(scale_from_portal_value(&Variant::U32(1)), None);
        assert_eq!(scale_from_gsettings("1.5\n"), Some(1.5));
        assert_eq!(scale_from_gsettings("'x'"), None);
    }

    #[test]
    fn text_scales_out_of_range_are_ignored() {
        assert!((super::clamp_font_scale(1.3) - 1.3).abs() < 1e-6);
        assert!((super::clamp_font_scale(0.0) - 1.0).abs() < f32::EPSILON);
        assert!((super::clamp_font_scale(f64::NAN) - 1.0).abs() < f32::EPSILON);
        assert!((super::clamp_font_scale(9.0) - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn portal_codes_map_to_schemes() {
        assert_eq!(scheme_from_portal_code(0), None);
        assert_eq!(scheme_from_portal_code(1), Some(ColorScheme::Dark));
        assert_eq!(scheme_from_portal_code(2), Some(ColorScheme::Light));
        assert_eq!(scheme_from_portal_code(3), None);
    }

    #[test]
    fn portal_value_from_read_one_and_read() {
        assert_eq!(
            scheme_from_portal_value(&Variant::U32(1)),
            Some(ColorScheme::Dark)
        );
        let read = Variant::Variant(Box::new(Variant::U32(2)));
        assert_eq!(scheme_from_portal_value(&read), Some(ColorScheme::Light));
    }

    #[test]
    fn portal_value_of_no_preference_or_wrong_type_falls_through() {
        assert_eq!(scheme_from_portal_value(&Variant::U32(0)), None);
        assert_eq!(scheme_from_portal_value(&Variant::I32(1)), None);
        assert_eq!(scheme_from_portal_value(&Variant::from("1")), None);
    }

    #[test]
    fn gsettings_values_map_to_schemes() {
        assert_eq!(
            scheme_from_gsettings_color_scheme("'prefer-dark'\n"),
            ColorScheme::Dark
        );
        assert_eq!(
            scheme_from_gsettings_color_scheme("prefer-light"),
            ColorScheme::Light
        );
        assert_eq!(
            scheme_from_gsettings_color_scheme("'default'\n"),
            ColorScheme::Auto
        );
        assert_eq!(scheme_from_gtk_theme("'Adwaita-dark'\n"), ColorScheme::Dark);
        assert_eq!(scheme_from_gtk_theme("'Adwaita'\n"), ColorScheme::Auto);
    }
}
