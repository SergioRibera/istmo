// Stand-in for the HealthKit surface the health native backend uses:
// store, authorization, sample / anchored queries, samples, workouts and
// their builder, metadata keys and errors. Signatures follow Apple's
// declarations; behaviour is empty.

import Foundation

open class HKObjectType: NSObject, @unchecked Sendable {
    public class func quantityType(forIdentifier identifier: HKQuantityTypeIdentifier) -> HKQuantityType? { nil }
    public class func categoryType(forIdentifier identifier: HKCategoryTypeIdentifier) -> HKCategoryType? { nil }
    public class func workoutType() -> HKWorkoutType { HKWorkoutType() }
}

extension HKObjectType: Hashable {
    public static func == (a: HKObjectType, b: HKObjectType) -> Bool { a === b }
    public func hash(into hasher: inout Hasher) { hasher.combine(ObjectIdentifier(self)) }
}

open class HKSampleType: HKObjectType, @unchecked Sendable {}

open class HKQuantityType: HKSampleType, @unchecked Sendable {
    public convenience init(_ identifier: HKQuantityTypeIdentifier) { self.init() }
}

open class HKCategoryType: HKSampleType, @unchecked Sendable {
    public convenience init(_ identifier: HKCategoryTypeIdentifier) { self.init() }
}

open class HKWorkoutType: HKSampleType, @unchecked Sendable {}

public struct HKQuantityTypeIdentifier: Hashable, Sendable {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }
    public static let heartRate = Self(rawValue: "HKQuantityTypeIdentifierHeartRate")
    public static let restingHeartRate = Self(rawValue: "HKQuantityTypeIdentifierRestingHeartRate")
    public static let bodyMass = Self(rawValue: "HKQuantityTypeIdentifierBodyMass")
    public static let bodyFatPercentage = Self(rawValue: "HKQuantityTypeIdentifierBodyFatPercentage")
    public static let height = Self(rawValue: "HKQuantityTypeIdentifierHeight")
    public static let stepCount = Self(rawValue: "HKQuantityTypeIdentifierStepCount")
    public static let activeEnergyBurned = Self(rawValue: "HKQuantityTypeIdentifierActiveEnergyBurned")
    public static let distanceWalkingRunning = Self(rawValue: "HKQuantityTypeIdentifierDistanceWalkingRunning")
    public static let distanceCycling = Self(rawValue: "HKQuantityTypeIdentifierDistanceCycling")
    public static let distanceSwimming = Self(rawValue: "HKQuantityTypeIdentifierDistanceSwimming")
    public static let swimmingStrokeCount = Self(rawValue: "HKQuantityTypeIdentifierSwimmingStrokeCount")
}

public struct HKCategoryTypeIdentifier: Hashable, Sendable {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }
    public static let sleepAnalysis = Self(rawValue: "HKCategoryTypeIdentifierSleepAnalysis")
    public static let menstrualFlow = Self(rawValue: "HKCategoryTypeIdentifierMenstrualFlow")
}

public enum HKMetricPrefix: Int, Sendable {
    case none = 0, milli = 7, kilo = 9
}

open class HKUnit: NSObject, @unchecked Sendable {
    public class func count() -> Self { Self() }
    public class func minute() -> Self { Self() }
    public class func gram() -> Self { Self() }
    public class func gramUnit(with prefix: HKMetricPrefix) -> Self { Self() }
    public class func meter() -> Self { Self() }
    public class func meterUnit(with prefix: HKMetricPrefix) -> Self { Self() }
    public class func percent() -> Self { Self() }
    public class func joule() -> Self { Self() }
    public class func kilocalorie() -> Self { Self() }
    public func unitDivided(by unit: HKUnit) -> HKUnit { HKUnit() }
    public required override init() {}
}

open class HKQuantity: NSObject, @unchecked Sendable {
    public init(unit: HKUnit, doubleValue value: Double) {}
    public func doubleValue(for unit: HKUnit) -> Double { 0 }
}

public final class HKSource: NSObject, @unchecked Sendable {
    public var bundleIdentifier: String { "" }
    public class func `default`() -> HKSource { HKSource() }
}

public final class HKSourceRevision: NSObject, @unchecked Sendable {
    public var source: HKSource { HKSource() }
}

