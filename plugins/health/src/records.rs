//! The record kinds the plugin reads and writes, and their payloads.

use istmo_macros::message;

use crate::units::{Energy, HeartRate, Interval, Length, Mass, Proportion, Timestamp};

/// A kind of health record. Permissions, reads and change feeds are per
/// kind.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RecordKind {
    /// Exercise sessions ([`WorkoutSession`]).
    Workout,
    /// Heart rate measurements ([`HeartRateSeries`]).
    HeartRate,
    /// Resting heart rate ([`HeartRateSample`]).
    RestingHeartRate,
    /// Body weight ([`MassSample`]).
    BodyMass,
    /// Body fat percentage ([`BodyFatSample`]).
    BodyFat,
    /// Height ([`HeightSample`]).
    Height,
    /// Step counts ([`StepCount`]).
    Steps,
    /// Active energy burned ([`EnergyBurned`]).
    ActiveEnergy,
    /// Sleep ([`SleepSession`]).
    Sleep,
    /// Menstrual flow ([`FlowSample`]). Reproductive health: its own
    /// permissions and, on Android, its own cargo feature.
    MenstrualFlow,
    /// Menstruation periods ([`PeriodSpan`]): Health Connect only;
    /// `HealthKit` marks a cycle start on a flow sample instead.
    MenstrualPeriod,
}

impl RecordKind {
    /// Every kind, in declaration order.
    pub const ALL: [Self; 11] = [
        Self::Workout,
        Self::HeartRate,
        Self::RestingHeartRate,
        Self::BodyMass,
        Self::BodyFat,
        Self::Height,
        Self::Steps,
        Self::ActiveEnergy,
        Self::Sleep,
        Self::MenstrualFlow,
        Self::MenstrualPeriod,
    ];
}

/// The sport or activity of a workout. Platform types without a
/// counterpart here read as [`Other`](Self::Other).
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum ActivityType {
    /// Any other activity.
    #[default]
    Other,
    /// Running, outdoors or on a treadmill.
    Running,
    /// Walking.
    Walking,
    /// Hiking.
    Hiking,
    /// Cycling, outdoors or stationary.
    Cycling,
    /// Swimming in a pool.
    PoolSwimming,
    /// Swimming in open water.
    OpenWaterSwimming,
    /// Strength training with weights or machines.
    StrengthTraining,
    /// Olympic or power lifting.
    Weightlifting,
    /// Bodyweight or functional training.
    Calisthenics,
    /// High-intensity interval training.
    HighIntensityIntervalTraining,
    /// Yoga.
    Yoga,
    /// Pilates.
    Pilates,
    /// Stretching and flexibility work.
    Stretching,
    /// Rowing, on water or a machine.
    Rowing,
    /// Elliptical trainer.
    Elliptical,
    /// Stair climbing or a stair machine.
    StairClimbing,
    /// Dancing.
    Dancing,
    /// Boxing.
    Boxing,
    /// Martial arts.
    MartialArts,
}

/// One lap of a workout (a pool length, a track lap).
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Lap {
    /// When the lap ran; inside the workout's interval.
    pub interval: Interval,
    /// The distance it covered, when recorded.
    pub length: Option<Length>,
}

