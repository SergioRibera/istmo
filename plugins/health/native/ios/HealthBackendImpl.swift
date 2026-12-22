import Foundation
import HealthKit
import IstmoRuntime

/// Reference backend for `istmo.health` on top of HealthKit.
///
/// * Permissions: `requestAuthorization(toShare:read:)`; write status from
///   `authorizationStatus(for:)`, read status from
///   `getRequestStatusForAuthorization` (HealthKit never discloses read
///   grants: an asked-for read reports `undisclosed`).
/// * Change feed: `HKAnchoredObjectQuery`, the `HKQueryAnchor` archived
///   with `NSKeyedArchiver` into the opaque `SyncAnchor` the app stores.
/// * Writes: samples and `HKWorkoutBuilder` workouts carrying
///   `HKMetadataKeySyncIdentifier` / `HKMetadataKeySyncVersion`. HealthKit
///   documents only that a higher version replaces a stored object, so
///   records whose stored version is the same or higher are skipped before
///   the save and their stored id is returned.
///
/// iOS has no menstruation period record (a flow sample carries the cycle
/// start) and no history limit (`readHistory` is always granted).
public final class HealthBackendImpl: HealthBackend, @unchecked Sendable {
    private let store = HKHealthStore()

    public init() {}

    // MARK: availability and permissions

    public func availability() async throws -> Health.Availability {
        HKHealthStore.isHealthDataAvailable() ? .available : .unsupported
    }

    public func open_provider() async throws {
        throw Health.HealthError.unsupported
    }

    public func permission_status(permissions: [Health.Permission]) async throws -> [Health.PermissionStatus] {
        try ensureAvailable()
        var out: [Health.PermissionStatus] = []
        for permission in permissions {
            out.append(Health.PermissionStatus(permission: permission, state: try await state(of: permission)))
        }
        return out
    }

