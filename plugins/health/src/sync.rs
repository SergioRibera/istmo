//! Reading, incremental sync, writing and deleting.

use istmo_macros::message;

use crate::records::{ClientRecordId, HealthRecord, RecordId, RecordKind};
use crate::units::{Interval, Timestamp};

/// Opaque sync position of one [`RecordKind`].
///
/// A Health Connect changes
/// token (plus the initial read's page), or an archived `HealthKit`
/// `HKQueryAnchor`. The app stores the bytes of the last page it
/// processed and hands them back on the next [`changes`](crate::Health::changes)
/// call. Anchors are not portable between devices or kinds.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SyncAnchor {
    /// The platform's encoding; never interpret it.
    pub bytes: Vec<u8>,
}

/// One page of the change feed.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ChangesRequest {
    /// Kind to follow.
    pub kind: RecordKind,
    /// Where the previous page ended; `None` starts over: every stored
    /// record (from `since` on) comes as [`Change::Upserted`], then the
    /// changes made after the first call.
    pub anchor: Option<SyncAnchor>,
    /// Only used without an anchor: skip records that end before it.
    pub since: Option<Timestamp>,
    /// Most changes in one page; 0 picks the platform default (1000).
    /// Health Connect caps it at 5000.
    pub limit: u32,
}

/// A record that was deleted.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DeletedRecord {
    /// Its platform id.
    pub id: RecordId,
    /// Its writer's id: `HealthKit` keeps the sync identifier of deleted
    /// samples; Health Connect reports only the record id.
    pub client_id: Option<ClientRecordId>,
}

/// One entry of the change feed.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[expect(
    clippy::large_enum_variant,
    reason = "wire type: the contract has no boxed payloads, and pages hold few deletions"
)]
pub enum Change {
    /// Inserted or updated (the whole record, as it is now).
    Upserted(HealthRecord),
    /// Deleted.
    Deleted(DeletedRecord),
}

/// A page of the change feed.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ChangesPage {
    /// The changes, oldest first.
    pub changes: Vec<Change>,
    /// Store it once the page is processed; the next call continues from
    /// it.
    pub anchor: SyncAnchor,
    /// More changes are waiting: call again now with `anchor`.
    pub has_more: bool,
}

/// Opaque position in a [`read`](crate::Health::read).
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PageToken {
    /// The platform's encoding; never interpret it.
    pub bytes: Vec<u8>,
}

/// A read of the records of one kind in a time range.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ReadRequest {
    /// Kind to read.
    pub kind: RecordKind,
    /// Records overlapping this span.
    pub interval: Interval,
    /// Most records in one page; 0 picks the platform default (1000).
    pub limit: u32,
    /// The previous page's [`ReadPage::next`]; `None` for the first page.
    pub page: Option<PageToken>,
}

/// A page of a read.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ReadPage {
    /// Records, oldest start first.
    pub records: Vec<HealthRecord>,
    /// Token of the next page; `None` on the last one.
    pub next: Option<PageToken>,
}

/// The outcome of writing one record.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WrittenRecord {
    /// The app's id it was written under.
    pub client_id: ClientRecordId,
    /// The platform's id of the stored record.
    pub id: RecordId,
}

/// Records the app wrote, to delete.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DeleteRequest {
    /// Their kind.
    pub kind: RecordKind,
    /// Their client ids. Ids with no stored record are skipped; records
    /// of other apps are never deleted.
    pub client_ids: Vec<ClientRecordId>,
}
