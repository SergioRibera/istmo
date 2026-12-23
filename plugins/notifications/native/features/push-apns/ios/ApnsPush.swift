import Foundation
import IstmoRuntime
#if canImport(ObjectiveC)
import ObjectiveC
#endif
#if canImport(UIKit)
import UIKit
#endif
import UserNotifications

/// APNs for `istmo.notifications.push` (cargo feature `push-apns`).
///
/// * `register` calls `registerForRemoteNotifications` and answers with
///   the device token (lowercase hex) and its environment, read from the
///   embedded provisioning profile (`aps-environment`; App Store builds
///   carry none and use production, the simulator uses the sandbox).
/// * The `UIApplicationDelegate` callbacks are added to whatever delegate
///   the app sets (winit's in a Rust-driven app), as `IstmoDeepLinks`
///   does for URLs; an app whose delegate implements them itself forwards
///   to `IstmoPush`.
/// * Alerts are shown by the system with the category the server picked
///   (`istmo.push.public` / `.private` / `.secret`, registered here:
///   private and secret hide the text on a locked screen); taps reach the
///   responses lane through the notifications delegate (`istmo.id`,
///   `istmo.ud`, `istmo.url` are the keys it reads).
/// * Background pushes (`content-available`) reach `messages()`; the
///   system gets its completion 5 seconds after a subscriber received the
///   message, or after 25 seconds without one.
///
/// `PushNotificationsBackendImpl` finds it by its Objective-C name, so
/// the base backend compiles without this feature.
#if canImport(ObjectiveC)
@objc(IstmoPushApnsTransport)
final class PushApnsTransport: NSObject, PushApnsProviding {
    func install() {
        PushCenter.shared.install()
    }

    func status() -> PushNotifications.PushProviderStatus {
        PushNotifications.PushProviderStatus(
            provider: .apns, availability: PushCenter.apsEnvironment() == nil ? .notConfigured : .available)
    }

    func register() async throws -> PushNotifications.PushRegistration {
        try await PushCenter.shared.register()
    }

    func registration() -> PushNotifications.PushRegistration? {
        PushCenter.shared.current()
    }

    func unregister() async {
        await PushCenter.shared.unregister()
    }

    func registrations() -> AsyncThrowingStream<PushNotifications.PushRegistrationEvent, Error> {
        PushCenter.shared.registrationEvents()
    }

    func messages() -> AsyncThrowingStream<PushNotifications.PushMessage, Error> {
        PushCenter.shared.messageStream()
    }
}
#endif

/// Entry points for an app whose `UIApplicationDelegate` implements the
/// remote-notification callbacks itself (the plugin then cannot add
/// them): forward each one.
public enum IstmoPush {
    public static func didRegister(deviceToken: Data) {
        PushCenter.shared.didRegister(deviceToken)
    }

    public static func didFailToRegister(error: Error) {
        PushCenter.shared.didFail(error)
    }

    #if canImport(UIKit)
    public static func didReceiveRemoteNotification(
        _ userInfo: [AnyHashable: Any], completion: @escaping (UIBackgroundFetchResult) -> Void
    ) {
        PushCenter.shared.didReceiveRemote(userInfo) { completion($0 ? .newData : .noData) }
    }
    #endif
}

/// Process-wide push state.
final class PushCenter: @unchecked Sendable {
    static let shared = PushCenter()

    static let eventBacklog = 16
    static let messageBacklog = 32
    static let registerTimeoutSeconds = 30.0
    static let backgroundGraceSeconds = 5.0
    static let backgroundLimitSeconds = 25.0

    private let lock = NSLock()
    private var installed = false
    private var waiting: [UInt64: CheckedContinuation<Data, Error>] = [:]
    private var nextWaiter: UInt64 = 0
    private var nextSubscriber: UInt64 = 0
    private var eventSubscribers: [UInt64: AsyncThrowingStream<PushNotifications.PushRegistrationEvent, Error>.Continuation] = [:]
    private var events: [PushNotifications.PushRegistrationEvent] = []
    private var messageSubscribers: [UInt64: AsyncThrowingStream<PushNotifications.PushMessage, Error>.Continuation] = [:]
    private var messages: [PushNotifications.PushMessage] = []

    private let defaults = UserDefaults.standard
    private static let tokenKey = "istmo.push.token"
    private static let environmentKey = "istmo.push.environment"
    private static let registeredKey = "istmo.push.registered_ms"

