//! Units, validation, wire round trips and calls through the runtime.

use std::collections::BTreeMap;
use std::sync::Mutex;

use istmo_health::{
    ActivityType, Availability, Change, ChangesPage, ChangesRequest, ClientRecordId, DeleteRequest,
    Energy, Health, HealthClient, HealthError, HealthHost, HealthRecord, HeartRate,
    HeartRateSample, HeartRateSeries, Interval, Lap, Length, Mass, MassSample, NewRecord,
    Permission, PermissionState, PermissionStatus, Proportion, ReadPage, ReadRequest, RecordData,
    RecordId, RecordKind, RecordProblem, RecordingMethod, SleepSession, SleepStage, SleepStageKind,
    SourceApp, SyncAnchor, Timestamp, UnavailableHealth, WorkoutSession, WrittenRecord,
};

const fn at(ms: i64) -> Timestamp {
    Timestamp::from_unix_millis(ms)
}

const fn span(start: i64, end: i64) -> Interval {
    Interval::new(at(start), at(end)).expect("valid span")
}

fn workout() -> WorkoutSession {
    WorkoutSession {
        activity: ActivityType::PoolSwimming,
        interval: span(1_000, 61_000),
        title: Some("Pool".to_owned()),
        notes: None,
        energy: Some(Energy::from_kilocalories(250.0)),
        distance: Some(Length::from_meters(1_500.0)),
        average_heart_rate: None,
        max_heart_rate: None,
        swim_strokes: Some(600),
        pool_length: Some(Length::from_meters(25.0)),
        laps: vec![Lap {
            interval: span(1_000, 31_000),
            length: Some(Length::from_meters(25.0)),
        }],
    }
}

#[test]
fn units_convert_and_round() {
    assert_eq!(Mass::from_kilograms(72.4567).grams, 72_457);
    assert!((Mass::from_grams(72_500).kilograms() - 72.5).abs() < f64::EPSILON);
    assert_eq!(Energy::from_kilocalories(1.0).joules, 4_184);
    assert!((Energy::from_joules(8_368).kilocalories() - 2.0).abs() < 1e-9);
    assert_eq!(Length::from_meters(1.755).millimeters, 1_755);
    assert_eq!(Proportion::from_percent(18.25).basis_points, 1_825);
    assert_eq!(Proportion::from_percent(250.0), Proportion::WHOLE);
    assert_eq!(Mass::from_kilograms(-3.0).grams, 0);
    assert_eq!(Mass::from_kilograms(f64::NAN).grams, 0);
}

#[test]
fn timestamps_round_trip_system_time() {
    for ms in [0_i64, 1_700_000_000_123, -86_400_000] {
        let ts = at(ms);
        assert_eq!(Timestamp::from(ts.to_system_time()), ts);
    }
    assert!(Interval::new(at(10), at(5)).is_none());
    assert_eq!(span(0, 1_500).duration().as_millis(), 1_500);
}

#[test]
fn validation_catches_what_the_platforms_refuse() {
    let ok = NewRecord::new(ClientRecordId::new("w-1"), RecordData::Workout(workout()));
    assert_eq!(ok.validate(), Ok(()));

    let mut bad = ok.clone();
    bad.client_id = ClientRecordId::new("");
    assert_eq!(bad.validate(), Err(RecordProblem::ClientId));
    bad.client_id = ClientRecordId::new("w-1#energy");
    assert_eq!(bad.validate(), Err(RecordProblem::ClientId));

    let mut bad = ok.clone();
    bad.client_version = u64::MAX;
    assert_eq!(bad.validate(), Err(RecordProblem::ClientVersion));

    let mut bad = ok;
    bad.zone_offset_seconds = Some(19 * 3_600);
    assert_eq!(bad.validate(), Err(RecordProblem::ZoneOffset));

    let mut w = workout();
    w.laps[0].interval = span(0, 2_000);
    let bad = NewRecord::new(ClientRecordId::new("w-1"), RecordData::Workout(w));
    assert_eq!(bad.validate(), Err(RecordProblem::Lap));

    let heart = |bpm| {
        NewRecord::new(
            ClientRecordId::new("hr"),
            RecordData::HeartRate(HeartRateSeries {
                interval: span(0, 10),
                samples: vec![HeartRateSample {
                    time: at(5),
                    rate: HeartRate::from_beats_per_minute(bpm),
                }],
            }),
        )
    };
    assert_eq!(heart(72).validate(), Ok(()));
    assert_eq!(heart(0).validate(), Err(RecordProblem::HeartRate));

    let heavy = NewRecord::new(
        ClientRecordId::new("m"),
        RecordData::BodyMass(MassSample {
            time: at(0),
            mass: Mass::from_kilograms(1_000.5),
        }),
    );
    assert_eq!(heavy.validate(), Err(RecordProblem::Mass));

    let sleep = NewRecord::new(
        ClientRecordId::new("s"),
        RecordData::Sleep(SleepSession {
            interval: span(0, 100),
            title: None,
            stages: vec![SleepStage {
                interval: span(50, 150),
                kind: SleepStageKind::Deep,
            }],
        }),
    );
    assert_eq!(sleep.validate(), Err(RecordProblem::Stage));
}

