//! Health and fitness data for [`istmo`](https://docs.rs/istmo): Android
//! Health Connect and Apple `HealthKit` behind one typed API.
//!
//! * **Records** — workouts, heart rate, resting heart rate, body mass,
//!   body fat, height, steps, active energy, sleep, menstrual flow and
//!   periods ([`RecordData`]). Quantities are integers of one unit each
//!   ([`Mass`] in grams, [`Energy`] in joules, …), never bare floats.
//! * **Permissions** per kind and direction ([`Permission`]), with the
//!   states each platform can tell ([`PermissionState`]): `HealthKit`
//!   never discloses read grants, Health Connect never tells a refusal
//!   from a permission not asked for yet.
//! * **Availability** ([`Availability`]): Health Connect missing or out of
//!   date, `HealthKit` unsupported on the device, restricted by a profile.
//! * **Incremental sync** ([`Health::changes`]): a per-kind change feed
//!   with an opaque [`SyncAnchor`] the app stores (Health Connect changes
//!   token, archived `HKQueryAnchor`), deletions included.
//! * **Idempotent writes** ([`Health::write`]) under the app's
//!   [`ClientRecordId`] and a version (Health Connect `clientRecordId` /
//!   `clientRecordVersion`, `HealthKit` sync identifier / version);
//!   records read back carry [`HealthRecord::own`] and the client id, so
//!   re-imports of the app's own exports are recognised.
//!
//! On Android each record group's manifest permissions come with a cargo
//! feature (`read-activity`, `write-body`, `read-cycle`, …), so an app
//! declares only what it uses; [`PermissionState::NotDeclared`] reports a
//! missing one. The generated `IstmoPluginRegistry` registers the Android
//! and iOS backends; desktop and web apps register [`UnavailableHealth`]
//! (an unhosted plugin call never answers).

#![doc(html_root_url = "https://docs.rs/istmo-health")]

use std::fmt;

use istmo_macros::{message, plugin};

mod access;
mod records;
mod sync;
mod units;

pub use access::{Availability, Permission, PermissionState, PermissionStatus};
pub use records::{
    ActivityType, BodyFatSample, ClientRecordId, EnergyBurned, FlowLevel, FlowSample, HealthRecord,
    HeartRateSample, HeartRateSeries, HeightSample, Lap, MassSample, NewRecord, PeriodSpan,
    RecordData, RecordId, RecordKind, RecordProblem, RecordingMethod, SleepSession, SleepStage,
    SleepStageKind, SourceApp, StepCount, WorkoutSession,
};
pub use sync::{
    Change, ChangesPage, ChangesRequest, DeleteRequest, DeletedRecord, PageToken, ReadPage,
    ReadRequest, SyncAnchor, WrittenRecord,
};
pub use units::{Energy, HeartRate, Interval, Length, Mass, Proportion, Timestamp};

/// Wire identifier for the health plugin.
pub const HEALTH_PLUGIN_ID: &str = "istmo.health";

/// Why a health call failed.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum HealthError {
    /// The health store cannot be used; see [`Availability`].
    NotAvailable(Availability),
    /// The app's manifest does not declare the permission (Android).
    NotDeclared(Permission),
    /// The permission is needed and not granted.
    PermissionDenied(Permission),
    /// The platform cannot read or write this kind
    /// ([`RecordKind::MenstrualPeriod`] on iOS).
    UnsupportedKind(RecordKind),
    /// The platform does not offer this operation.
    Unsupported,
    /// A record the platform refused, with the reason.
    InvalidRecord(String),
    /// The anchor or page token is not one this kind and device produced.
    InvalidAnchor,
    /// Health Connect forgot the changes token (unused for 30 days):
    /// start over with no anchor; client ids and record ids deduplicate
    /// what was imported before.
    AnchorExpired,
    /// A permission dialog needs an activity and none is in front.
    NoActivity,
    /// Another permission dialog of this plugin is showing.
    DialogShowing,
    /// iOS: the device is locked and the health store is encrypted.
    DeviceLocked,
    /// Health Connect's rate limit was hit; try again later.
    RateLimited,
    /// A platform failure, with its message.
    Backend(String),
}

impl fmt::Display for HealthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAvailable(availability) => {
                write!(f, "health data not available: {availability:?}")
            }
            Self::NotDeclared(permission) => {
                write!(f, "permission not declared in the manifest: {permission:?}")
            }
            Self::PermissionDenied(permission) => {
                write!(f, "permission not granted: {permission:?}")
            }
            Self::UnsupportedKind(kind) => write!(f, "record kind not supported here: {kind:?}"),
            Self::Unsupported => f.write_str("operation not supported on this platform"),
            Self::InvalidRecord(reason) => write!(f, "invalid record: {reason}"),
            Self::InvalidAnchor => f.write_str("anchor or page token not recognised"),
            Self::AnchorExpired => f.write_str("sync anchor expired; start over without one"),
            Self::NoActivity => f.write_str("no activity to show the permission dialog"),
            Self::DialogShowing => f.write_str("a permission dialog is already showing"),
            Self::DeviceLocked => {
                f.write_str("health data is protected while the device is locked")
            }
            Self::RateLimited => f.write_str("health store rate limit reached"),
            Self::Backend(msg) => write!(f, "health backend error: {msg}"),
        }
    }
}