    public func request_permissions(permissions: [Health.Permission]) async throws -> [Health.PermissionStatus] {
        try ensureAvailable()
        var share = Set<HKSampleType>()
        var read = Set<HKObjectType>()
        for permission in permissions {
            switch permission {
            case .read(let kind):
                if let type = HealthTypes.sampleType(kind) { read.insert(type) }
            case .write(let kind):
                if let type = HealthTypes.sampleType(kind) { share.insert(type) }
            case .readHistory:
                break
            }
        }
        if !share.isEmpty || !read.isEmpty {
            try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
                store.requestAuthorization(toShare: share, read: read) { _, error in
                    if let error = error {
                        cont.resume(throwing: HealthErrors.map(error, permission: nil))
                    } else {
                        cont.resume()
                    }
                }
            }
        }
        return try await permission_status(permissions: permissions)
    }

    private func state(of permission: Health.Permission) async throws -> Health.PermissionState {
        switch permission {
        case .readHistory:
            return .granted
        case .write(let kind):
            guard let type = HealthTypes.sampleType(kind) else { return .unsupported }
            switch store.authorizationStatus(for: type) {
            case .sharingAuthorized: return .granted
            case .sharingDenied: return .denied
            case .notDetermined: return .notDetermined
            @unknown default: return .notDetermined
            }
        case .read(let kind):
            guard let type = HealthTypes.sampleType(kind) else { return .unsupported }
            let status: HKAuthorizationRequestStatus = try await withCheckedThrowingContinuation { cont in
                store.getRequestStatusForAuthorization(toShare: [], read: [type]) { status, error in
                    if let error = error {
                        cont.resume(throwing: HealthErrors.map(error, permission: permission))
                    } else {
                        cont.resume(returning: status)
                    }
                }
            }
            switch status {
            case .unnecessary: return .undisclosed
            case .shouldRequest, .unknown: return .notDetermined
            @unknown default: return .notDetermined
            }
        }
    }

    private func ensureAvailable() throws {
        if !HKHealthStore.isHealthDataAvailable() {
            throw Health.HealthError.notAvailable(.unsupported)
        }
    }

    private func type(for kind: Health.RecordKind) throws -> HKSampleType {
        guard let type = HealthTypes.sampleType(kind) else {
            throw Health.HealthError.unsupportedKind(kind)
        }
        return type
    }

    // MARK: reading

    public func read(request: Health.ReadRequest) async throws -> Health.ReadPage {
        try ensureAvailable()
        let type = try type(for: request.kind)
        let offset = try request.page.map { try Tokens.offset(from: $0.bytes) } ?? 0
        let limit = Tokens.pageSize(request.limit)
        let predicate = HKQuery.predicateForSamples(
            withStart: Convert.date(request.interval.start),
            end: Convert.date(request.interval.end),
            options: []
        )
        // HealthKit pages by limit only: fetch through the end of this page
        // and drop what earlier pages returned.
        let samples = try await query(type, predicate: predicate, limit: offset + limit + 1)
        let page = samples.dropFirst(offset).prefix(limit)
        let records = page.compactMap { Convert.record($0, kind: request.kind) }
        let more = samples.count > offset + limit
        return Health.ReadPage(
            records: records,
            next: more ? Health.PageToken(bytes: Tokens.offsetToken(offset + limit)) : nil
        )
    }

    private func query(_ type: HKSampleType, predicate: NSPredicate?, limit: Int) async throws -> [HKSample] {
        try await withCheckedThrowingContinuation { (cont: CheckedContinuation<[HKSample], Error>) in
            let sort = [NSSortDescriptor(key: HKSampleSortIdentifierStartDate, ascending: true)]
            let query = HKSampleQuery(sampleType: type, predicate: predicate, limit: limit, sortDescriptors: sort) { _, samples, error in
                if let error = error {
                    cont.resume(throwing: HealthErrors.map(error, permission: nil))
                } else {
                    cont.resume(returning: samples ?? [])
                }
            }
            store.execute(query)
        }
    }

    // MARK: change feed

    public func changes(request: Health.ChangesRequest) async throws -> Health.ChangesPage {
        try ensureAvailable()
        let type = try type(for: request.kind)
        let anchor = try request.anchor.map { try Tokens.anchor(from: $0.bytes) }
        let predicate = (anchor == nil ? request.since : nil).map {
            HKQuery.predicateForSamples(withStart: Convert.date($0), end: nil, options: [])
        }
        let limit = Tokens.pageSize(request.limit)
        let kind = request.kind
        let (samples, deleted, next): ([HKSample], [HKDeletedObject], HKQueryAnchor?) =
            try await withCheckedThrowingContinuation { cont in
                let query = HKAnchoredObjectQuery(type: type, predicate: predicate, anchor: anchor, limit: limit) {
                    _, samples, deleted, next, error in
                    if let error = error {
                        cont.resume(throwing: HealthErrors.map(error, permission: .read(kind)))
                    } else {
                        cont.resume(returning: (samples ?? [], deleted ?? [], next))
                    }
                }
                store.execute(query)
            }
        guard let next = next else {
            throw Health.HealthError.backend("HealthKit returned no anchor")
        }
        var changes: [Health.Change] = samples.compactMap { sample in
            Convert.record(sample, kind: kind).map { .upserted($0) }
        }
        for object in deleted {
            let syncId = (object.metadata?[HKMetadataKeySyncIdentifier] as? String).map(Convert.clientId)
            changes.append(.deleted(Health.DeletedRecord(
                id: Health.RecordId(value: object.uuid.uuidString),
                clientId: syncId.map { Health.ClientRecordId(value: $0) }
            )))
        }
        return Health.ChangesPage(
            changes: changes,
            anchor: Health.SyncAnchor(bytes: try Tokens.anchorToken(next)),
            hasMore: samples.count + deleted.count >= limit
        )
    }

    // MARK: writing

    public func write(records: [Health.NewRecord]) async throws -> [Health.WrittenRecord] {
        try ensureAvailable()
        // Stored versions per kind, to skip records that would not replace.
        var stored: [Health.RecordKind: [String: (UUID, UInt64)]] = [:]
        for kind in Set(records.map { Convert.kind($0.data) }) {
            let ids = records.filter { Convert.kind($0.data) == kind }.map { $0.clientId.value }
            stored[kind] = try await storedVersions(try type(for: kind), ids: ids)
        }
        var written: [Health.WrittenRecord] = []
        var samples: [HKObject] = []
        var pending: [(Health.ClientRecordId, Health.RecordKind)] = []
        for record in records {
            let kind = Convert.kind(record.data)
            if let (uuid, version) = stored[kind]?[record.clientId.value], version >= record.clientVersion {
                written.append(Health.WrittenRecord(clientId: record.clientId, id: Health.RecordId(value: uuid.uuidString)))
                continue
            }
            if case .workout(let workout) = record.data {
                let uuid = try await saveWorkout(workout, record: record)
                written.append(Health.WrittenRecord(clientId: record.clientId, id: Health.RecordId(value: uuid.uuidString)))
            } else {
                samples.append(contentsOf: try Convert.samples(record))
                pending.append((record.clientId, kind))
            }
        }
        if !samples.isEmpty {
            try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
                store.save(samples) { _, error in
                    if let error = error {
                        cont.resume(throwing: HealthErrors.map(error, permission: nil))
                    } else {
                        cont.resume()
                    }
                }
            }
            for kind in Set(pending.map { $0.1 }) {
                let ids = pending.filter { $0.1 == kind }.map { $0.0.value }
                let now = try await storedVersions(try type(for: kind), ids: ids)
                for (clientId, recordKind) in pending where recordKind == kind {
                    guard let (uuid, _) = now[clientId.value] else { continue }
                    written.append(Health.WrittenRecord(clientId: clientId, id: Health.RecordId(value: uuid.uuidString)))
                }
            }
        }
        return written
    }

    /// Stored sample id and sync version per sync identifier among `ids`.
    private func storedVersions(_ type: HKSampleType, ids: [String]) async throws -> [String: (UUID, UInt64)] {
        let predicate = HKQuery.predicateForObjects(withMetadataKey: HKMetadataKeySyncIdentifier, allowedValues: ids)
        var out: [String: (UUID, UInt64)] = [:]
        for sample in try await query(type, predicate: predicate, limit: HKObjectQueryNoLimit) {
            guard let id = sample.metadata?[HKMetadataKeySyncIdentifier] as? String else { continue }
            let version = (sample.metadata?[HKMetadataKeySyncVersion] as? NSNumber)?.uint64Value ?? 0
            if let current = out[id], current.1 >= version { continue }
            out[id] = (sample.uuid, version)
        }
        return out
    }

    private func saveWorkout(_ workout: Health.WorkoutSession, record: Health.NewRecord) async throws -> UUID {
        let configuration = HKWorkoutConfiguration()
        configuration.activityType = Convert.activity(workout.activity)
        switch workout.activity {
        case .poolSwimming:
            configuration.swimmingLocationType = .pool
            if let pool = workout.poolLength {
                configuration.lapLength = HKQuantity(unit: .meter(), doubleValue: Convert.meters(pool))
            }
        case .openWaterSwimming:
            configuration.swimmingLocationType = .openWater
        case .other, .running, .walking, .hiking, .cycling, .strengthTraining, .weightlifting,
             .calisthenics, .highIntensityIntervalTraining, .yoga, .pilates, .stretching, .rowing,
             .elliptical, .stairClimbing, .dancing, .boxing, .martialArts:
            break
        }
        let builder = HKWorkoutBuilder(healthStore: store, configuration: configuration, device: nil)
        let start = Convert.date(workout.interval.start)
        let end = Convert.date(workout.interval.end)
        try await step { builder.beginCollection(withStart: start, completion: $0) }
        let related = Convert.workoutSamples(workout, record: record, canWrite: { [store] type in
            store.authorizationStatus(for: type) == .sharingAuthorized
        })
        if !related.isEmpty {
            try await step { builder.add(related, completion: $0) }
        }
        let laps = workout.laps.map { lap -> HKWorkoutEvent in
            let interval = DateInterval(start: Convert.date(lap.interval.start), end: Convert.date(lap.interval.end))
            let metadata: [String: Any]? = lap.length.map {
                [HKMetadataKeyLapLength: HKQuantity(unit: .meter(), doubleValue: Convert.meters($0))]
            }
            return HKWorkoutEvent(type: .lap, dateInterval: interval, metadata: metadata)
        }
        if !laps.isEmpty {
            try await step { builder.addWorkoutEvents(laps, completion: $0) }
        }
        var metadata = Convert.metadata(record)
        // Not documented to be written from the configuration: set here so
        // the location and pool length read back.
        if configuration.swimmingLocationType != .unknown {
            metadata[HKMetadataKeySwimmingLocationType] = NSNumber(value: configuration.swimmingLocationType.rawValue)
        }
        if let pool = configuration.lapLength {
            metadata[HKMetadataKeyLapLength] = pool
        }
        let finalMetadata = metadata
        try await step { builder.addMetadata(finalMetadata, completion: $0) }
        try await step { builder.endCollection(withEnd: end, completion: $0) }
        let saved: HKWorkout? = try await withCheckedThrowingContinuation { cont in
            builder.finishWorkout { workout, error in
                if let error = error {
                    cont.resume(throwing: HealthErrors.map(error, permission: .write(.workout)))
                } else {
                    cont.resume(returning: workout)
                }
            }
        }
        guard let saved = saved else { throw Health.HealthError.deviceLocked }
        return saved.uuid
    }

    /// Await one completion-handler step of a workout builder.
    private func step(_ body: (@escaping @Sendable (Bool, Error?) -> Void) -> Void) async throws {
        try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
            body { _, error in
                if let error = error {
                    cont.resume(throwing: HealthErrors.map(error, permission: .write(.workout)))
                } else {
                    cont.resume()
                }
            }
        }
    }

    // MARK: deleting

    public func delete(request: Health.DeleteRequest) async throws {
        try ensureAvailable()
        let type = try type(for: request.kind)
        guard !request.clientIds.isEmpty else { return }
        let ids = request.clientIds.map { $0.value }
        var types: [HKSampleType] = [type]
        if request.kind == .workout {
            // The energy, distance and stroke samples a workout was written with.
            types.append(contentsOf: HealthTypes.workoutSampleTypes())
        }
        // Every part of a record carries its client id under `recordKey`.
        let predicate = HKQuery.predicateForObjects(withMetadataKey: Convert.recordKey, allowedValues: ids)
        let kind = request.kind
        for (index, sampleType) in types.enumerated() {
            try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
                store.deleteObjects(of: sampleType, predicate: predicate) { _, _, error in
                    // Only the record's own type must succeed: a workout's
                    // energy or distance type may not be writable.
                    if let error = error, index == 0 {
                        cont.resume(throwing: HealthErrors.map(error, permission: .write(kind)))
                    } else {
                        cont.resume()
                    }
                }
            }
        }
    }
}

