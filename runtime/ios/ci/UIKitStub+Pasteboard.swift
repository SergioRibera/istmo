// `UIPasteboard`, for the clipboard native backend.

import Foundation

open class UIPasteboard: NSObject {
    public struct OptionsKey: Hashable, Sendable {
        public let rawValue: String
        public static let localOnly = OptionsKey(rawValue: "UIPasteboardOptionLocalOnly")
        public static let expirationDate = OptionsKey(rawValue: "UIPasteboardOptionExpirationDate")
    }

    public static var general: UIPasteboard { UIPasteboard() }
    open var string: String? { get { nil } set {} }
    open var items: [[String: Any]] { get { [] } set {} }
    open var changeCount: Int { 0 }
    open func setItems(_ items: [[String: Any]], options: [OptionsKey: Any] = [:]) {}
}