/// An exercise session.
///
/// Energy, distance and heart rate are summaries. Reading them needs the
/// read permissions of [`RecordKind::ActiveEnergy`] and
/// [`RecordKind::HeartRate`] on Android (Health Connect keeps them as
/// separate records over the session; distance comes with the workout's
/// own permission); missing ones read as `None`. Health Connect has no
/// swim stroke or pool length fields: those are `HealthKit` only.
/// Writing stores `energy` and `distance` with the session where the
/// platform can (`HealthKit` workout samples, Health Connect records when
/// the write permission of [`RecordKind::ActiveEnergy`] is granted);
/// heart rate summaries are read-only: write [`HeartRateSeries`] instead.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WorkoutSession {
    /// The activity.
    pub activity: ActivityType,
    /// When it took place.
    pub interval: Interval,
    /// A title (Health Connect); `None` on `HealthKit`.
    pub title: Option<String>,
    /// Notes (Health Connect); `None` on `HealthKit`.
    pub notes: Option<String>,
    /// Active energy burned during the session.
    pub energy: Option<Energy>,
    /// Distance covered.
    pub distance: Option<Length>,
    /// Average heart rate over the session (read only).
    pub average_heart_rate: Option<HeartRate>,
    /// Highest heart rate over the session (read only).
    pub max_heart_rate: Option<HeartRate>,
    /// Swimming strokes (`HealthKit`); `None` elsewhere or when not
    /// recorded.
    pub swim_strokes: Option<u64>,
    /// Pool length of a pool swim (`HealthKit` lap length).
    pub pool_length: Option<Length>,
    /// Laps, oldest first.
    pub laps: Vec<Lap>,
}

/// One heart rate measurement.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HeartRateSample {
    /// When it was measured.
    pub time: Timestamp,
    /// The rate.
    pub rate: HeartRate,
}

/// Heart rate measurements over an interval. Health Connect groups
/// several in one record; each `HealthKit` sample reads as a series of
/// one.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HeartRateSeries {
    /// Span the samples fall in.
    pub interval: Interval,
    /// The measurements, oldest first.
    pub samples: Vec<HeartRateSample>,
}

/// A body weight measurement.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MassSample {
    /// When it was measured.
    pub time: Timestamp,
    /// The weight. Health Connect accepts up to 1000 kg.
    pub mass: Mass,
}

/// A body fat measurement.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BodyFatSample {
    /// When it was measured.
    pub time: Timestamp,
    /// Share of body mass that is fat.
    pub proportion: Proportion,
}

/// A height measurement.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HeightSample {
    /// When it was measured.
    pub time: Timestamp,
    /// The height. Health Connect accepts up to 3 m.
    pub height: Length,
}

/// Steps taken over an interval.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StepCount {
    /// When the steps were taken.
    pub interval: Interval,
    /// How many.
    pub count: u64,
}

/// Active energy burned over an interval.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EnergyBurned {
    /// When it was burned.
    pub interval: Interval,
    /// How much.
    pub energy: Energy,
}

/// What a stretch of sleep was.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum SleepStageKind {
    /// Not stated.
    #[default]
    Unspecified,
    /// Awake during the session.
    Awake,
    /// In bed, not necessarily asleep (`HealthKit` `inBed`).
    InBed,
    /// Out of bed (Health Connect).
    OutOfBed,
    /// Asleep, stage not known.
    Asleep,
    /// Light or core sleep.
    Light,
    /// Deep sleep.
    Deep,
    /// REM sleep.
    Rem,
}

/// One stage of a sleep session.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SleepStage {
    /// When it lasted.
    pub interval: Interval,
    /// What it was.
    pub kind: SleepStageKind,
}

/// A sleep session. Health Connect stores sessions with their stages;
/// each `HealthKit` sleep sample reads as a session of one stage.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SleepSession {
    /// When it took place.
    pub interval: Interval,
    /// A title (Health Connect).
    pub title: Option<String>,
    /// Stages, oldest first; may be empty.
    pub stages: Vec<SleepStage>,
}

/// How heavy a menstrual flow was.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum FlowLevel {
    /// Flow without a level.
    #[default]
    Unspecified,
    /// Light.
    Light,
    /// Medium.
    Medium,
    /// Heavy.
    Heavy,
}

/// A menstrual flow observation.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FlowSample {
    /// When it was observed.
    pub time: Timestamp,
    /// How heavy.
    pub level: FlowLevel,
    /// The first day of a cycle (`HealthKit` metadata); always false on
    /// Health Connect, which records periods as [`PeriodSpan`]s.
    pub cycle_start: bool,
}