open class HKObject: NSObject, @unchecked Sendable {
    public var uuid: UUID { UUID() }
    public var metadata: [String: Any]? { nil }
    public var sourceRevision: HKSourceRevision { HKSourceRevision() }
}

open class HKSample: HKObject, @unchecked Sendable {
    public var startDate: Date { Date() }
    public var endDate: Date { Date() }
}

open class HKQuantitySample: HKSample, @unchecked Sendable {
    public var quantity: HKQuantity { HKQuantity(unit: HKUnit(), doubleValue: 0) }
    public init(type: HKQuantityType, quantity: HKQuantity, start: Date, end: Date, metadata: [String: Any]?) {}
}

open class HKCategorySample: HKSample, @unchecked Sendable {
    public var value: Int { 0 }
    public init(type: HKCategoryType, value: Int, start: Date, end: Date, metadata: [String: Any]?) {}
}

public final class HKDeletedObject: NSObject, @unchecked Sendable {
    public var uuid: UUID { UUID() }
    public var metadata: [String: Any]? { nil }
}

public final class HKQueryAnchor: NSObject, NSSecureCoding, @unchecked Sendable {}

public enum HKWorkoutActivityType: UInt, Sendable {
    case boxing = 9, cycling = 13, elliptical = 16, functionalStrengthTraining = 20, hiking = 24,
         martialArts = 28, rowing = 35, running = 37, stairClimbing = 44, swimming = 46,
         traditionalStrengthTraining = 50, walking = 52, yoga = 57, coreTraining = 59,
         flexibility = 62, highIntensityIntervalTraining = 63, pilates = 66, cardioDance = 77,
         socialDance = 78, other = 3000
}

public enum HKWorkoutSwimmingLocationType: Int, Sendable {
    case unknown = 0, pool, openWater
}

public enum HKWorkoutEventType: Int, Sendable {
    case pause = 1, resume, lap, marker, motionPaused, motionResumed, segment, pauseOrResumeRequest
}

public final class HKWorkoutEvent: NSObject, @unchecked Sendable {
    public var type: HKWorkoutEventType { .lap }
    public var dateInterval: DateInterval { DateInterval(start: Date(), end: Date()) }
    public var metadata: [String: Any]? { nil }
    public convenience init(type: HKWorkoutEventType, dateInterval: DateInterval, metadata: [String: Any]?) {
        self.init()
    }
}

public final class HKStatistics: NSObject, @unchecked Sendable {
    public func sumQuantity() -> HKQuantity? { nil }
    public func averageQuantity() -> HKQuantity? { nil }
    public func maximumQuantity() -> HKQuantity? { nil }
}

public final class HKWorkout: HKSample, @unchecked Sendable {
    public var workoutActivityType: HKWorkoutActivityType { .other }
    public var workoutEvents: [HKWorkoutEvent]? { nil }
    public var totalEnergyBurned: HKQuantity? { nil }
    public var totalDistance: HKQuantity? { nil }
    public var totalSwimmingStrokeCount: HKQuantity? { nil }
    public func statistics(for quantityType: HKQuantityType) -> HKStatistics? { nil }
}

public final class HKWorkoutConfiguration: NSObject {
    public var activityType: HKWorkoutActivityType = .other
    public var swimmingLocationType: HKWorkoutSwimmingLocationType = .unknown
    public var lapLength: HKQuantity?
}

public final class HKDevice: NSObject, @unchecked Sendable {}

public final class HKWorkoutBuilder: NSObject, @unchecked Sendable {
    public init(healthStore: HKHealthStore, configuration: HKWorkoutConfiguration, device: HKDevice?) {}
    public func beginCollection(withStart startDate: Date, completion: @escaping @Sendable (Bool, (any Error)?) -> Void) {}
    public func add(_ samples: [HKSample], completion: @escaping @Sendable (Bool, (any Error)?) -> Void) {}
    public func addWorkoutEvents(_ workoutEvents: [HKWorkoutEvent], completion: @escaping @Sendable (Bool, (any Error)?) -> Void) {}
    public func addMetadata(_ metadata: [String: Any], completion: @escaping @Sendable (Bool, (any Error)?) -> Void) {}
    public func endCollection(withEnd endDate: Date, completion: @escaping @Sendable (Bool, (any Error)?) -> Void) {}
    public func finishWorkout(completion: @escaping @Sendable (HKWorkout?, (any Error)?) -> Void) {}
}

