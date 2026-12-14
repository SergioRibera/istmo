// Stand-in for the NetworkExtension surface the vpn native backends use:
// the app's `NETunnelProviderManager` and the extension's
// `NEPacketTunnelProvider`.

import Foundation

// MARK: - Provider (extension process)

public enum NEProviderStopReason: Int, Sendable {
    case none = 0, userInitiated, providerFailed, noNetworkAvailable, unrecoverableNetworkChange
    case providerDisabled, authenticationCanceled, configurationFailed, idleTimeout
    case configurationDisabled, configurationRemoved, superceded, userLogout, userSwitch
    case connectionFailed, sleep, appUpdate, internalError
}

open class NEProvider: NSObject {}

open class NETunnelProvider: NEProvider {
    open var reasserting: Bool = false
    open func setTunnelNetworkSettings(_ settings: NETunnelNetworkSettings?) async throws {}
}

open class NEPacketTunnelProvider: NETunnelProvider {
    open func startTunnel(options: [String: NSObject]?, completionHandler: @escaping (Error?) -> Void) {}
    open func stopTunnel(with reason: NEProviderStopReason, completionHandler: @escaping () -> Void) {}
    open func cancelTunnelWithError(_ error: Error?) {}
}

open class NETunnelNetworkSettings: NSObject {
    public init(tunnelRemoteAddress address: String) {}
    open var dnsSettings: NEDNSSettings?
}

open class NEPacketTunnelNetworkSettings: NETunnelNetworkSettings {
    open var ipv4Settings: NEIPv4Settings?
    open var ipv6Settings: NEIPv6Settings?
    open var mtu: NSNumber?
}

open class NEIPv4Settings: NSObject {
    public init(addresses: [String], subnetMasks: [String]) {}
    open var includedRoutes: [NEIPv4Route]?
    open var excludedRoutes: [NEIPv4Route]?
}

open class NEIPv6Settings: NSObject {
    public init(addresses: [String], networkPrefixLengths: [NSNumber]) {}
    open var includedRoutes: [NEIPv6Route]?
    open var excludedRoutes: [NEIPv6Route]?
}

open class NEIPv4Route: NSObject {
    public init(destinationAddress: String, subnetMask: String) {}
    open class func `default`() -> NEIPv4Route { NEIPv4Route(destinationAddress: "0.0.0.0", subnetMask: "0.0.0.0") }
}

open class NEIPv6Route: NSObject {
    public init(destinationAddress: String, networkPrefixLength: NSNumber) {}
    open class func `default`() -> NEIPv6Route { NEIPv6Route(destinationAddress: "::", networkPrefixLength: NSNumber()) }
}

open class NEDNSSettings: NSObject {
    public init(servers: [String]) {}
    open var searchDomains: [String]?
    open var matchDomains: [String]?
}

// MARK: - Configuration (app process)

public enum NEVPNStatus: Int, Sendable {
    case invalid = 0, disconnected, connecting, connected, reasserting, disconnecting
}

public let NEVPNErrorDomain: String = "NEVPNErrorDomain"

public struct NEVPNError: Error, Sendable {
    public enum Code: Int, Sendable {
        case configurationInvalid = 1, configurationDisabled, connectionFailed, configurationStale
        case configurationReadWriteFailed, configurationUnknown
    }
}

public extension Notification.Name {
    static let NEVPNStatusDidChange = Notification.Name("NEVPNStatusDidChangeNotification")
}

open class NEVPNConnection: NSObject {
    open var status: NEVPNStatus { .invalid }
    open func startVPNTunnel(options: [String: NSObject]?) throws {}
    open func stopVPNTunnel() {}
    open func fetchLastDisconnectError() async throws {}
}

open class NEVPNProtocol: NSObject {
    open var serverAddress: String?
}

open class NETunnelProviderProtocol: NEVPNProtocol {
    open var providerBundleIdentifier: String?
}

public enum NEOnDemandRuleInterfaceType: Int, Sendable {
    case any = 0, ethernet, wiFi, cellular
}

open class NEOnDemandRule: NSObject {
    open var interfaceTypeMatch: NEOnDemandRuleInterfaceType = .any
    open var ssidMatch: [String]?
    open var dnsSearchDomainMatch: [String]?
}

open class NEOnDemandRuleConnect: NEOnDemandRule {}
open class NEOnDemandRuleDisconnect: NEOnDemandRule {}
open class NEOnDemandRuleIgnore: NEOnDemandRule {}

open class NEVPNManager: NSObject {
    open var protocolConfiguration: NEVPNProtocol?
    open var localizedDescription: String?
    open var isEnabled: Bool = false
    open var isOnDemandEnabled: Bool = false
    open var onDemandRules: [NEOnDemandRule]?
    open var connection: NEVPNConnection { NEVPNConnection() }
    open func loadFromPreferences() async throws {}
    open func saveToPreferences() async throws {}
    open func removeFromPreferences() async throws {}
}

open class NETunnelProviderManager: NEVPNManager {
    open class func loadAllFromPreferences() async throws -> [NETunnelProviderManager] { [] }
}