impl std::error::Error for HealthError {}

/// Recover the typed error from a failed [`HealthClient`] call.
impl From<istmo_core::IstmoError> for HealthError {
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

impl From<RecordProblem> for HealthError {
    fn from(problem: RecordProblem) -> Self {
        Self::InvalidRecord(problem.to_string())
    }
}

/// The plugin trait.
#[plugin(name = "istmo.health", crate = "::istmo_core")]
pub trait Health {
    /// Whether the health store can be used.
    async fn availability(&self) -> Availability;

    /// Android: open the Health Connect store page when it is missing or
    /// out of date, its settings otherwise.
    ///
    /// Fails with [`HealthError::Unsupported`] on iOS (apps cannot open
    /// the Health app's settings) and where there is no store.
    async fn open_provider(&self) -> Result<(), HealthError>;

    /// Where each of `permissions` stands, in the same order.
    async fn permission_status(
        &self,
        permissions: Vec<Permission>,
    ) -> Result<Vec<PermissionStatus>, HealthError>;

    /// Ask for `permissions` (one system dialog) and report where each
    /// stands afterwards, in the same order. Permissions the manifest
    /// does not declare or the platform lacks are left out of the dialog.
    async fn request_permissions(
        &self,
        permissions: Vec<Permission>,
    ) -> Result<Vec<PermissionStatus>, HealthError>;

    /// Records of one kind overlapping a time range, a page at a time.
    async fn read(&self, request: ReadRequest) -> Result<ReadPage, HealthError>;

    /// The next page of one kind's change feed.
    async fn changes(&self, request: ChangesRequest) -> Result<ChangesPage, HealthError>;

    /// Write `records` (any kinds), in one transaction where the platform
    /// has one. A record whose client id is stored already replaces it
    /// when its version is higher and is kept as is otherwise; either way
    /// its id comes back.
    async fn write(&self, records: Vec<NewRecord>) -> Result<Vec<WrittenRecord>, HealthError>;

    /// Delete records this app wrote, by client id.
    async fn delete(&self, request: DeleteRequest) -> Result<(), HealthError>;
}

impl HealthClient {
    /// [`write`](Self::write) after checking every record with
    /// [`NewRecord::validate`], so a bad record fails before the round
    /// trip with a typed [`HealthError`].
    pub async fn write_checked(
        &self,
        records: Vec<NewRecord>,
    ) -> Result<Vec<WrittenRecord>, HealthError> {
        records.iter().try_for_each(NewRecord::validate)?;
        self.write(records).await.map_err(HealthError::from)
    }

    /// Where `permission` stands.
    pub async fn permission_state(
        &self,
        permission: Permission,
    ) -> Result<PermissionState, HealthError> {
        let statuses = self
            .permission_status(vec![permission])
            .await
            .map_err(HealthError::from)?;
        statuses
            .into_iter()
            .find(|status| status.permission == permission)
            .map(|status| status.state)
            .ok_or_else(|| HealthError::Backend("no status for the permission asked".to_owned()))
    }
}

/// Backend for targets without a health store (desktop, the web).
///
/// The store is [`Availability::Unsupported`], every permission
/// [`PermissionState::Unsupported`], every other call fails with
/// [`HealthError::NotAvailable`].
#[derive(Debug, Clone, Copy, Default)]
pub struct UnavailableHealth;

const UNSUPPORTED: HealthError = HealthError::NotAvailable(Availability::Unsupported);

impl Health for UnavailableHealth {
    async fn availability(&self) -> Availability {
        Availability::Unsupported
    }

    async fn open_provider(&self) -> Result<(), HealthError> {
        Err(HealthError::Unsupported)
    }

    async fn permission_status(
        &self,
        permissions: Vec<Permission>,
    ) -> Result<Vec<PermissionStatus>, HealthError> {
        Ok(permissions
            .into_iter()
            .map(|permission| PermissionStatus {
                permission,
                state: PermissionState::Unsupported,
            })
            .collect())
    }

    async fn request_permissions(
        &self,
        permissions: Vec<Permission>,
    ) -> Result<Vec<PermissionStatus>, HealthError> {
        self.permission_status(permissions).await
    }

    async fn read(&self, _request: ReadRequest) -> Result<ReadPage, HealthError> {
        Err(UNSUPPORTED)
    }

    async fn changes(&self, _request: ChangesRequest) -> Result<ChangesPage, HealthError> {
        Err(UNSUPPORTED)
    }

    async fn write(&self, _records: Vec<NewRecord>) -> Result<Vec<WrittenRecord>, HealthError> {
        Err(UNSUPPORTED)
    }

    async fn delete(&self, _request: DeleteRequest) -> Result<(), HealthError> {
        Err(UNSUPPORTED)
    }
}