#[test]
fn records_round_trip_the_wire() {
    let record = HealthRecord {
        id: RecordId {
            value: "6a1e".to_owned(),
        },
        source: SourceApp {
            id: "dev.example.myos".to_owned(),
        },
        own: true,
        client_id: Some(ClientRecordId::new("w-1")),
        client_version: Some(3),
        recording: RecordingMethod::Manual,
        zone_offset_seconds: Some(-4 * 3_600),
        data: RecordData::Workout(workout()),
    };
    let page = ChangesPage {
        changes: vec![Change::Upserted(record)],
        anchor: SyncAnchor {
            bytes: vec![1, 2, 3],
        },
        has_more: false,
    };
    let bytes = istmo_core::codec::encode(&page).expect("encode");
    let (decoded, _) = istmo_core::codec::decode::<ChangesPage>(&bytes).expect("decode");
    assert_eq!(decoded, page);
}

#[test]
fn plugin_error_payload_decodes_to_typed_error() {
    for err in [
        HealthError::PermissionDenied(Permission::Write(RecordKind::BodyMass)),
        HealthError::NotAvailable(Availability::UpdateRequired),
        HealthError::AnchorExpired,
    ] {
        let bytes = istmo_core::codec::encode(&err).expect("encode");
        assert_eq!(
            HealthError::from(istmo_core::IstmoError::PluginError { bytes }),
            err
        );
    }
}

/// An in-memory store with the write semantics both platforms document:
/// a client id is replaced only by a higher version.
#[derive(Default)]
struct Store {
    records: Mutex<BTreeMap<String, (u64, NewRecord)>>,
    next_id: Mutex<u32>,
}

impl Health for Store {
    async fn availability(&self) -> Availability {
        Availability::Available
    }

    async fn open_provider(&self) -> Result<(), HealthError> {
        Ok(())
    }

    async fn permission_status(
        &self,
        permissions: Vec<Permission>,
    ) -> Result<Vec<PermissionStatus>, HealthError> {
        Ok(permissions
            .into_iter()
            .map(|permission| PermissionStatus {
                permission,
                state: PermissionState::Granted,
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
        Err(HealthError::Unsupported)
    }

    async fn changes(&self, _request: ChangesRequest) -> Result<ChangesPage, HealthError> {
        Err(HealthError::Unsupported)
    }

    async fn write(&self, records: Vec<NewRecord>) -> Result<Vec<WrittenRecord>, HealthError> {
        let mut store = self.records.lock().unwrap();
        let mut next = self.next_id.lock().unwrap();
        Ok(records
            .into_iter()
            .map(|record| {
                let key = record.client_id.value.clone();
                let id = match store.get(&key) {
                    Some((id, stored)) if stored.client_version >= record.client_version => *id,
                    _ => {
                        *next += 1;
                        let id = u64::from(*next);
                        store.insert(key, (id, record.clone()));
                        id
                    }
                };
                WrittenRecord {
                    client_id: record.client_id,
                    id: RecordId {
                        value: id.to_string(),
                    },
                }
            })
            .collect())
    }

    async fn delete(&self, request: DeleteRequest) -> Result<(), HealthError> {
        let ids: Vec<String> = request.client_ids.into_iter().map(|id| id.value).collect();
        self.records
            .lock()
            .unwrap()
            .retain(|key, _| !ids.contains(key));
        Ok(())
    }
}

#[test]
fn writes_go_through_the_runtime_and_stay_idempotent() {
    let rt = istmo_core::Runtime::mock().runtime;
    rt.register_host(HealthHost::new(Store::default()));
    let client = HealthClient::from_runtime(&rt).expect("client");
    let weight = |grams, version| NewRecord {
        client_version: version,
        ..NewRecord::new(
            ClientRecordId::new("weight-2026-12-22"),
            RecordData::BodyMass(MassSample {
                time: at(1_766_400_000_000),
                mass: Mass::from_grams(grams),
            }),
        )
    };
    pollster::block_on(async {
        let first = client
            .write_checked(vec![weight(72_000, 1)])
            .await
            .expect("first write");
        let again = client
            .write_checked(vec![weight(72_000, 1)])
            .await
            .expect("same version");
        assert_eq!(first, again, "a repeated export keeps the stored record");
        let newer = client
            .write_checked(vec![weight(71_800, 2)])
            .await
            .expect("newer version");
        assert_ne!(newer[0].id, first[0].id);

        let refused = client
            .write_checked(vec![weight(2_000_000, 3)])
            .await
            .expect_err("over 1000 kg");
        assert_eq!(refused, HealthError::from(RecordProblem::Mass));

        assert_eq!(
            client
                .permission_state(Permission::Read(RecordKind::Workout))
                .await
                .expect("state"),
            PermissionState::Granted
        );
        client
            .delete(DeleteRequest {
                kind: RecordKind::BodyMass,
                client_ids: vec![ClientRecordId::new("weight-2026-12-22")],
            })
            .await
            .expect("delete");
    });
}

#[test]
fn unavailable_backend_reports_unsupported() {
    let rt = istmo_core::Runtime::mock().runtime;
    rt.register_host(HealthHost::new(UnavailableHealth));
    let client = HealthClient::from_runtime(&rt).expect("client");
    pollster::block_on(async {
        assert_eq!(
            client.availability().await.expect("availability"),
            Availability::Unsupported
        );
        assert_eq!(
            client
                .permission_state(Permission::ReadHistory)
                .await
                .expect("state"),
            PermissionState::Unsupported
        );
        let err = client
            .changes(ChangesRequest {
                kind: RecordKind::Steps,
                anchor: None,
                since: None,
                limit: 0,
            })
            .await
            .map_err(HealthError::from)
            .expect_err("no store");
        assert_eq!(err, HealthError::NotAvailable(Availability::Unsupported));
    });
}
