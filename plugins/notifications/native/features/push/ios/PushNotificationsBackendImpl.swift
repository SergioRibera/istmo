import Foundation
import IstmoRuntime

/// The APNs provider (cargo feature `push-apns`), found at run time by
/// its Objective-C name so this backend compiles without it.
protocol PushApnsProviding: AnyObject {
    func install()
    func status() -> PushNotifications.PushProviderStatus
    func register() async throws -> PushNotifications.PushRegistration
    func registration() -> PushNotifications.PushRegistration?
    func unregister() async
    func registrations() -> AsyncThrowingStream<PushNotifications.PushRegistrationEvent, Error>
    func messages() -> AsyncThrowingStream<PushNotifications.PushMessage, Error>
}

/// The iOS backend of `istmo.notifications.push`. With `push-apns` it is
/// APNs; without it every call answers `Unavailable(NoProviderCompiled)`
/// (an app that only ships Android push builds no APNs code).
public final class PushNotificationsBackendImpl: PushNotificationsBackend {
    private let apns: PushApnsProviding?

    public init() {
        apns = Self.findApns()
        // Before launch finishes: the delegate callbacks must be in place.
        apns?.install()
    }

    private static func findApns() -> PushApnsProviding? {
        #if canImport(ObjectiveC)
        guard let cls = NSClassFromString("IstmoPushApnsTransport") as? NSObject.Type else { return nil }
        return cls.init() as? PushApnsProviding
        #else
        return nil
        #endif
    }

    public func capabilities() async throws -> PushNotifications.PushCapabilities {
        PushNotifications.PushCapabilities(
            backend: "ios",
            providers: [apns?.status() ?? PushNotifications.PushProviderStatus(provider: .apns, availability: .notCompiled)],
            backgroundDelivery: apns != nil, distributors: [])
    }

    public func register(request: PushNotifications.PushRequest) async throws -> PushNotifications.PushRegistration {
        guard let apns = apns, request.providers.isEmpty || request.providers.contains(.apns) else {
            throw PushNotifications.PushError.unavailable(.noProviderCompiled)
        }
        return try await apns.register()
    }

    public func registration() async throws -> PushNotifications.PushRegistration? {
        apns?.registration()
    }

    public func unregister() async throws {
        await apns?.unregister()
    }

    public func registrations() -> AsyncThrowingStream<PushNotifications.PushRegistrationEvent, Error> {
        apns?.registrations() ?? AsyncThrowingStream { $0.finish() }
    }

    public func messages() -> AsyncThrowingStream<PushNotifications.PushMessage, Error> {
        apns?.messages() ?? AsyncThrowingStream { $0.finish() }
    }
}