/// A menstruation period (Health Connect).
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PeriodSpan {
    /// When the period lasted.
    pub interval: Interval,
}

/// The payload of a record, one variant per [`RecordKind`].
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RecordData {
    /// See [`RecordKind::Workout`].
    Workout(WorkoutSession),
    /// See [`RecordKind::HeartRate`].
    HeartRate(HeartRateSeries),
    /// See [`RecordKind::RestingHeartRate`].
    RestingHeartRate(HeartRateSample),
    /// See [`RecordKind::BodyMass`].
    BodyMass(MassSample),
    /// See [`RecordKind::BodyFat`].
    BodyFat(BodyFatSample),
    /// See [`RecordKind::Height`].
    Height(HeightSample),
    /// See [`RecordKind::Steps`].
    Steps(StepCount),
    /// See [`RecordKind::ActiveEnergy`].
    ActiveEnergy(EnergyBurned),
    /// See [`RecordKind::Sleep`].
    Sleep(SleepSession),
    /// See [`RecordKind::MenstrualFlow`].
    MenstrualFlow(FlowSample),
    /// See [`RecordKind::MenstrualPeriod`].
    MenstrualPeriod(PeriodSpan),
}

impl RecordData {
    /// The kind of record this payload belongs to.
    #[must_use]
    pub const fn kind(&self) -> RecordKind {
        match self {
            Self::Workout(_) => RecordKind::Workout,
            Self::HeartRate(_) => RecordKind::HeartRate,
            Self::RestingHeartRate(_) => RecordKind::RestingHeartRate,
            Self::BodyMass(_) => RecordKind::BodyMass,
            Self::BodyFat(_) => RecordKind::BodyFat,
            Self::Height(_) => RecordKind::Height,
            Self::Steps(_) => RecordKind::Steps,
            Self::ActiveEnergy(_) => RecordKind::ActiveEnergy,
            Self::Sleep(_) => RecordKind::Sleep,
            Self::MenstrualFlow(_) => RecordKind::MenstrualFlow,
            Self::MenstrualPeriod(_) => RecordKind::MenstrualPeriod,
        }
    }

    /// The span the record covers; a point in time for measurements.
    #[must_use]
    pub const fn interval(&self) -> Interval {
        const fn at(time: Timestamp) -> Interval {
            Interval {
                start: time,
                end: time,
            }
        }
        match self {
            Self::Workout(w) => w.interval,
            Self::HeartRate(s) => s.interval,
            Self::RestingHeartRate(s) => at(s.time),
            Self::BodyMass(s) => at(s.time),
            Self::BodyFat(s) => at(s.time),
            Self::Height(s) => at(s.time),
            Self::Steps(s) => s.interval,
            Self::ActiveEnergy(s) => s.interval,
            Self::Sleep(s) => s.interval,
            Self::MenstrualFlow(s) => at(s.time),
            Self::MenstrualPeriod(s) => s.interval,
        }
    }
}

/// The platform's identifier of a stored record: the Health Connect
/// record id or the `HealthKit` sample UUID.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RecordId {
    /// The identifier as the platform prints it.
    pub value: String,
}

/// The app's own identifier of a record it writes.
///
/// Health Connect `clientRecordId`, `HealthKit` `HKMetadataKeySyncIdentifier`. Writing
/// again under the same id replaces the record when the version is
/// higher, so exports are idempotent; reading it back marks the app's
/// own records.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClientRecordId {
    /// 1 to [`ClientRecordId::MAX_LEN`] bytes of UTF-8, no control
    /// characters and no `#`: the plugin stores the extra records one
    /// record needs (a workout's energy and distance, one `HealthKit`
    /// sample per heart rate measurement) under `<id>#<part>`, and reports
    /// the part before the first `#` when reading back.
    pub value: String,
}

impl ClientRecordId {
    /// Longest accepted id, in bytes.
    pub const MAX_LEN: usize = 256;

