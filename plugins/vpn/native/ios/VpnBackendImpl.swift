import Foundation
import IstmoRuntime
import NetworkExtension

/// Reference iOS backend for `istmo.vpn`: the app's
/// `NETunnelProviderManager` (the VPN profile in Settings), start / stop
/// through its connection and status from `NEVPNStatusDidChange`.
///
/// `prepare` saves the profile, which shows the system "Add VPN
/// Configurations" prompt the first time. The packet tunnel extension
/// named by `providerBundleId` (default `<app bundle id>.tunnel`) must be
/// embedded in the app; see `templates/ios-packet-tunnel`.
public final class VpnBackendImpl: VpnBackend {

    private let lock = NSLock()
    private var cached: NETunnelProviderManager?

    public init() {}

    public func capabilities() async throws -> Vpn.VpnCapabilities {
        Vpn.VpnCapabilities(onDemand: true, alwaysOnSettings: false, excludedRoutes: true, splitDns: true)
    }

    public func consent() async throws -> Vpn.Consent {
        guard let manager = try await manager() else { return .required }
        return manager.isEnabled ? .granted : .required
    }

    public func prepare(profile: Vpn.VpnProfile) async throws -> Vpn.Consent {
        let bundleId = profile.providerBundleId ?? Self.defaultProviderBundleId()
        let manager = try await manager(providerBundleId: bundleId) ?? NETunnelProviderManager()
        let proto = (manager.protocolConfiguration as? NETunnelProviderProtocol) ?? NETunnelProviderProtocol()
        proto.providerBundleIdentifier = bundleId
        proto.serverAddress = profile.server
        manager.protocolConfiguration = proto
        manager.localizedDescription = profile.name
        manager.isEnabled = true
        do {
            try await manager.saveToPreferences()
        } catch {
            if Self.isPermissionDenied(error) { return .denied }
            throw Vpn.VpnError.platform(error.localizedDescription)
        }
        try await reload(manager)
        return .granted
    }

    public func start(options: Data) async throws {
        guard let manager = try await manager() else { throw Vpn.VpnError.notConfigured }
        if !manager.isEnabled {
            // Another VPN app became the active configuration.
            manager.isEnabled = true
            try await save(manager)
        }
        do {
            try manager.connection.startVPNTunnel(options: [IstmoTunnelHandler.optionsKey: NSData(data: options)])
        } catch {
            throw Vpn.VpnError.platform(error.localizedDescription)
        }
    }

    public func stop() async throws {
        guard let manager = try await manager() else { return }
        manager.connection.stopVPNTunnel()
    }

    public func state() async throws -> Vpn.VpnState {
        guard let manager = try await manager() else {
            return Vpn.VpnState(status: .invalid, cause: nil)
        }
        let status = Self.status(manager.connection.status)
        var cause: Vpn.DisconnectCause?
        if status == .disconnected, #available(iOS 16.0, macOS 13.0, *) {
            do {
                try await manager.connection.fetchLastDisconnectError()
            } catch {
                cause = .failed(error.localizedDescription)
            }
        }
        return Vpn.VpnState(status: status, cause: cause)
    }

    public func states() -> AsyncThrowingStream<Vpn.VpnState, Error> {
        AsyncThrowingStream { continuation in
            let publish: @Sendable () -> Void = { [weak self] in
                Task {
                    guard let self, let state = try? await self.state() else { return }
                    continuation.yield(state)
                }
            }
            // Any connection of the app: the manager may not exist yet.
            let observer = NotificationCenter.default.addObserver(
                forName: .NEVPNStatusDidChange, object: nil, queue: nil
            ) { _ in publish() }
            publish()
            continuation.onTermination = { _ in
                NotificationCenter.default.removeObserver(observer)
            }
        }
    }

    public func set_on_demand(on_demand: Vpn.OnDemand) async throws {
        guard let manager = try await manager() else { throw Vpn.VpnError.notConfigured }
        manager.onDemandRules = try on_demand.rules.map(Self.rule)
        manager.isOnDemandEnabled = on_demand.enabled
        try await save(manager)
    }

    public func remove_profile() async throws {
        guard let manager = try await manager() else { return }
        do {
            try await manager.removeFromPreferences()
        } catch {
            throw Vpn.VpnError.platform(error.localizedDescription)
        }
        locked { cached = nil }
    }

    public func open_settings() async throws {
        throw Vpn.VpnError.unsupported("iOS has no public link to the VPN settings")
    }

    // MARK: - Manager

    private func manager(providerBundleId: String? = nil) async throws -> NETunnelProviderManager? {
        if let cached = locked({ cached }) { return cached }
        let all: [NETunnelProviderManager]
        do {
            all = try await NETunnelProviderManager.loadAllFromPreferences()
        } catch {
            throw Vpn.VpnError.platform(error.localizedDescription)
        }
        let wanted = providerBundleId ?? Self.defaultProviderBundleId()
        let found = all.first {
            ($0.protocolConfiguration as? NETunnelProviderProtocol)?.providerBundleIdentifier == wanted
        } ?? all.first
        locked { cached = found }
        return found
    }

    private func save(_ manager: NETunnelProviderManager) async throws {
        do {
            try await manager.saveToPreferences()
        } catch {
            throw Vpn.VpnError.platform(error.localizedDescription)
        }
        try await reload(manager)
    }

    /// A saved manager must be loaded again before its connection works.
    private func reload(_ manager: NETunnelProviderManager) async throws {
        do {
            try await manager.loadFromPreferences()
        } catch {
            throw Vpn.VpnError.platform(error.localizedDescription)
        }
        locked { cached = manager }
    }

    private func locked<T>(_ body: () -> T) -> T {
        lock.lock()
        defer { lock.unlock() }
        return body()
    }

    static func defaultProviderBundleId() -> String {
        (Bundle.main.bundleIdentifier ?? "") + ".tunnel"
    }

    /// The person declined the "Add VPN Configurations" prompt.
    static func isPermissionDenied(_ error: Error) -> Bool {
        let error = error as NSError
        return error.domain == NEVPNErrorDomain
            && error.code == NEVPNError.Code.configurationReadWriteFailed.rawValue
    }

    static func status(_ status: NEVPNStatus) -> Vpn.VpnStatus {
        switch status {
        case .invalid: return .invalid
        case .disconnected: return .disconnected
        case .connecting: return .connecting
        case .connected: return .connected
        case .reasserting: return .reasserting
        case .disconnecting: return .disconnecting
        @unknown default: return .invalid
        }
    }

    static func rule(_ rule: Vpn.OnDemandRule) throws -> NEOnDemandRule {
        let made: NEOnDemandRule
        switch rule.action {
        case .connect: made = NEOnDemandRuleConnect()
        case .disconnect: made = NEOnDemandRuleDisconnect()
        case .ignore: made = NEOnDemandRuleIgnore()
        }
        switch rule.interface {
        case .any: made.interfaceTypeMatch = .any
        case .wifi: made.interfaceTypeMatch = .wiFi
        case .cellular:
            #if os(iOS)
            made.interfaceTypeMatch = .cellular
            #else
            throw Vpn.VpnError.unsupported("cellular on-demand rules are iOS only")
            #endif
        case .ethernet:
            #if os(macOS)
            made.interfaceTypeMatch = .ethernet
            #else
            throw Vpn.VpnError.unsupported("Ethernet on-demand rules are macOS only")
            #endif
        }
        made.ssidMatch = rule.ssids.isEmpty ? nil : rule.ssids
        made.dnsSearchDomainMatch = rule.dnsDomains.isEmpty ? nil : rule.dnsDomains
        return made
    }
}
