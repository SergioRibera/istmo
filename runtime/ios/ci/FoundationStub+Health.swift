// Numbers, predicates, archiving and date spans the health native backend
// uses with HealthKit.

public extension NSNumber {
    convenience init(value: Bool) { self.init() }
    convenience init(value: Int) { self.init() }
    convenience init(value: UInt64) { self.init() }
    var uint64Value: UInt64 { 0 }
    var boolValue: Bool { false }
}

open class NSPredicate: NSObject, @unchecked Sendable {}

open class NSSortDescriptor: NSObject, @unchecked Sendable {
    public init(key: String?, ascending: Bool) {}
}

public protocol NSSecureCoding: AnyObject {}

open class NSKeyedArchiver: NSObject {
    open class func archivedData(withRootObject object: Any, requiringSecureCoding: Bool) throws -> Data { Data() }
}

open class NSKeyedUnarchiver: NSObject {
    public static func unarchivedObject<T: NSObject>(ofClass cls: T.Type, from data: Data) throws -> T? where T: NSSecureCoding {
        nil
    }
}

public struct DateInterval: Hashable, Sendable {
    public var start: Date
    public var end: Date
    public init(start: Date, end: Date) {
        self.start = start
        self.end = end
    }
}

public extension TimeZone {
    init?(secondsFromGMT seconds: Int) { self.init(identifier: "UTC") }
    var identifier: String { "UTC" }
}
