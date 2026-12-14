// NetworkExtension surface of system relays (`NERelayManager`, iOS 17).

import Foundation

public let NERelayErrorDomain: String = "NERelayErrorDomain"

public enum NERelayManagerError: Int, Sendable {
    case configurationInvalid = 1, configurationDisabled, configurationStale, configurationCannotBeRemoved
}

@available(iOS 17.0, macOS 14.0, tvOS 17.0, *)
open class NERelay: NSObject {
    open var http3RelayURL: URL?
    open var http2RelayURL: URL?
    open var dnsOverHTTPSURL: URL?
    open var syntheticDNSAnswerIPv4Prefix: String?
    open var syntheticDNSAnswerIPv6Prefix: String?
    open var additionalHTTPHeaderFields: [String: String] = [:]
    open var rawPublicKeys: [Data]?
    open var identityData: Data?
    open var identityDataPassword: String?
}

@available(iOS 17.0, macOS 14.0, tvOS 17.0, *)
open class NERelayManager: NSObject {
    open class func shared() -> NERelayManager { NERelayManager() }
    open func loadFromPreferences() async throws {}
    open func saveToPreferences() async throws {}
    open func removeFromPreferences() async throws {}
    @available(iOS 18.0, macOS 15.0, tvOS 18.0, *)
    open func getLastClientErrors(_ seconds: TimeInterval, completionHandler: @escaping ([Error]?) -> Void) {}
    open var localizedDescription: String?
    open var isEnabled: Bool = false
    open var isUIToggleEnabled: Bool = false
    open var relays: [NERelay]?
    open var matchDomains: [String]?
    open var matchFQDNs: [String]?
    open var excludedDomains: [String]?
    open var excludedFQDNs: [String]?
    open var onDemandRules: [NEOnDemandRule]?
}