// MARK: - type lookups

enum HealthTypes {
    static func quantity(_ id: HKQuantityTypeIdentifier) -> HKQuantityType? {
        if #available(iOS 15, *) {
            return HKQuantityType(id)
        }
        return HKObjectType.quantityType(forIdentifier: id)
    }

    static func category(_ id: HKCategoryTypeIdentifier) -> HKCategoryType? {
        if #available(iOS 15, *) {
            return HKCategoryType(id)
        }
        return HKObjectType.categoryType(forIdentifier: id)
    }

    static func sampleType(_ kind: Health.RecordKind) -> HKSampleType? {
        switch kind {
        case .workout: return HKObjectType.workoutType()
        case .heartRate: return quantity(.heartRate)
        case .restingHeartRate: return quantity(.restingHeartRate)
        case .bodyMass: return quantity(.bodyMass)
        case .bodyFat: return quantity(.bodyFatPercentage)
        case .height: return quantity(.height)
        case .steps: return quantity(.stepCount)
        case .activeEnergy: return quantity(.activeEnergyBurned)
        case .sleep: return category(.sleepAnalysis)
        case .menstrualFlow: return category(.menstrualFlow)
        case .menstrualPeriod: return nil
        }
    }

    /// Quantity types a workout may be written with.
    static func workoutSampleTypes() -> [HKSampleType] {
        [
            quantity(.activeEnergyBurned), quantity(.distanceWalkingRunning),
            quantity(.distanceCycling), quantity(.distanceSwimming), quantity(.swimmingStrokeCount),
        ].compactMap { $0 }
    }

    /// The distance type HealthKit uses for an activity.
    static func distanceType(_ activity: Health.ActivityType) -> HKQuantityType? {
        switch activity {
        case .cycling: return quantity(.distanceCycling)
        case .poolSwimming, .openWaterSwimming: return quantity(.distanceSwimming)
        default: return quantity(.distanceWalkingRunning)
        }
    }
}

