//! Availability of the health store and per-kind permissions.

use istmo_macros::message;

use crate::records::RecordKind;

/// Whether the platform's health store can be used.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Availability {
    /// Ready: permissions decide the rest.
    Available,
    /// Android: the Health Connect app is missing and can be installed
    /// (Android 13 and older); [`open_provider`](crate::Health::open_provider)
    /// opens its store page.
    NotInstalled,
    /// Android: the installed Health Connect is too old for this client;
    /// [`open_provider`](crate::Health::open_provider) opens its store page.
    UpdateRequired,
    /// The device has no health store this plugin can use: Health Connect
    /// not supported (below Android 9, some form factors), iPadOS 16 and
    /// older, macOS, desktop and the web.
    Unsupported,
    /// iOS: a device management profile restricts health data.
    Restricted,
}

/// One permission: reading or writing one kind of record, or reading
/// history.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Permission {
    /// Read records of this kind.
    Read(RecordKind),
    /// Write records of this kind.
    Write(RecordKind),
    /// Android: read records older than 30 days before the first grant
    /// (`READ_HEALTH_DATA_HISTORY`). `HealthKit` has no such limit and
    /// reports it granted.
    ReadHistory,
}

impl Permission {
    /// The record kind it covers; `None` for [`ReadHistory`](Self::ReadHistory).
    #[must_use]
    pub const fn kind(self) -> Option<RecordKind> {
        match self {
            Self::Read(kind) | Self::Write(kind) => Some(kind),
            Self::ReadHistory => None,
        }
    }
}

/// Where a permission stands.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PermissionState {
    /// Granted.
    Granted,
    /// Android: not granted. Health Connect does not tell a refusal from
    /// a permission never asked for; after two refusals it stops showing
    /// its dialog, and only its settings can grant it.
    NotGranted,
    /// iOS: never asked for; [`request_permissions`](crate::Health::request_permissions)
    /// shows the system sheet.
    NotDetermined,
    /// iOS: writing was refused; only the Health app can change it.
    Denied,
    /// iOS: reading was asked for, and `HealthKit` never tells whether it
    /// was granted (a refused read looks like an empty store).
    Undisclosed,
    /// Android: the app's manifest does not declare it. Enable the
    /// plugin's cargo feature for the record group (`read-activity`,
    /// `write-body`, …).
    NotDeclared,
    /// The platform has no such permission or data (Health Connect
    /// history reads on a provider without the feature,
    /// [`RecordKind::MenstrualPeriod`] on iOS, desktop, the web).
    Unsupported,
}

impl PermissionState {
    /// Whether the app may use the permission as far as it can know:
    /// [`Granted`](Self::Granted) and, for `HealthKit` reads,
    /// [`Undisclosed`](Self::Undisclosed).
    #[must_use]
    pub const fn may_proceed(self) -> bool {
        matches!(self, Self::Granted | Self::Undisclosed)
    }
}

/// A permission and where it stands.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PermissionStatus {
    /// The permission.
    pub permission: Permission,
    /// Its state.
    pub state: PermissionState,
}
