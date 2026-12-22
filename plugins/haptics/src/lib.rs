//! Haptic feedback for [`istmo`](https://docs.rs/istmo).
//!
//! [`Haptics`] plays the three kinds of feedback phone interfaces use:
//! an **impact** of some weight (a button, a snap into place), a
//! **selection** change (a picker ticking from one value to the next)
//! and a **notification** of an outcome (success, warning, failure).
//!
//! * Android — `View.performHapticFeedback` on the activity's window,
//!   with the `HapticFeedbackConstants` of the device's API level; the
//!   `Vibrator` (predefined `VibrationEffect`s on API 29+) when there is
//!   no window. Both honour the user's touch feedback setting.
//! * iOS — `UIImpactFeedbackGenerator`, `UISelectionFeedbackGenerator`
//!   and `UINotificationFeedbackGenerator`; [`prepare`](Haptics::prepare)
//!   wakes the Taptic Engine ahead of a gesture.
//! * macOS — [`DesktopHaptics`] over `NSHapticFeedbackManager`: felt on a
//!   Force Touch trackpad while the user touches it.
//! * Linux, Windows and the web — [`DesktopHaptics`] (desktop) or
//!   [`UnavailableHaptics`]: [`capabilities`](Haptics::capabilities)
//!   reports none and every call succeeds without doing anything, so a
//!   shared UI needs no platform checks.
//!
//! The generated `IstmoPluginRegistry` registers both mobile backends;
//! desktop and web apps register [`DesktopHaptics`] or
//! [`UnavailableHaptics`] themselves.

#![doc(html_root_url = "https://docs.rs/istmo-haptics")]

use std::fmt;

use istmo_macros::{message, plugin};

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod desktop;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use desktop::DesktopHaptics;

/// Wire identifier for the haptics plugin.
pub const HAPTICS_PLUGIN_ID: &str = "istmo.haptics";

/// How heavy an impact feels.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ImpactStyle {
    /// A small, light object.
    Light,
    /// A medium object.
    #[default]
    Medium,
    /// A large, heavy object.
    Heavy,
    /// A soft, flexible object.
    Soft,
    /// A hard, inflexible object.
    Rigid,
}

/// The outcome a notification feedback reports.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NotificationType {
    /// A task succeeded.
    Success,
    /// A task produced a warning.
    Warning,
    /// A task failed (`.error` in `UIKit`).
    Failure,
}

/// One haptic feedback.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Feedback {
    /// A collision of the given weight.
    Impact(ImpactStyle),
    /// The selection moved to another value.
    Selection,
    /// A task finished with this outcome.
    Notification(NotificationType),
}

/// What haptics the platform can play.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct HapticsCapabilities {
    /// The platform has haptic hardware and an API this plugin drives:
    /// false on Linux, Windows, the web and devices without a vibrator
    /// or Taptic Engine. When false every call is a silent no-op.
    pub available: bool,
    /// The user's system setting lets apps play haptics. False when the
    /// Android touch feedback setting is off; iOS and macOS do not tell
    /// apps (the system mutes feedback itself), so it is true there.
    pub enabled: bool,
}

/// Why a haptics call failed.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum HapticsError {
    /// A platform failure, with its message.
    Backend(String),
}

impl fmt::Display for HapticsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Backend(msg) => write!(f, "haptics backend error: {msg}"),
        }
    }
}

impl std::error::Error for HapticsError {}

/// Recover the typed error from a failed [`HapticsClient`] call.
impl From<istmo_core::IstmoError> for HapticsError {
    fn from(err: istmo_core::IstmoError) -> Self {
        match err {
            istmo_core::IstmoError::PluginError { bytes } => {
                istmo_core::codec::decode::<Self>(&bytes).map_or_else(
                    |e| Self::Backend(format!("decode plugin error payload: {e}")),
                    |(err, _)| err,
                )
            }
            other => Self::Backend(other.to_string()),
        }
    }
}

/// The plugin trait.
#[plugin(name = "istmo.haptics", crate = "::istmo_core")]
pub trait Haptics {
    /// What the platform can play.
    async fn capabilities(&self) -> HapticsCapabilities;

    /// Get ready to play `feedback` soon (iOS wakes the Taptic Engine,
    /// which cuts the latency of the next feedback of that kind for a few
    /// seconds); a no-op elsewhere. Call it when a gesture that ends in
    /// feedback starts.
    async fn prepare(&self, feedback: Feedback) -> Result<(), HapticsError>;

    /// Play `feedback`. Succeeds without doing anything where haptics are
    /// unavailable or turned off by the user.
    async fn play(&self, feedback: Feedback) -> Result<(), HapticsError>;
}

impl HapticsClient {
    /// Play an impact of `style`.
    pub async fn impact(&self, style: ImpactStyle) -> Result<(), HapticsError> {
        self.play(Feedback::Impact(style))
            .await
            .map_err(HapticsError::from)
    }

    /// Play a selection change.
    pub async fn selection_changed(&self) -> Result<(), HapticsError> {
        self.play(Feedback::Selection)
            .await
            .map_err(HapticsError::from)
    }

    /// Play a notification of `kind`.
    pub async fn notify(&self, kind: NotificationType) -> Result<(), HapticsError> {
        self.play(Feedback::Notification(kind))
            .await
            .map_err(HapticsError::from)
    }
}

/// Backend for targets without haptics (the web, and any target where
/// the app has nothing better): reports nothing available and accepts
/// every call without doing anything.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnavailableHaptics;

impl Haptics for UnavailableHaptics {
    async fn capabilities(&self) -> HapticsCapabilities {
        HapticsCapabilities::default()
    }

    async fn prepare(&self, _feedback: Feedback) -> Result<(), HapticsError> {
        Ok(())
    }

    async fn play(&self, _feedback: Feedback) -> Result<(), HapticsError> {
        Ok(())
    }
}