// MARK: - errors

enum HealthErrors {
    static func map(_ error: Error, permission: Health.Permission?) -> Error {
        if error is Health.HealthError { return error }
        guard let hk = error as? HKError else {
            return Health.HealthError.backend(error.localizedDescription)
        }
        switch hk.code {
        case .errorHealthDataUnavailable: return Health.HealthError.notAvailable(.unsupported)
        case .errorHealthDataRestricted: return Health.HealthError.notAvailable(.restricted)
        case .errorDatabaseInaccessible: return Health.HealthError.deviceLocked
        case .errorAuthorizationDenied, .errorAuthorizationNotDetermined:
            if let permission = permission { return Health.HealthError.permissionDenied(permission) }
            return Health.HealthError.backend(hk.localizedDescription)
        case .errorInvalidArgument: return Health.HealthError.invalidRecord(hk.localizedDescription)
        default: return Health.HealthError.backend(hk.localizedDescription)
        }
    }
}

// MARK: - opaque tokens

enum Tokens {
    /// First byte of every token: lets a later format refuse old bytes.
    static let version: UInt8 = 1

    static func pageSize(_ limit: UInt32) -> Int {
        limit == 0 ? 1000 : Int(limit)
    }

    static func anchorToken(_ anchor: HKQueryAnchor) throws -> Data {
        var out = Data([version])
        out.append(try NSKeyedArchiver.archivedData(withRootObject: anchor, requiringSecureCoding: true))
        return out
    }

    static func anchor(from bytes: Data) throws -> HKQueryAnchor {
        guard let archived = payload(bytes) else { throw Health.HealthError.invalidAnchor }
        guard let anchor = try? NSKeyedUnarchiver.unarchivedObject(ofClass: HKQueryAnchor.self, from: archived) else {
            throw Health.HealthError.invalidAnchor
        }
        return anchor
    }