    func install() {
        let first: Bool = lock.guarded {
            defer { installed = true }
            return !installed
        }
        guard first else { return }
        NotificationsPushHook.presented = { info in
            PushCenter.shared.deliver(PushPayload.message(userInfo: info, shown: true, receivedMs: nowMs()))
        }
        #if canImport(ObjectiveC) && os(iOS)
        PushCenter.swapDelegateSetter()
        #endif
        Task { await PushCenter.registerCategories() }
    }

    // MARK: registration

    /// `aps-environment` of the embedded provisioning profile; `nil` when
    /// a profile is embedded without it (the capability is missing).
    static func apsEnvironment() -> PushNotifications.PushEnvironment? {
        #if targetEnvironment(simulator)
        return .sandbox
        #else
        guard let url = Bundle.main.url(forResource: "embedded", withExtension: "mobileprovision") else {
            // App Store builds carry no profile.
            return .production
        }
        guard let data = try? Data(contentsOf: url) else { return nil }
        // A CMS envelope around an XML plist: the ASCII bytes hold the plist.
        let text = String(decoding: data.filter { $0 < 0x80 }, as: UTF8.self)
        guard let key = text.range(of: "<key>aps-environment</key>") else { return nil }
        let rest = text[key.upperBound...]
        guard let open = rest.range(of: "<string>"),
              let close = rest.range(of: "</string>", range: open.upperBound..<rest.endIndex)
        else { return nil }
        switch rest[open.upperBound..<close.lowerBound].trimmingCharacters(in: .whitespacesAndNewlines) {
        case "production": return .production
        case "development": return .sandbox
        default: return nil
        }
        #endif
    }

