import Foundation

// The part of App Intents that generated intents and the runner use.

public protocol IntentResult: Sendable {}
public protocol ReturnsValue<Value>: IntentResult { associatedtype Value }
public protocol ProvidesDialog: IntentResult {}

public struct ValueResult<Value>: ReturnsValue, @unchecked Sendable {}
public struct DialogResult: ProvidesDialog {}

extension IntentResult {
    public static func result<Value>(value: Value) -> Self where Self == ValueResult<Value> { ValueResult() }
    public static func result(dialog: IntentDialog) -> Self where Self == DialogResult { DialogResult() }
}

public struct IntentDialog: ExpressibleByStringInterpolation, Sendable {
    public init(stringLiteral value: String) {}
}

public struct IntentDescription: ExpressibleByStringInterpolation, Sendable {
    public init(stringLiteral value: String) {}
    public init(_ description: LocalizedStringResource) {}
}

public enum IntentAuthenticationPolicy: Sendable {
    case alwaysAllowed, requiresAuthentication, requiresLocalDeviceAuthentication
}

public protocol AppIntent: Sendable {
    associatedtype PerformResult: IntentResult
    static var title: LocalizedStringResource { get }
    static var description: IntentDescription? { get }
    static var openAppWhenRun: Bool { get }
    static var authenticationPolicy: IntentAuthenticationPolicy { get }
    init()
    func perform() async throws -> PerformResult
}

extension AppIntent {
    public typealias Parameter = IntentParameter
    public static var description: IntentDescription? { nil }

    public func requestConfirmation(dialog: IntentDialog) async throws {}
    public func requestConfirmation<Result: IntentResult>(result: Result) async throws {}
}

@propertyWrapper
public final class IntentParameter<Value>: @unchecked Sendable {
    public var wrappedValue: Value {
        get { fatalError() }
        set {}
    }
    public init(title: LocalizedStringResource, description: LocalizedStringResource? = nil) {}
}

public struct TypeDisplayRepresentation: Sendable {
    public init(name: LocalizedStringResource) {}
}

public struct DisplayRepresentation: Sendable {
    public init(title: LocalizedStringResource) {}
}

public protocol AppEnum: RawRepresentable, Hashable, Sendable where RawValue: LosslessStringConvertible {
    static var typeDisplayRepresentation: TypeDisplayRepresentation { get }
    static var caseDisplayRepresentations: [Self: DisplayRepresentation] { get }
}

/// Of UniformTypeIdentifiers, which App Intents brings along.
public struct UTType: Sendable {
    public var preferredMIMEType: String? { nil }
}

public struct IntentFile: Sendable {
    public init(fileURL: URL, filename: String?, type: UTType?) {}
    public var data: Data { Data() }
    public var filename: String { "" }
    public var type: UTType? { nil }
}