    /// The bytes after the version byte, or nil for another version.
    static func payload(_ bytes: Data) -> Data? {
        guard bytes.count >= 1, bytes[bytes.startIndex] == version else { return nil }
        return bytes.subdata(in: (bytes.startIndex + 1) ..< bytes.endIndex)
    }

    static func offsetToken(_ offset: Int) -> Data {
        var out = Data([version])
        let value = UInt64(offset)
        for shift in stride(from: 56, through: 0, by: -8) {
            out.append(UInt8(truncatingIfNeeded: value >> UInt64(shift)))
        }
        return out
    }

    static func offset(from bytes: Data) throws -> Int {
        guard bytes.count == 9, let payload = payload(bytes) else { throw Health.HealthError.invalidAnchor }
        let value = payload.reduce(UInt64(0)) { ($0 << 8) | UInt64($1) }
        guard value <= UInt64(Int.max) else { throw Health.HealthError.invalidAnchor }
        return Int(value)
    }
}

// MARK: - conversions

enum Convert {
    static let bpm = HKUnit.count().unitDivided(by: HKUnit.minute())

    /// Metadata key carrying the client id on every sample a record was
    /// written as (the sync identifiers of its parts differ).
    static let recordKey = "IstmoHealthClientRecordId"

    /// The client id a sync identifier belongs to: the part before the
    /// first `#` (client ids never hold one).
    static func clientId(_ syncId: String) -> String {
        String(syncId.split(separator: "#", maxSplits: 1, omittingEmptySubsequences: false).first ?? "")
    }

    static func date(_ time: Health.Timestamp) -> Date {
        Date(timeIntervalSince1970: Double(time.unixMillis) / 1000)
    }

    static func timestamp(_ date: Date) -> Health.Timestamp {
        Health.Timestamp(unixMillis: Int64((date.timeIntervalSince1970 * 1000).rounded()))
    }

    static func interval(_ start: Date, _ end: Date) -> Health.Interval {
        Health.Interval(start: timestamp(start), end: timestamp(end))
    }

    static func meters(_ length: Health.Length) -> Double {
        Double(length.millimeters) / 1000
    }

    /// Non-negative and rounded; HealthKit quantities are never negative.
    static func count(_ value: Double) -> UInt64 {
        value.isFinite && value > 0 ? UInt64(value.rounded()) : 0
    }

    static func length(_ q: HKQuantity) -> Health.Length {
        Health.Length(millimeters: count(q.doubleValue(for: .meter()) * 1000))
    }

    static func energy(_ q: HKQuantity) -> Health.Energy {
        Health.Energy(joules: count(q.doubleValue(for: .joule())))
    }

    static func rate(_ q: HKQuantity) -> Health.HeartRate {
        Health.HeartRate(beatsPerMinute: UInt16(min(count(q.doubleValue(for: bpm)), UInt64(UInt16.max))))
    }

    static func kind(_ data: Health.RecordData) -> Health.RecordKind {
        switch data {
        case .workout: return .workout
        case .heartRate: return .heartRate
        case .restingHeartRate: return .restingHeartRate
        case .bodyMass: return .bodyMass
        case .bodyFat: return .bodyFat
        case .height: return .height
        case .steps: return .steps
        case .activeEnergy: return .activeEnergy
        case .sleep: return .sleep
        case .menstrualFlow: return .menstrualFlow
        case .menstrualPeriod: return .menstrualPeriod
        }
    }

    // MARK: read

    static func record(_ sample: HKSample, kind: Health.RecordKind) -> Health.HealthRecord? {
        guard let data = data(sample, kind: kind) else { return nil }
        let metadata = sample.metadata ?? [:]
        let source = sample.sourceRevision.source.bundleIdentifier
        let syncId = (metadata[HKMetadataKeySyncIdentifier] as? String).map(clientId)
        let version = (metadata[HKMetadataKeySyncVersion] as? NSNumber)?.uint64Value
        let manual = (metadata[HKMetadataKeyWasUserEntered] as? NSNumber)?.boolValue ?? false
        let zone = (metadata[HKMetadataKeyTimeZone] as? String).flatMap { TimeZone(identifier: $0) }
        return Health.HealthRecord(
            id: Health.RecordId(value: sample.uuid.uuidString),
            source: Health.SourceApp(id: source),
            own: source == HKSource.default().bundleIdentifier,
            clientId: syncId.map { Health.ClientRecordId(value: $0) },
            clientVersion: syncId == nil ? nil : version,
            recording: manual ? .manual : .unspecified,
            zoneOffsetSeconds: zone.map { Int32($0.secondsFromGMT(for: sample.startDate)) },
            data: data
        )
    }

