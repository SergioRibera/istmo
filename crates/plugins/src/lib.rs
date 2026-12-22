//! First-party plugin surfaces bundled with [`istmo`](https://docs.rs/istmo).
//!
//! Plugins come in two shapes:
//!
//! - **Calls** — an `#[istmo::plugin]` trait with its generated client and
//!   host. The platform side implements the trait; Rust calls it.
//! - **Early-event streams** — the platform (or a Rust publisher) pushes
//!   snapshots or events onto an early-event channel and Rust reads them
//!   through [`LatestClient`] / [`EarlyStream`]. Desktop targets ship
//!   pure-Rust publishers (`*Publisher`) for most of these.
//!
//! # Modules
//!
//! Calls:
//!
//! - [`permissions`] — request and query runtime permissions.
//! - [`activity_results`] — Android `startActivityForResult` /
//!   `ActivityResultLauncher` equivalent.
//! - [`admob`] — Google `AdMob` banner / interstitial / rewarded ads, plus
//!   the [`BannerSlot`] driver.
//! - [`service`] — `istmo.service_control`: a running service's calls on
//!   itself, and status / start / stop of a service by name; on desktop
//!   `ServiceHost`, which runs a service under systemd, launchd or the
//!   Windows Service Control Manager.
//! - [`worker`] — one-shot scheduled task hooks.
//! - [`task_scheduler`] — enqueue and cancel platform-scheduled tasks.
//!
//! Early-event streams:
//!
//! - [`lifecycle`] — app foreground / background / terminated events.
//! - [`deeplinks`] — inbound URL routing, including cold-start intents
//!   buffered as a queue.
//! - [`documents`] — files the OS asks the app to open, plus the desktop
//!   single-instance forwarding in `documents_publisher`.
//! - [`safe_area`] — safe-area insets published by the host UI layer.
//! - [`soft_keyboard`] — text typed on Android's on-screen keyboard, as
//!   edits a UI toolkit replays as key presses.
//! - [`system_info`] — locale, preferred languages, time zone, formatting
//!   preferences, uptime
//!   and the device wall clock.
//! - [`device_info`] — device name, model, OS, CPU, RAM and screen.
//! - [`capabilities`] — hardware feature flags.
//! - [`battery_state`] — charge level, charging and thermal state.
//! - [`network_state`] — reachability and link kind.
//! - [`storage_info`] — free and total space.
//! - [`theme_preference`] — light/dark and accessibility preferences.
//!
//! [`early`] holds the shared client, stream and publisher types.
//!
//! Desktop IPC:
//!
//! - `local_endpoint` — a per-user named endpoint between processes of
//!   one user: one owner per name, request/reply messages
//!   (`LocalEndpoint`, desktop targets only); and a system-scope endpoint
//!   a privileged service serves to other users, with peer credentials
//!   and an access policy (`SystemEndpoint`).

#![doc(html_root_url = "https://docs.rs/istmo-plugins")]

pub mod activity_results;
pub mod admob;
pub mod battery_state;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub mod battery_state_publisher;
pub mod capabilities;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub mod capabilities_publisher;
pub mod deeplinks;
pub mod device_info;
pub mod documents;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub mod documents_publisher;
pub mod early;
pub mod lifecycle;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub mod local_endpoint;
#[cfg(target_os = "macos")]
mod macos_power;
pub mod network_state;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub mod network_state_publisher;
pub mod permissions;
pub mod power_devices;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub mod power_devices_publisher;
#[cfg(any(unix, target_os = "windows"))]
pub mod private_files;
pub mod safe_area;
pub mod service;
pub mod soft_keyboard;
pub mod storage_info;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub mod storage_info_publisher;
pub mod system_info;
pub mod task_scheduler;
pub mod theme_preference;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub mod theme_preference_publisher;
pub mod worker;