    func register() async throws -> PushNotifications.PushRegistration {
        guard let environment = Self.apsEnvironment() else {
            throw PushNotifications.PushError.notConfigured("aps-environment")
        }
        let token = try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Data, Error>) in
            let waiter: UInt64 = lock.guarded {
                nextWaiter += 1
                waiting[nextWaiter] = cont
                return nextWaiter
            }
            DispatchQueue.main.async {
                #if canImport(UIKit) && os(iOS)
                #if canImport(ObjectiveC)
                if let delegate = UIApplication.shared.delegate {
                    PushCenter.adopt(delegate)
                }
                #endif
                UIApplication.shared.registerForRemoteNotifications()
                #endif
            }
            DispatchQueue.global().asyncAfter(deadline: .now() + Self.registerTimeoutSeconds) {
                PushCenter.shared.fail(PushNotifications.PushError.platform(
                    PushNotifications.PlatformError(code: 0, message: "no answer from APNs")), only: waiter)
            }
        }
        let registration = PushNotifications.PushRegistration(
            provider: .apns, token: Self.hex(token), environment: environment, keys: nil, distributor: nil,
            temporary: false, registeredMs: nowMs())
        store(registration)
        return registration
    }

    func current() -> PushNotifications.PushRegistration? {
        guard let token = defaults.string(forKey: Self.tokenKey) else { return nil }
        let environment: PushNotifications.PushEnvironment =
            defaults.string(forKey: Self.environmentKey) == "sandbox" ? .sandbox : .production
        return PushNotifications.PushRegistration(
            provider: .apns, token: token, environment: environment, keys: nil, distributor: nil,
            temporary: false, registeredMs: Int64(defaults.integer(forKey: Self.registeredKey)))
    }

    /// Keeps the registration and reports it when the token changed.
    private func store(_ registration: PushNotifications.PushRegistration) {
        let previous = defaults.string(forKey: Self.tokenKey)
        defaults.set(registration.token, forKey: Self.tokenKey)
        defaults.set(registration.environment == .sandbox ? "sandbox" : "production", forKey: Self.environmentKey)
        defaults.set(Int(registration.registeredMs), forKey: Self.registeredKey)
        if previous != registration.token {
            emit(.changed(registration))
        }
    }

    func unregister() async {
        await MainActor.run {
            #if canImport(UIKit) && os(iOS)
            UIApplication.shared.unregisterForRemoteNotifications()
            #endif
        }
        let had = defaults.string(forKey: Self.tokenKey) != nil
        defaults.removeObject(forKey: Self.tokenKey)
        defaults.removeObject(forKey: Self.environmentKey)
        defaults.removeObject(forKey: Self.registeredKey)
        if had { emit(.removed(.apns)) }
    }

    func didRegister(_ token: Data) {
        let waiters: [CheckedContinuation<Data, Error>] = lock.guarded {
            defer { waiting.removeAll() }
            return Array(waiting.values)
        }
        if waiters.isEmpty, let environment = Self.apsEnvironment() {
            // A token the system handed over without a pending `register`
            // (the app registered at launch through its own delegate).
            store(PushNotifications.PushRegistration(
                provider: .apns, token: Self.hex(token), environment: environment, keys: nil,
                distributor: nil, temporary: false, registeredMs: nowMs()))
        }
        for waiter in waiters { waiter.resume(returning: token) }
    }

    func didFail(_ error: Error) {
        let pushError = PushNotifications.PushError.platform(
            PushNotifications.PlatformError(code: Int64((error as NSError).code), message: error.localizedDescription))
        emit(.failed(PushNotifications.PushFailure(provider: .apns, error: pushError)))
        fail(pushError)
    }

    /// Fails the pending registrations (only `waiter`, when given).
    fileprivate func fail(_ error: PushNotifications.PushError, only waiter: UInt64? = nil) {
        let waiters: [CheckedContinuation<Data, Error>] = lock.guarded {
            if let waiter = waiter {
                return waiting.removeValue(forKey: waiter).map { [$0] } ?? []
            }
            defer { waiting.removeAll() }
            return Array(waiting.values)
        }
        for waiter in waiters { waiter.resume(throwing: error) }
    }

    static func hex(_ data: Data) -> String {
        let digits = Array("0123456789abcdef")
        var out = ""
        for byte in data {
            out.append(digits[Int(byte >> 4)])
            out.append(digits[Int(byte & 0x0f)])
        }
        return out
    }

    /// The three categories the server names in `aps.category`, added to
    /// whatever the app and the notifications backend registered.
    static func registerCategories() async {
        let center = UNUserNotificationCenter.current()
        var categories = await center.notificationCategories()
        categories = categories.filter { !$0.identifier.hasPrefix("istmo.push.") }
        categories.insert(UNNotificationCategory(
            identifier: PushPayload.categoryPublic, actions: [], intentIdentifiers: [],
            options: [.hiddenPreviewsShowTitle, .hiddenPreviewsShowSubtitle]))
        for identifier in [PushPayload.categoryPrivate, PushPayload.categorySecret] {
            categories.insert(UNNotificationCategory(
                identifier: identifier, actions: [], intentIdentifiers: [],
                hiddenPreviewsBodyPlaceholder: "", options: []))
        }
        center.setNotificationCategories(categories)
    }

    // MARK: messages

    /// A background push. `done(true)` once a subscriber had it for a
    /// moment, `done(false)` when nobody subscribed in time.
    func didReceiveRemote(_ userInfo: [AnyHashable: Any], done: @escaping (Bool) -> Void) {
        let delivered = deliver(PushPayload.message(userInfo: userInfo, shown: false, receivedMs: nowMs()))
        if delivered {
            DispatchQueue.global().asyncAfter(deadline: .now() + Self.backgroundGraceSeconds) { done(true) }
            return
        }
        // Launched in the background: Rust subscribes once it runs.
        waitForSubscriber(remaining: Self.backgroundLimitSeconds, done: done)
    }

    private func waitForSubscriber(remaining: Double, done: @escaping (Bool) -> Void) {
        let subscribed: Bool = lock.guarded { !messageSubscribers.isEmpty }
        if subscribed {
            DispatchQueue.global().asyncAfter(deadline: .now() + Self.backgroundGraceSeconds) { done(true) }
        } else if remaining <= 0 {
            done(false)
        } else {
            DispatchQueue.global().asyncAfter(deadline: .now() + 1) {
                PushCenter.shared.waitForSubscriber(remaining: remaining - 1, done: done)
            }
        }
    }

    /// Hands `message` to the subscribers, or keeps it. Whether one had it.
    @discardableResult
    func deliver(_ message: PushNotifications.PushMessage) -> Bool {
        lock.guarded {
            if messageSubscribers.isEmpty {
                if messages.count == Self.messageBacklog { messages.removeFirst() }
                messages.append(message)
                return false
            }
            for cont in messageSubscribers.values { cont.yield(message) }
            return true
        }
    }

    private func emit(_ event: PushNotifications.PushRegistrationEvent) {
        lock.guarded {
            if eventSubscribers.isEmpty {
                if events.count == Self.eventBacklog { events.removeFirst() }
                events.append(event)
            } else {
                for cont in eventSubscribers.values { cont.yield(event) }
            }
        }
    }

    func registrationEvents() -> AsyncThrowingStream<PushNotifications.PushRegistrationEvent, Error> {
        AsyncThrowingStream(bufferingPolicy: .bufferingNewest(64)) { cont in
            let key: UInt64 = lock.guarded {
                nextSubscriber += 1
                for event in events { cont.yield(event) }
                events.removeAll()
                eventSubscribers[nextSubscriber] = cont
                return nextSubscriber
            }
            cont.onTermination = { _ in
                PushCenter.shared.lock.guarded { _ = PushCenter.shared.eventSubscribers.removeValue(forKey: key) }
            }
        }
    }

    func messageStream() -> AsyncThrowingStream<PushNotifications.PushMessage, Error> {
        AsyncThrowingStream(bufferingPolicy: .bufferingNewest(256)) { cont in
            let key: UInt64 = lock.guarded {
                nextSubscriber += 1
                for message in messages { cont.yield(message) }
                messages.removeAll()
                messageSubscribers[nextSubscriber] = cont
                return nextSubscriber
            }
            cont.onTermination = { _ in
                PushCenter.shared.lock.guarded { _ = PushCenter.shared.messageSubscribers.removeValue(forKey: key) }
            }
        }
    }
}