    static func data(_ sample: HKSample, kind: Health.RecordKind) -> Health.RecordData? {
        let time = timestamp(sample.startDate)
        let span = interval(sample.startDate, sample.endDate)
        if let workout = sample as? HKWorkout {
            return .workout(session(workout))
        }
        if let q = sample as? HKQuantitySample {
            switch kind {
            case .heartRate:
                return .heartRate(Health.HeartRateSeries(
                    interval: span,
                    samples: [Health.HeartRateSample(time: time, rate: rate(q.quantity))]
                ))
            case .restingHeartRate:
                return .restingHeartRate(Health.HeartRateSample(time: time, rate: rate(q.quantity)))
            case .bodyMass:
                return .bodyMass(Health.MassSample(time: time, mass: Health.Mass(grams: count(q.quantity.doubleValue(for: .gram())))))
            case .bodyFat:
                let points = min(count(q.quantity.doubleValue(for: .percent()) * 10_000), 10_000)
                return .bodyFat(Health.BodyFatSample(time: time, proportion: Health.Proportion(basisPoints: UInt16(points))))
            case .height:
                return .height(Health.HeightSample(time: time, height: length(q.quantity)))
            case .steps:
                return .steps(Health.StepCount(interval: span, count: count(q.quantity.doubleValue(for: .count()))))
            case .activeEnergy:
                return .activeEnergy(Health.EnergyBurned(interval: span, energy: energy(q.quantity)))
            default:
                return nil
            }
        }
        if let c = sample as? HKCategorySample {
            switch kind {
            case .sleep:
                return .sleep(Health.SleepSession(
                    interval: span,
                    title: nil,
                    stages: [Health.SleepStage(interval: span, kind: sleepStage(c.value))]
                ))
            case .menstrualFlow:
                let start = (c.metadata?[HKMetadataKeyMenstrualCycleStart] as? NSNumber)?.boolValue ?? false
                return .menstrualFlow(Health.FlowSample(time: time, level: flowLevel(c.value), cycleStart: start))
            default:
                return nil
            }
        }
        return nil
    }