    /// `value` as an id, without checks; [`NewRecord::validate`] checks.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
        }
    }

    /// The separator of the plugin's per-part ids, refused in client ids.
    pub const PART_SEPARATOR: char = '#';

    /// Whether the id is non-empty, short enough and free of control
    /// characters and of [`PART_SEPARATOR`](Self::PART_SEPARATOR).
    #[must_use]
    pub fn is_valid(&self) -> bool {
        !self.value.is_empty()
            && self.value.len() <= Self::MAX_LEN
            && !self
                .value
                .chars()
                .any(|c| c.is_control() || c == Self::PART_SEPARATOR)
    }
}

/// How a record came to be.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum RecordingMethod {
    /// Not stated.
    #[default]
    Unspecified,
    /// Typed in by the user (`HealthKit` `HKMetadataKeyWasUserEntered`).
    Manual,
    /// Recorded while the user tracked an activity.
    Active,
    /// Recorded in the background by a device.
    Automatic,
}

/// The app that wrote a record.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceApp {
    /// Android package name or iOS bundle identifier.
    pub id: String,
}

/// A stored record as read back.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HealthRecord {
    /// The platform's id.
    pub id: RecordId,
    /// The app that wrote it.
    pub source: SourceApp,
    /// Written by this app (same package / bundle id). Re-imports of the
    /// app's own exports are recognised by this flag and `client_id`.
    pub own: bool,
    /// The writer's id, when it set one.
    pub client_id: Option<ClientRecordId>,
    /// The writer's version of it.
    pub client_version: Option<u64>,
    /// How it came to be.
    pub recording: RecordingMethod,
    /// Offset of local time from UTC at its start, in seconds, when known.
    pub zone_offset_seconds: Option<i32>,
    /// The payload.
    pub data: RecordData,
}

/// A record to write.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NewRecord {
    /// The app's id for it. Writing the same id again replaces the record
    /// when `client_version` is higher, and leaves it otherwise.
    pub client_id: ClientRecordId,
    /// Version of the record under `client_id`; raise it on every change.
    /// At most `i64::MAX` (Health Connect stores a signed long).
    pub client_version: u64,
    /// How it came to be.
    pub recording: RecordingMethod,
    /// Offset of local time from UTC, in seconds (Health Connect zone
    /// offset, `HealthKit` time zone metadata); `None` uses the device's.
    pub zone_offset_seconds: Option<i32>,
    /// The payload.
    pub data: RecordData,
}

/// Largest `zone_offset_seconds` either platform accepts (±18 h).
const MAX_ZONE_OFFSET_SECONDS: i32 = 18 * 3_600;

impl NewRecord {
    /// A record under `client_id`, version 1, recorded manually, in the
    /// device's time zone.
    #[must_use]
    pub const fn new(client_id: ClientRecordId, data: RecordData) -> Self {
        Self {
            client_id,
            client_version: 1,
            recording: RecordingMethod::Manual,
            zone_offset_seconds: None,
            data,
        }
    }

    /// Check what both platforms would refuse, before a round trip.
    ///
    /// # Errors
    ///
    /// The first [`RecordProblem`] found.
    pub fn validate(&self) -> Result<(), RecordProblem> {
        if !self.client_id.is_valid() {
            return Err(RecordProblem::ClientId);
        }
        if i64::try_from(self.client_version).is_err() {
            return Err(RecordProblem::ClientVersion);
        }
        if let Some(offset) = self.zone_offset_seconds
            && offset.unsigned_abs() > MAX_ZONE_OFFSET_SECONDS.unsigned_abs()
        {
            return Err(RecordProblem::ZoneOffset);
        }
        if !self.data.interval().is_valid() {
            return Err(RecordProblem::Interval);
        }
        self.validate_data()
    }

