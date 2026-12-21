//! Keeping the tunnel alive while the app is in the background: the
//! ongoing notification of the Android service and the app's battery
//! optimization.

use istmo_macros::message;

/// The ongoing notification Android shows while the tunnel runs.
///
/// With one set ([`Vpn::set_notification`](crate::Vpn::set_notification)
/// or [`Tunnel::set_notification`](crate::Tunnel::set_notification)),
/// `IstmoVpnService` runs as a foreground service (type
/// `systemExempted`) for as long as the tunnel is up: the notification is
/// posted as the service starts, before Android's foreground deadline,
/// and removed when the tunnel stops. Vendors that stop background
/// services (Xiaomi `HyperOS`, Samsung, …) leave a foreground service
/// alone.
///
/// The notification is kept in the app's private storage, so a tunnel the
/// system starts without the app (always-on, a restart after the process
/// was killed) shows it too. Setting it again while the tunnel runs
/// updates the posted notification in place, silently; setting an equal
/// notification does nothing, so callers may set it on every status
/// change (coalescing rapid changes is still the caller's job: Android
/// rate-limits a package's notification updates).
///
/// Shape: channel `channel_name` (low importance: no sound, vibration or
/// heads-up; category `service`; shown at once on Android 12+), ongoing,
/// no large icon, not colourised.
///
/// Android 13+ hides it from the notification drawer until the person
/// grants `POST_NOTIFICATIONS` (`istmo-notifications`'
/// `request_permission`); the service stays in the foreground either way.
///
/// iOS shows its own VPN indicator and keeps the packet tunnel extension
/// running: the notification is accepted and ignored there.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ForegroundNotification {
    /// Name of the notification channel in the system's app settings,
    /// such as "Estado de la VPN". The channel id is fixed; a new name
    /// renames it.
    pub channel_name: String,
    /// Title line, such as "Conectado a Acme".
    pub title: String,
    /// Text line of the collapsed notification.
    pub text: String,
    /// Longer text of the expanded notification (`BigTextStyle`); `None`
    /// expands to [`text`](Self::text).
    pub big_text: Option<String>,
    /// Header subtext next to the app name, such as the network's label.
    pub sub_text: Option<String>,
    /// What a secure lock screen shows instead of the notification, as its
    /// only line (such as "acequia está activa"); `None` lets the system
    /// show the app name with the content hidden. Title, texts and
    /// subtext never reach a secure lock screen.
    pub public_text: Option<String>,
    /// When the shown state began, in milliseconds since the Unix epoch;
    /// shown in the header. `None` shows no time.
    pub since_ms: Option<u64>,
    /// Drawable (or mipmap) resource name of the status bar icon, such as
    /// `ic_stat_acequia`: white on transparent, tinted by the system.
    /// `None`, or a name the app does not ship, uses the app's launcher
    /// icon.
    pub small_icon: Option<String>,
    /// URI tapping the notification opens in this app (`ACTION_VIEW`
    /// restricted to the app's own package), such as `acequia://network`.
    /// `None`, or a URI no activity of the app handles, opens the app's
    /// launcher activity.
    pub open_uri: Option<String>,
    /// Label of the one action button, which stops the tunnel (the
    /// handler's stop gets [`StopReason::Requested`](crate::StopReason),
    /// as for [`Vpn::stop`](crate::Vpn::stop)), such as "Desconectar".
    /// `None` shows no button.
    pub stop_action: Option<String>,
}

impl ForegroundNotification {
    /// A notification with `title` and `text` on a channel named
    /// `channel_name`: the launcher icon, no button, tapping it opens the
    /// app's launcher activity.
    #[must_use]
    pub fn new(
        channel_name: impl Into<String>,
        title: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            channel_name: channel_name.into(),
            title: title.into(),
            text: text.into(),
            big_text: None,
            sub_text: None,
            public_text: None,
            since_ms: None,
            small_icon: None,
            open_uri: None,
            stop_action: None,
        }
    }

    /// Show `text` when the notification is expanded.
    #[must_use]
    pub fn big_text(mut self, text: impl Into<String>) -> Self {
        self.big_text = Some(text.into());
        self
    }

    /// Show `text` in the header, next to the app name.
    #[must_use]
    pub fn sub_text(mut self, text: impl Into<String>) -> Self {
        self.sub_text = Some(text.into());
        self
    }

    /// Show only `text` on a secure lock screen.
    #[must_use]
    pub fn public_text(mut self, text: impl Into<String>) -> Self {
        self.public_text = Some(text.into());
        self
    }

    /// Show `since_ms` (milliseconds since the Unix epoch) as the time
    /// the state began.
    #[must_use]
    pub const fn since_ms(mut self, since_ms: u64) -> Self {
        self.since_ms = Some(since_ms);
        self
    }

    /// Show the drawable (or mipmap) resource `name` in the status bar.
    #[must_use]
    pub fn small_icon(mut self, name: impl Into<String>) -> Self {
        self.small_icon = Some(name.into());
        self
    }

    /// Open `uri` in this app when the notification is tapped.
    #[must_use]
    pub fn open_uri(mut self, uri: impl Into<String>) -> Self {
        self.open_uri = Some(uri.into());
        self
    }

    /// Add an action button labelled `label` that stops the tunnel.
    #[must_use]
    pub fn stop_action(mut self, label: impl Into<String>) -> Self {
        self.stop_action = Some(label.into());
        self
    }
}

/// Whether the OS lets the app run in the background, as the battery
/// settings decide.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BatteryOptimization {
    /// Exempt from battery optimization (Android 6+ "Unrestricted" /
    /// "Not optimized").
    Unrestricted,
    /// Optimized, the default: Doze and App Standby defer the app's work
    /// and some vendors stop its services soon after it leaves the screen.
    Optimized,
    /// Background activity restricted (Android 9+ "Restricted",
    /// `ActivityManager.isBackgroundRestricted`): only the app's battery
    /// page lifts it.
    Restricted,
    /// The platform has no such setting (iOS, Android before 6).
    NotApplicable,
}