    static func session(_ w: HKWorkout) -> Health.WorkoutSession {
        let activity = activityType(w)
        var energy: Health.Energy?
        var distance: Health.Length?
        var average: Health.HeartRate?
        var maximum: Health.HeartRate?
        var strokes: UInt64?
        if #available(iOS 16, *) {
            if let type = HealthTypes.quantity(.activeEnergyBurned), let sum = w.statistics(for: type)?.sumQuantity() {
                energy = Convert.energy(sum)
            }
            if let type = HealthTypes.distanceType(activity), let sum = w.statistics(for: type)?.sumQuantity() {
                distance = length(sum)
            }
            if let type = HealthTypes.quantity(.heartRate), let stats = w.statistics(for: type) {
                average = stats.averageQuantity().map(rate)
                maximum = stats.maximumQuantity().map(rate)
            }
            if let type = HealthTypes.quantity(.swimmingStrokeCount), let sum = w.statistics(for: type)?.sumQuantity() {
                strokes = count(sum.doubleValue(for: .count()))
            }
        } else {
            energy = w.totalEnergyBurned.map(Convert.energy)
            distance = w.totalDistance.map(length)
            strokes = w.totalSwimmingStrokeCount.map { count($0.doubleValue(for: .count())) }
        }
        let laps: [Health.Lap] = (w.workoutEvents ?? []).filter { $0.type == .lap }.map { event in
            let lapLength = event.metadata?[HKMetadataKeyLapLength] as? HKQuantity
            return Health.Lap(
                interval: interval(event.dateInterval.start, event.dateInterval.end),
                length: lapLength.map(length)
            )
        }
        let pool = w.metadata?[HKMetadataKeyLapLength] as? HKQuantity
        return Health.WorkoutSession(
            activity: activity,
            interval: interval(w.startDate, w.endDate),
            title: nil,
            notes: nil,
            energy: energy,
            distance: distance,
            averageHeartRate: average,
            maxHeartRate: maximum,
            swimStrokes: strokes,
            poolLength: pool.map(length),
            laps: laps
        )
    }

    static func activityType(_ w: HKWorkout) -> Health.ActivityType {
        switch w.workoutActivityType {
        case .running: return .running
        case .walking: return .walking
        case .hiking: return .hiking
        case .cycling: return .cycling
        case .swimming:
            let location = (w.metadata?[HKMetadataKeySwimmingLocationType] as? NSNumber)?.intValue
            return location == HKWorkoutSwimmingLocationType.openWater.rawValue ? .openWaterSwimming : .poolSwimming
        case .traditionalStrengthTraining: return .strengthTraining
        case .functionalStrengthTraining, .coreTraining: return .calisthenics
        case .highIntensityIntervalTraining: return .highIntensityIntervalTraining
        case .yoga: return .yoga
        case .pilates: return .pilates
        case .flexibility: return .stretching
        case .rowing: return .rowing
        case .elliptical: return .elliptical
        case .stairClimbing: return .stairClimbing
        case .socialDance, .cardioDance: return .dancing
        case .boxing: return .boxing
        case .martialArts: return .martialArts
        default: return .other
        }
    }

    static func activity(_ type: Health.ActivityType) -> HKWorkoutActivityType {
        switch type {
        case .other: return .other
        case .running: return .running
        case .walking: return .walking
        case .hiking: return .hiking
        case .cycling: return .cycling
        case .poolSwimming, .openWaterSwimming: return .swimming
        // HealthKit has one type for weights; weightlifting reads back as
        // strength training.
        case .strengthTraining, .weightlifting: return .traditionalStrengthTraining
        case .calisthenics: return .functionalStrengthTraining
        case .highIntensityIntervalTraining: return .highIntensityIntervalTraining
        case .yoga: return .yoga
        case .pilates: return .pilates
        case .stretching: return .flexibility
        case .rowing: return .rowing
        case .elliptical: return .elliptical
        case .stairClimbing: return .stairClimbing
        case .dancing: return .cardioDance
        case .boxing: return .boxing
        case .martialArts: return .martialArts
        }
    }

    static func sleepStage(_ value: Int) -> Health.SleepStageKind {
        if value == HKCategoryValueSleepAnalysis.inBed.rawValue { return .inBed }
        if value == HKCategoryValueSleepAnalysis.awake.rawValue { return .awake }
        if #available(iOS 16, *) {
            switch value {
            case HKCategoryValueSleepAnalysis.asleepCore.rawValue: return .light
            case HKCategoryValueSleepAnalysis.asleepDeep.rawValue: return .deep
            case HKCategoryValueSleepAnalysis.asleepREM.rawValue: return .rem
            case HKCategoryValueSleepAnalysis.asleepUnspecified.rawValue: return .asleep
            default: return .unspecified
            }
        }
        // Before iOS 16 the only sleep value besides in bed and awake is
        // `asleep` (raw value 1, `asleepUnspecified` since).
        return value == 1 ? .asleep : .unspecified
    }

    static func sleepValue(_ kind: Health.SleepStageKind) -> Int {
        if #available(iOS 16, *) {
            switch kind {
            case .light: return HKCategoryValueSleepAnalysis.asleepCore.rawValue
            case .deep: return HKCategoryValueSleepAnalysis.asleepDeep.rawValue
            case .rem: return HKCategoryValueSleepAnalysis.asleepREM.rawValue
            default: break
            }
        }
        switch kind {
        case .awake: return HKCategoryValueSleepAnalysis.awake.rawValue
        case .inBed, .outOfBed, .unspecified: return HKCategoryValueSleepAnalysis.inBed.rawValue
        case .asleep, .light, .deep, .rem: return 1
        }
    }

    static func flowLevel(_ value: Int) -> Health.FlowLevel {
        switch value {
        case HKCategoryValueMenstrualFlow.light.rawValue: return .light
        case HKCategoryValueMenstrualFlow.medium.rawValue: return .medium
        case HKCategoryValueMenstrualFlow.heavy.rawValue: return .heavy
        default: return .unspecified
        }
    }

    static func flowValue(_ level: Health.FlowLevel) -> Int {
        switch level {
        case .unspecified: return HKCategoryValueMenstrualFlow.unspecified.rawValue
        case .light: return HKCategoryValueMenstrualFlow.light.rawValue
        case .medium: return HKCategoryValueMenstrualFlow.medium.rawValue
        case .heavy: return HKCategoryValueMenstrualFlow.heavy.rawValue
        }
    }

    // MARK: write

    static func metadata(_ record: Health.NewRecord, suffix: String = "") -> [String: Any] {
        var metadata: [String: Any] = [
            HKMetadataKeySyncIdentifier: record.clientId.value + suffix,
            HKMetadataKeySyncVersion: NSNumber(value: record.clientVersion),
            recordKey: record.clientId.value,
        ]
        if record.recording == .manual {
            metadata[HKMetadataKeyWasUserEntered] = NSNumber(value: true)
        }
        let zone = record.zoneOffsetSeconds.flatMap { TimeZone(secondsFromGMT: Int($0)) } ?? TimeZone.current
        metadata[HKMetadataKeyTimeZone] = zone.identifier
        return metadata
    }

    static func samples(_ record: Health.NewRecord) throws -> [HKObject] {
        let meta = metadata(record)
        func quantity(_ id: HKQuantityTypeIdentifier, _ q: HKQuantity, _ start: Date, _ end: Date) throws -> HKObject {
            guard let type = HealthTypes.quantity(id) else { throw Health.HealthError.unsupportedKind(kind(record.data)) }
            return HKQuantitySample(type: type, quantity: q, start: start, end: end, metadata: meta)
        }
        func category(_ id: HKCategoryTypeIdentifier, _ value: Int, _ start: Date, _ end: Date, _ extra: [String: Any] = [:]) throws -> HKObject {
            guard let type = HealthTypes.category(id) else { throw Health.HealthError.unsupportedKind(kind(record.data)) }
            return HKCategorySample(type: type, value: value, start: start, end: end, metadata: meta.merging(extra) { a, _ in a })
        }
        switch record.data {
        case .workout:
            return []
        case .heartRate(let series):
            // One sample per measurement, each with the record's sync id
            // plus its index so a replacement replaces every measurement.
            return try series.samples.enumerated().map { index, s in
                guard let type = HealthTypes.quantity(.heartRate) else { throw Health.HealthError.unsupportedKind(.heartRate) }
                var m = metadata(record, suffix: index == 0 ? "" : "#\(index)")
                m[HKMetadataKeySyncVersion] = NSNumber(value: record.clientVersion)
                let at = date(s.time)
                return HKQuantitySample(type: type, quantity: HKQuantity(unit: bpm, doubleValue: Double(s.rate.beatsPerMinute)), start: at, end: at, metadata: m)
            }
        case .restingHeartRate(let s):
            return [try quantity(.restingHeartRate, HKQuantity(unit: bpm, doubleValue: Double(s.rate.beatsPerMinute)), date(s.time), date(s.time))]
        case .bodyMass(let s):
            return [try quantity(.bodyMass, HKQuantity(unit: .gram(), doubleValue: Double(s.mass.grams)), date(s.time), date(s.time))]
        case .bodyFat(let s):
            return [try quantity(.bodyFatPercentage, HKQuantity(unit: .percent(), doubleValue: Double(s.proportion.basisPoints) / 10_000), date(s.time), date(s.time))]
        case .height(let s):
            return [try quantity(.height, HKQuantity(unit: .meter(), doubleValue: meters(s.height)), date(s.time), date(s.time))]
        case .steps(let s):
            return [try quantity(.stepCount, HKQuantity(unit: .count(), doubleValue: Double(s.count)), date(s.interval.start), date(s.interval.end))]
        case .activeEnergy(let s):
            return [try quantity(.activeEnergyBurned, HKQuantity(unit: .joule(), doubleValue: Double(s.energy.joules)), date(s.interval.start), date(s.interval.end))]
        case .sleep(let session):
            let stages = session.stages.isEmpty
                ? [Health.SleepStage(interval: session.interval, kind: .asleep)]
                : session.stages
            return try stages.enumerated().map { index, stage in
                guard let type = HealthTypes.category(.sleepAnalysis) else { throw Health.HealthError.unsupportedKind(.sleep) }
                let m = metadata(record, suffix: index == 0 ? "" : "#\(index)")
                return HKCategorySample(type: type, value: sleepValue(stage.kind), start: date(stage.interval.start), end: date(stage.interval.end), metadata: m)
            }
        case .menstrualFlow(let s):
            return [try category(.menstrualFlow, flowValue(s.level), date(s.time), date(s.time), [HKMetadataKeyMenstrualCycleStart: NSNumber(value: s.cycleStart)])]
        case .menstrualPeriod:
            throw Health.HealthError.unsupportedKind(.menstrualPeriod)
        }
    }

    /// Energy, distance and stroke samples written with a workout, each
    /// only when its type may be written.
    static func workoutSamples(_ w: Health.WorkoutSession, record: Health.NewRecord, canWrite: (HKSampleType) -> Bool) -> [HKSample] {
        let start = date(w.interval.start)
        let end = date(w.interval.end)
        var out: [HKSample] = []
        func add(_ type: HKQuantityType?, _ q: HKQuantity, _ suffix: String) {
            guard let type = type, canWrite(type) else { return }
            out.append(HKQuantitySample(type: type, quantity: q, start: start, end: end, metadata: metadata(record, suffix: suffix)))
        }
        if let energy = w.energy {
            add(HealthTypes.quantity(.activeEnergyBurned), HKQuantity(unit: .joule(), doubleValue: Double(energy.joules)), "#energy")
        }
        if let distance = w.distance {
            add(HealthTypes.distanceType(w.activity), HKQuantity(unit: .meter(), doubleValue: meters(distance)), "#distance")
        }
        if let strokes = w.swimStrokes {
            add(HealthTypes.quantity(.swimmingStrokeCount), HKQuantity(unit: .count(), doubleValue: Double(strokes)), "#strokes")
        }
        return out
    }
}