pub use crate::activity_results::{
    ACTIVITY_RESULTS_PLUGIN_ID, ActivityLaunchError, ActivityOutcome, ActivityResult,
    ActivityResults, ActivityResultsClient, ActivityResultsHost, ExtraValue, IntentRequest,
    UnavailableActivityResults,
};
pub use crate::admob::slot::{
    BannerSlot, BoxFuture as BannerSlotBoxFuture, SlotStatus, SlotTarget,
    SpawnFn as BannerSlotSpawnFn, banner_rect_from_logical,
};
pub use crate::admob::{
    ADMOB_PLUGIN_ID, AdError, AdMob, AdMobClient, AdMobConfig, AdMobHost, Banner, BannerRect,
    BannerRequest, Interstitial, InterstitialOutcome, Rewarded, RewardedOutcome, UnavailableAdMob,
};
pub use crate::battery_state::{
    BATTERY_STATE_CHANNEL, BATTERY_STATE_PLUGIN_ID, BatteryState, BatteryStateClient,
    BatteryStateStream, ChargingState, PowerSource, ThermalState,
};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use crate::battery_state_publisher::BatteryStatePublisher;
pub use crate::capabilities::{
    CAPABILITIES_CHANNEL, CAPABILITIES_PLUGIN_ID, Capabilities, CapabilitiesClient,
    CapabilitiesStream,
};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use crate::capabilities_publisher::CapabilitiesPublisher;
pub use crate::deeplinks::{
    DEEPLINKS_CHANNEL, DEEPLINKS_PLUGIN_ID, DEFAULT_DEEPLINKS_CAPACITY, DeepLink, DeepLinkStream,
    DeepLinks,
};
pub use crate::device_info::{
    DEVICE_INFO_CHANNEL, DEVICE_INFO_PLUGIN_ID, DeviceInfo, DeviceInfoClient, DeviceInfoStream,
    FormFactor, ScreenInfo, rust_fallback as device_info_rust_fallback,
};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use crate::device_info::{DeviceInfoPublisher, device_name, sample as device_info_sample};
pub use crate::documents::{
    ActivationStream, DEFAULT_DOCUMENTS_CAPACITY, DOCUMENTS_ACTIVATION_CHANNEL, DOCUMENTS_CHANNEL,
    DOCUMENTS_PLUGIN_ID, DocumentLocation, DocumentOrigin, DocumentStream, Documents,
    InstanceActivation, OpenedDocument,
};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use crate::documents_publisher::{
    DocumentsError, DocumentsPublisher, Startup, instance_key_from_build,
};
pub use crate::early::{EarlyStream, LatestClient, LatestPublisher, LatestValue};
pub use crate::lifecycle::{
    AppLifecycle, LIFECYCLE_CHANNEL, LIFECYCLE_PLUGIN_ID, LifecycleState, LifecycleStream,
};
#[cfg(target_os = "windows")]
pub use crate::local_endpoint::IntegrityLevel;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use crate::local_endpoint::{
    AccessCheck, AccessPolicy, EndpointClaim, EndpointError, EndpointName, EventPublisher, GroupId,
    LocalEndpoint, LocalServer, OwnedEndpoint, PeerCredentials, Service, Subscriber, Subscription,
    SystemEndpoint, SystemServer, UserId,
};
pub use crate::network_state::{
    LinkKind, NETWORK_STATE_CHANNEL, NETWORK_STATE_PLUGIN_ID, NetworkState, NetworkStateClient,
    NetworkStateStream,
};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use crate::network_state_publisher::NetworkStatePublisher;
pub use crate::permissions::{
    PERMISSIONS_PLUGIN_ID, PermissionOutcome, PermissionStatus, Permissions, PermissionsClient,
    PermissionsHost,
};
pub use crate::power_devices::{
    POWER_DEVICES_CHANNEL, POWER_DEVICES_PLUGIN_ID, PowerDevice, PowerDeviceKind, PowerDevices,
    PowerDevicesClient, PowerDevicesStream,
};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use crate::power_devices_publisher::PowerDevicesPublisher;
#[cfg(feature = "winit-publisher")]
pub use crate::safe_area::SafeAreaPublisher;
pub use crate::safe_area::{
    EdgeInsets, SAFE_AREA_CHANNEL, SAFE_AREA_PLUGIN_ID, SafeArea, SafeAreaInsets, SafeAreaStream,
};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use crate::service::{DesktopServiceControl, Readiness, ServiceHost, ServiceHostError};
pub use crate::service::{
    NotificationSpec, SERVICE_CONTROL_PLUGIN_ID, ServiceContext, ServiceControl,
    ServiceControlClient, ServiceControlError, ServiceControlHost, ServiceExit, ServiceManager,
    ServiceState, ServiceStatus, StopNotifier, UnavailableServiceControl, WakeLock, WakelockToken,
    stop_channel,
};
pub use crate::soft_keyboard::{
    DEFAULT_SOFT_KEYBOARD_CAPACITY, KeyAction, MAX_BACKSPACES, MalformedEdit,
    SOFT_KEYBOARD_CHANNEL, SOFT_KEYBOARD_PLUGIN_ID, SoftKeyboard, SoftKeyboardEdit,
    SoftKeyboardError, SoftKeyboardStream,
};
pub use crate::storage_info::{
    ExternalMedium, ExternalStorage, STORAGE_INFO_CHANNEL, STORAGE_INFO_PLUGIN_ID, StorageInfo,
    StorageInfoClient, StorageInfoStream,
};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use crate::storage_info_publisher::StorageInfoPublisher;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use crate::system_info::SystemInfoPublisher;
pub use crate::system_info::{
    CalendarSystem, Formats, FormatsStream, LanguagesStream, LayoutDirection, Locale, LocaleStream,
    MeasurementSystem, PreferredLanguages, SYSTEM_INFO_FORMATS_CHANNEL,
    SYSTEM_INFO_LANGUAGES_CHANNEL, SYSTEM_INFO_LOCALE_CHANNEL, SYSTEM_INFO_PLUGIN_ID,
    SYSTEM_INFO_TIMEZONE_CHANNEL, SystemInfoClient, TemperatureUnit, TimeZone, TimeZoneStream,
};
pub use crate::task_scheduler::{
    ExistingWorkPolicy, TASK_SCHEDULER_PLUGIN_ID, TaskHandle, TaskRequest, TaskScheduler,
    TaskSchedulerClient, TaskSchedulerError, TaskSchedulerHost, UnavailableTaskScheduler,
};
pub use crate::theme_preference::{
    Color, ColorScheme, THEME_PREFERENCE_CHANNEL, THEME_PREFERENCE_PLUGIN_ID, ThemePreference,
    ThemePreferenceClient, ThemePreferenceStream,
};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use crate::theme_preference_publisher::ThemePreferencePublisher;
pub use crate::worker::{Constraints, NetworkKind, TaskOutcome, WorkerContext};