    fn validate_data(&self) -> Result<(), RecordProblem> {
        const MAX_MASS: Mass = Mass::from_grams(1_000_000);
        const MAX_HEIGHT: Length = Length::from_millimeters(3_000);
        let rate_ok = |rate: HeartRate| (1..=300).contains(&rate.beats_per_minute);
        let within = |inner: Interval, outer: Interval| {
            inner.is_valid() && inner.start >= outer.start && inner.end <= outer.end
        };
        match &self.data {
            RecordData::Workout(w) => {
                if w.laps.iter().any(|lap| !within(lap.interval, w.interval)) {
                    return Err(RecordProblem::Lap);
                }
            }
            RecordData::HeartRate(series) => {
                if series.samples.is_empty() {
                    return Err(RecordProblem::NoSamples);
                }
                for sample in &series.samples {
                    if !rate_ok(sample.rate) {
                        return Err(RecordProblem::HeartRate);
                    }
                    if !within(
                        Interval {
                            start: sample.time,
                            end: sample.time,
                        },
                        series.interval,
                    ) {
                        return Err(RecordProblem::SampleTime);
                    }
                }
            }
            RecordData::RestingHeartRate(sample) if !rate_ok(sample.rate) => {
                return Err(RecordProblem::HeartRate);
            }
            RecordData::BodyMass(sample) if sample.mass > MAX_MASS => {
                return Err(RecordProblem::Mass);
            }
            RecordData::BodyFat(sample) if sample.proportion > Proportion::WHOLE => {
                return Err(RecordProblem::Proportion);
            }
            RecordData::Height(sample) if sample.height > MAX_HEIGHT => {
                return Err(RecordProblem::Height);
            }
            RecordData::Sleep(session) => {
                if session
                    .stages
                    .iter()
                    .any(|stage| !within(stage.interval, session.interval))
                {
                    return Err(RecordProblem::Stage);
                }
            }
            RecordData::RestingHeartRate(_)
            | RecordData::BodyMass(_)
            | RecordData::BodyFat(_)
            | RecordData::Height(_)
            | RecordData::Steps(_)
            | RecordData::ActiveEnergy(_)
            | RecordData::MenstrualFlow(_)
            | RecordData::MenstrualPeriod(_) => {}
        }
        Ok(())
    }
}

/// What [`NewRecord::validate`] found wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RecordProblem {
    /// The client id is empty, too long or holds control characters or `#`.
    ClientId,
    /// The client version is above `i64::MAX`.
    ClientVersion,
    /// The zone offset is beyond ±18 hours.
    ZoneOffset,
    /// The record's interval ends before it starts.
    Interval,
    /// A lap lies outside its workout.
    Lap,
    /// A heart rate series has no samples.
    NoSamples,
    /// A sample lies outside its series.
    SampleTime,
    /// A heart rate is outside 1..=300 bpm.
    HeartRate,
    /// A body mass is above 1000 kg.
    Mass,
    /// A proportion is above 100 %.
    Proportion,
    /// A height is above 3 m.
    Height,
    /// A sleep stage lies outside its session.
    Stage,
}

impl std::fmt::Display for RecordProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::ClientId => "client id must be 1 to 256 bytes without control characters or '#'",
            Self::ClientVersion => "client version must not exceed i64::MAX",
            Self::ZoneOffset => "zone offset must be within ±18 hours",
            Self::Interval => "interval ends before it starts",
            Self::Lap => "a lap lies outside its workout",
            Self::NoSamples => "a heart rate series needs at least one sample",
            Self::SampleTime => "a heart rate sample lies outside its series",
            Self::HeartRate => "heart rate must be 1 to 300 bpm",
            Self::Mass => "body mass must not exceed 1000 kg",
            Self::Proportion => "proportion must not exceed 100 %",
            Self::Height => "height must not exceed 3 m",
            Self::Stage => "a sleep stage lies outside its session",
        })
    }
}

impl std::error::Error for RecordProblem {}