#if canImport(ObjectiveC) && canImport(UIKit) && os(iOS)
extension PushCenter {
    /// Swaps `UIApplication.delegate`'s setter once, so the callbacks are
    /// added to the delegate before UIKit records what it implements.
    /// Chains with `IstmoDeepLinks.install()`, which swaps the same setter.
    static func swapDelegateSetter() {
        guard
            let original = class_getInstanceMethod(UIApplication.self, #selector(setter: UIApplication.delegate)),
            let replacement = class_getInstanceMethod(
                UIApplication.self, #selector(UIApplication.istmo_push_setDelegate(_:)))
        else { return }
        method_exchangeImplementations(original, replacement)
    }

    /// Adds the remote-notification callbacks to `delegate`'s class where
    /// it lacks them.
    static func adopt(_ delegate: AnyObject) {
        guard let cls = object_getClass(delegate) else { return }
        let didRegister: @convention(block) (AnyObject, UIApplication, NSData) -> Void = { _, _, token in
            PushCenter.shared.didRegister(token as Data)
        }
        _ = class_addMethod(
            cls,
            #selector(UIApplicationDelegate.application(_:didRegisterForRemoteNotificationsWithDeviceToken:)),
            imp_implementationWithBlock(didRegister), "v@:@@")
        let didFail: @convention(block) (AnyObject, UIApplication, NSError) -> Void = { _, _, error in
            PushCenter.shared.didFail(error)
        }
        _ = class_addMethod(
            cls,
            #selector(UIApplicationDelegate.application(_:didFailToRegisterForRemoteNotificationsWithError:)),
            imp_implementationWithBlock(didFail), "v@:@@")
        let didReceive: @convention(block) (
            AnyObject, UIApplication, NSDictionary, @escaping @convention(block) (UInt) -> Void
        ) -> Void = { _, _, info, done in
            let userInfo = (info as? [AnyHashable: Any]) ?? [:]
            PushCenter.shared.didReceiveRemote(userInfo) { had in
                done(had ? UIBackgroundFetchResult.newData.rawValue : UIBackgroundFetchResult.noData.rawValue)
            }
        }
        _ = class_addMethod(
            cls,
            #selector(UIApplicationDelegate.application(_:didReceiveRemoteNotification:fetchCompletionHandler:)),
            imp_implementationWithBlock(didReceive), "v@:@@@?")
    }
}

extension UIApplication {
    /// Swapped with `delegate`'s setter: calling it calls the original.
    @objc fileprivate func istmo_push_setDelegate(_ delegate: UIApplicationDelegate?) {
        if let delegate = delegate {
            PushCenter.adopt(delegate)
        }
        istmo_push_setDelegate(delegate)
    }
}
#endif
