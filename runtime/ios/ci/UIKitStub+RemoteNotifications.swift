// APNs registration on `UIApplication` and the delegate callbacks, for
// the notifications push backend (feature `push`).

import Foundation

public protocol UIApplicationDelegate: NSObjectProtocol {}

public enum UIBackgroundFetchResult: UInt, Sendable {
    case newData = 0
    case noData = 1
    case failed = 2
}

public extension UIApplication {
    var delegate: UIApplicationDelegate? { nil }
    var isRegisteredForRemoteNotifications: Bool { false }
    func registerForRemoteNotifications() {}
    func unregisterForRemoteNotifications() {}
}
