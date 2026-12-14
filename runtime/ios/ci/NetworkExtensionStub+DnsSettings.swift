// NetworkExtension surface of system-wide encrypted DNS
// (`NEDNSSettingsManager`, iOS 14). `NEDNSSettings` itself is in the
// base stub; its remaining properties are computed here.

import Foundation

public extension NEDNSSettings {
    var domainName: String? { get { nil } set {} }
    var matchDomainsNoSearch: Bool { get { false } set {} }
    @available(iOS 26.0, macOS 26.0, *)
    var allowFailover: Bool { get { false } set {} }
}

open class NEDNSOverHTTPSSettings: NEDNSSettings {
    open var serverURL: URL?
    @available(iOS 16.0, macOS 13.0, *)
    open var identityReference: Data? { get { nil } set {} }
}

open class NEDNSOverTLSSettings: NEDNSSettings {
    open var serverName: String?
    @available(iOS 16.0, macOS 13.0, *)
    open var identityReference: Data? { get { nil } set {} }
}

public let NEDNSSettingsErrorDomain: String = "NEDNSSettingsErrorDomain"

public enum NEDNSSettingsManagerError: Int, Sendable {
    case configurationInvalid = 1, configurationDisabled, configurationStale, configurationCannotBeRemoved
}

open class NEDNSSettingsManager: NSObject {
    open class func shared() -> NEDNSSettingsManager { NEDNSSettingsManager() }
    open func loadFromPreferences() async throws {}
    open func saveToPreferences() async throws {}
    open func removeFromPreferences() async throws {}
    open var localizedDescription: String?
    open var dnsSettings: NEDNSSettings?
    open var onDemandRules: [NEOnDemandRule]?
    open var isEnabled: Bool { false }
}
