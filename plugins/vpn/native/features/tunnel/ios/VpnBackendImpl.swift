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
///
/// Sendable because its one mutable property, `cached`, is only touched
/// under `lock`; `states()` captures it in `@Sendable` closures.
public final class VpnBackendImpl: VpnBackend, @unchecked Sendable {

    private let lock = NSLock()
    private var cached: NETunnelProviderManager?

    public init() {}

    public func capabilities() async throws -> Vpn.VpnCapabilities {
        var enforceRoutes = false
        var excludeCellular = false
        var excludeDevices = false
        var disconnectCause = false
        if #available(iOS 14.2, macOS 11.0, *) { enforceRoutes = true }
        if #available(iOS 16.4, macOS 13.3, *) { excludeCellular = true }
        if #available(iOS 17.4, macOS 14.4, *) { excludeDevices = true }
        if #available(iOS 16.0, macOS 13.0, *) { disconnectCause = true }
        return Vpn.VpnCapabilities(
            onDemand: true,
            alwaysOnSettings: false,
            alwaysOnState: false,
            excludedRoutes: true,
            splitDns: true,
            encryptedDns: true,
            perApp: false,
            httpProxy: true,
            pacProxy: true,
            metered: false,
            includeAllNetworks: true,
            enforceRoutes: enforceRoutes,
            excludeCellularServices: excludeCellular,
            excludeDeviceCommunication: excludeDevices,
            disconnectCause: disconnectCause
        )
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
        proto.providerConfiguration = [
            IstmoTunnelHandler.providerConfigurationKey: NSData(data: profile.providerConfiguration),
        ]
        proto.username = profile.username
        proto.passwordReference = profile.passwordReference
        proto.identityReference = profile.identityReference
        proto.disconnectOnSleep = profile.disconnectOnSleep
        try Self.apply(profile.routing, to: proto)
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
            return Vpn.VpnState(status: .invalid, cause: nil, connectedSinceMs: nil)
        }
        let connection = manager.connection
        let status = Self.status(connection.status)
        var cause: Vpn.DisconnectCause?
        if status == .disconnected, #available(iOS 16.0, macOS 13.0, *) {
            do {
                try await connection.fetchLastDisconnectError()
            } catch {
                cause = .failed(error.localizedDescription)
            }
        }
        var connectedSince: UInt64?
        if status == .connected || status == .reasserting, let date = connection.connectedDate {
            connectedSince = UInt64(max(0, date.timeIntervalSince1970 * 1000))
        }
        return Vpn.VpnState(status: status, cause: cause, connectedSinceMs: connectedSince)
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
            // The token only goes back to `removeObserver`, which any
            // thread may call.
            nonisolated(unsafe) let observer = NotificationCenter.default.addObserver(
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

    public func always_on() async throws -> Vpn.AlwaysOn {
        throw Vpn.VpnError.unsupported("always-on is an Android setting; iOS uses on-demand rules")
    }

    public func send_message(message: Data) async throws -> Data {
        let session = try await runningSession()
        let frame = IstmoProviderMessage.frame(IstmoProviderMessage.call, message)
        guard let reply = try await Self.send(session, frame),
              let (kind, body) = IstmoProviderMessage.split(reply)
        else {
            throw Vpn.VpnError.notRunning
        }
        guard kind == IstmoProviderMessage.ok else {
            throw Vpn.VpnError.platform(String(data: body, encoding: .utf8) ?? "the tunnel handler failed")
        }
        return body
    }

    /// Keeps one `poll` pending while the tunnel runs; the provider
    /// answers it with the next message or, after a while, nothing.
    public func tunnel_messages() -> AsyncThrowingStream<Data, Error> {
        AsyncThrowingStream { continuation in
            let task = Task { [weak self] in
                let poll = IstmoProviderMessage.frame(IstmoProviderMessage.poll, Data())
                while !Task.isCancelled {
                    guard let self else { return }
                    guard let session = try? await self.runningSession(),
                          let reply = try? await Self.send(session, poll)
                    else {
                        // Not running, or the provider went away: look again later.
                        try? await Task.sleep(nanoseconds: 1_000_000_000)
                        continue
                    }
                    if let (kind, body) = IstmoProviderMessage.split(reply), kind == IstmoProviderMessage.ok {
                        continuation.yield(body)
                    }
                }
            }
            continuation.onTermination = { _ in task.cancel() }
        }
    }

    /// iOS shows the VPN itself and keeps the extension running.
    public func set_notification(notification: Vpn.ForegroundNotification?) async throws {}

    /// iOS has no battery optimization of a VPN app.
    public func battery_optimization() async throws -> Vpn.BatteryOptimization {
        .notApplicable
    }

    public func request_battery_exemption() async throws -> Vpn.BatteryOptimization {
        .notApplicable
    }

    private func runningSession() async throws -> NETunnelProviderSession {
        guard let manager = try await manager() else { throw Vpn.VpnError.notConfigured }
        switch manager.connection.status {
        case .connected, .reasserting:
            break
        default:
            throw Vpn.VpnError.notRunning
        }
        guard let session = manager.connection as? NETunnelProviderSession else {
            throw Vpn.VpnError.platform("the VPN connection is not a tunnel provider session")
        }
        return session
    }

    private static func send(_ session: NETunnelProviderSession, _ frame: Data) async throws -> Data? {
        try await withCheckedThrowingContinuation { continuation in
            do {
                try session.sendProviderMessage(frame) { continuation.resume(returning: $0) }
            } catch {
                continuation.resume(throwing: Vpn.VpnError.platform(error.localizedDescription))
            }
        }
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

    /// `NEVPNProtocol` routing switches, each behind the iOS release that
    /// added it.
    static func apply(_ routing: Vpn.ProfileRouting, to proto: NEVPNProtocol) throws {
        if let include = routing.includeAllNetworks {
            proto.includeAllNetworks = include
        }
        if routing.excludeLocalNetworks != nil || routing.enforceRoutes != nil {
            guard #available(iOS 14.2, macOS 11.0, *) else {
                throw Vpn.VpnError.unsupported("excludeLocalNetworks / enforceRoutes need iOS 14.2")
            }
            if let exclude = routing.excludeLocalNetworks { proto.excludeLocalNetworks = exclude }
            if let enforce = routing.enforceRoutes { proto.enforceRoutes = enforce }
        }
        if routing.excludeCellularServices != nil || routing.excludeApns != nil {
            guard #available(iOS 16.4, macOS 13.3, *) else {
                throw Vpn.VpnError.unsupported("excludeCellularServices / excludeAPNs need iOS 16.4")
            }
            if let exclude = routing.excludeCellularServices { proto.excludeCellularServices = exclude }
            if let exclude = routing.excludeApns { proto.excludeAPNs = exclude }
        }
        if let exclude = routing.excludeDeviceCommunication {
            guard #available(iOS 17.4, macOS 14.4, *) else {
                throw Vpn.VpnError.unsupported("excludeDeviceCommunication needs iOS 17.4")
            }
            proto.excludeDeviceCommunication = exclude
        }
    }

    static func rule(_ rule: Vpn.OnDemandRule) throws -> NEOnDemandRule {
        let made: NEOnDemandRule
        switch rule.action {
        case .connect: made = NEOnDemandRuleConnect()
        case .disconnect: made = NEOnDemandRuleDisconnect()
        case .ignore: made = NEOnDemandRuleIgnore()
        case .evaluateConnection(let rules):
            let evaluate = NEOnDemandRuleEvaluateConnection()
            evaluate.connectionRules = try rules.map(Self.connectionRule)
            made = evaluate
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
        made.dnsServerAddressMatch = rule.dnsServers.isEmpty ? nil : rule.dnsServers
        made.probeURL = try rule.probeUrl.map(Self.url)
        return made
    }

    static func connectionRule(_ rule: Vpn.EvaluateConnectionRule) throws -> NEEvaluateConnectionRule {
        let action: NEEvaluateConnectionRuleAction
        switch rule.action {
        case .connectIfNeeded: action = .connectIfNeeded
        case .neverConnect: action = .neverConnect
        }
        let made = NEEvaluateConnectionRule(matchDomains: rule.domains, andAction: action)
        made.useDNSServers = rule.dnsServers.isEmpty ? nil : rule.dnsServers
        made.probeURL = try rule.probeUrl.map(Self.url)
        return made
    }

    private static func url(_ text: String) throws -> URL {
        guard let url = URL(string: text) else {
            throw Vpn.VpnError.platform("not a URL: \(text)")
        }
        return url
    }
}