public enum HKCategoryValueSleepAnalysis: Int, Sendable {
    case inBed = 0, asleepUnspecified = 1, awake = 2, asleepCore = 3, asleepDeep = 4, asleepREM = 5
}

public enum HKCategoryValueMenstrualFlow: Int, Sendable {
    case unspecified = 1, light, medium, heavy, none
}

public enum HKAuthorizationStatus: Int, Sendable {
    case notDetermined = 0, sharingDenied, sharingAuthorized
}

public enum HKAuthorizationRequestStatus: Int, Sendable {
    case unknown = 0, shouldRequest, unnecessary
}

open class HKQuery: NSObject, @unchecked Sendable {
    public class func predicateForSamples(withStart startDate: Date?, end endDate: Date?, options: HKQueryOptions = []) -> NSPredicate {
        NSPredicate()
    }
    public class func predicateForObjects(withMetadataKey key: String, allowedValues: [Any]) -> NSPredicate { NSPredicate() }
}

public struct HKQueryOptions: OptionSet, Sendable {
    public let rawValue: UInt
    public init(rawValue: UInt) { self.rawValue = rawValue }
    public static let strictStartDate = HKQueryOptions(rawValue: 1)
    public static let strictEndDate = HKQueryOptions(rawValue: 2)
}

public let HKObjectQueryNoLimit: Int = 0
public let HKSampleSortIdentifierStartDate = "startDate"

public final class HKSampleQuery: HKQuery, @unchecked Sendable {
    public init(sampleType: HKSampleType, predicate: NSPredicate?, limit: Int, sortDescriptors: [NSSortDescriptor]?,
                resultsHandler: @escaping @Sendable (HKSampleQuery, [HKSample]?, (any Error)?) -> Void) {}
}

public final class HKAnchoredObjectQuery: HKQuery, @unchecked Sendable {
    public init(type: HKSampleType, predicate: NSPredicate?, anchor: HKQueryAnchor?, limit: Int,
                resultsHandler: @escaping @Sendable (HKAnchoredObjectQuery, [HKSample]?, [HKDeletedObject]?, HKQueryAnchor?, (any Error)?) -> Void) {}
}

public final class HKHealthStore: NSObject, @unchecked Sendable {
    public class func isHealthDataAvailable() -> Bool { false }
    public func requestAuthorization(toShare typesToShare: Set<HKSampleType>?, read typesToRead: Set<HKObjectType>?,
                                     completion: @escaping @Sendable (Bool, (any Error)?) -> Void) {}
    public func authorizationStatus(for type: HKObjectType) -> HKAuthorizationStatus { .notDetermined }
    public func getRequestStatusForAuthorization(toShare typesToShare: Set<HKSampleType>, read typesToRead: Set<HKObjectType>,
                                                 completion: @escaping @Sendable (HKAuthorizationRequestStatus, (any Error)?) -> Void) {}
    public func execute(_ query: HKQuery) {}
    public func save(_ objects: [HKObject], withCompletion completion: @escaping @Sendable (Bool, (any Error)?) -> Void) {}
    public func deleteObjects(of objectType: HKObjectType, predicate: NSPredicate,
                              withCompletion completion: @escaping @Sendable (Bool, Int, (any Error)?) -> Void) {}
}

public struct HKError: Error, Sendable {
    public enum Code: Int, Sendable {
        case errorHealthDataUnavailable = 1, errorHealthDataRestricted, errorInvalidArgument,
             errorAuthorizationDenied, errorAuthorizationNotDetermined, errorDatabaseInaccessible,
             errorUserCanceled, errorNoData = 11
    }
    public var code: Code { .errorNoData }
}

public let HKMetadataKeySyncIdentifier = "HKMetadataKeySyncIdentifier"
public let HKMetadataKeySyncVersion = "HKMetadataKeySyncVersion"
public let HKMetadataKeyWasUserEntered = "HKWasUserEntered"
public let HKMetadataKeyTimeZone = "HKTimeZone"
public let HKMetadataKeyLapLength = "HKLapLength"
public let HKMetadataKeySwimmingLocationType = "HKSwimmingLocationType"
public let HKMetadataKeyMenstrualCycleStart = "HKMenstrualCycleStart"
