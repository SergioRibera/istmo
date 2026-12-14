// NetworkExtension surface of the flow proxy providers (`NEAppProxyProvider`,
// `NEDNSProxyProvider`) and their flows: the iOS 18 `Network.NWEndpoint`
// API and the `NWHostEndpoint` one it replaced.

import Foundation
import Network

open class NWEndpoint: NSObject {}

open class NWHostEndpoint: NWEndpoint {
    public init(hostname: String, port: String) {
        self.hostname = hostname
        self.port = port
    }
    public let hostname: String
    public let port: String
}

open class NEFlowMetaData: NSObject {
    open var sourceAppSigningIdentifier: String { "" }
}

open class NEAppProxyFlow: NSObject {
    @available(iOS, deprecated: 18.0)
    open func open(withLocalEndpoint localEndpoint: NWHostEndpoint?, completionHandler: @escaping @Sendable (Error?) -> Void) {}
    @available(iOS 18.0, macOS 15.0, *)
    open func open(withLocalFlowEndpoint localEndpoint: Network.NWEndpoint?, completionHandler: @escaping @Sendable (Error?) -> Void) {}
    open func closeReadWithError(_ error: Error?) {}
    open func closeWriteWithError(_ error: Error?) {}
    open var metaData: NEFlowMetaData { NEFlowMetaData() }
    @available(iOS 14.2, macOS 11.0, *)
    open var remoteHostname: String? { nil }
}

open class NEAppProxyTCPFlow: NEAppProxyFlow {
    @available(iOS, deprecated: 18.0)
    open var remoteEndpoint: NWEndpoint { NWEndpoint() }
    @available(iOS 18.0, macOS 15.0, *)
    open var remoteFlowEndpoint: Network.NWEndpoint { .hostPort(host: .init(""), port: .init(rawValue: 0)!) }
    open func readData(completionHandler: @escaping @Sendable (Data?, Error?) -> Void) {}
    open func write(_ data: Data, withCompletionHandler completionHandler: @escaping @Sendable (Error?) -> Void) {}
}

open class NEAppProxyUDPFlow: NEAppProxyFlow {
    @available(iOS, deprecated: 18.0)
    open func readDatagrams(completionHandler: @escaping @Sendable ([Data]?, [NWEndpoint]?, Error?) -> Void) {}
    @available(iOS, deprecated: 18.0)
    open func writeDatagrams(_ datagrams: [Data], sentBy remoteEndpoints: [NWEndpoint],
                             completionHandler: @escaping @Sendable (Error?) -> Void) {}
    @available(iOS 18.0, macOS 15.0, *)
    open func readDatagrams(completionHandler: @escaping @Sendable ([(Data, Network.NWEndpoint)]?, Error?) -> Void) {}
    @available(iOS 18.0, macOS 15.0, *)
    open func writeDatagrams(_ datagrams: [(Data, Network.NWEndpoint)],
                             completionHandler: @escaping @Sendable (Error?) -> Void) {}
}

open class NEAppProxyProvider: NETunnelProvider {
    open func startProxy(options: [String: Any]?, completionHandler: @escaping (Error?) -> Void) {}
    open func stopProxy(with reason: NEProviderStopReason, completionHandler: @escaping () -> Void) {}
    open func cancelProxyWithError(_ error: Error?) {}
    open func handleNewFlow(_ flow: NEAppProxyFlow) -> Bool { false }
}

open class NEDNSProxyProvider: NEProvider {
    open var systemDNSSettings: [NEDNSSettings]? { nil }
    open func startProxy(options: [String: Any]?, completionHandler: @escaping (Error?) -> Void) {}
    open func stopProxy(with reason: NEProviderStopReason, completionHandler: @escaping () -> Void) {}
    open func cancelProxyWithError(_ error: Error?) {}
    open func handleNewFlow(_ flow: NEAppProxyFlow) -> Bool { false }
}

open class NEDNSProxyProviderProtocol: NEVPNProtocol {
    open var providerConfiguration: [String: Any]?
    open var providerBundleIdentifier: String?
}

open class NEDNSProxyManager: NSObject {
    open class func shared() -> NEDNSProxyManager { NEDNSProxyManager() }
    open func loadFromPreferences() async throws {}
    open func saveToPreferences() async throws {}
    open func removeFromPreferences() async throws {}
    open var localizedDescription: String?
    open var providerProtocol: NEDNSProxyProviderProtocol?
    open var isEnabled: Bool = false
}

/// A subclass of `NETunnelProviderManager` in the SDK; `NEVPNManager` here
/// so its own `loadAllFromPreferences` does not clash with the parent's.
open class NEAppProxyProviderManager: NEVPNManager {
    open class func loadAllFromPreferences() async throws -> [NEAppProxyProviderManager] { [] }
}
