import Foundation
import IstmoRuntime
import NetworkExtension

/// Reference iOS backend for `istmo.vpn.relay`: the app's `NERelayManager`
/// (iOS 17+). The plugin's entitlement fragment adds the Network Extension
/// value `relay`; earlier versions answer `unsupported`.
public final class RelayBackendImpl: RelayBackend {

    public init() {}

    public func capabilities() async throws -> Relay.RelayCapabilities {
        var relays = false
        var lastErrors = false
        if #available(iOS 17.0, macOS 14.0, tvOS 17.0, *) { relays = true }
        if #available(iOS 18.0, macOS 15.0, tvOS 18.0, *) { lastErrors = true }
        return Relay.RelayCapabilities(relays: relays, lastErrors: lastErrors)
    }

    public func install(config: Relay.RelayConfig) async throws -> Relay.RelayStatus {
        guard #available(iOS 17.0, macOS 14.0, tvOS 17.0, *) else { throw Self.tooOld }
        let manager = try await Self.loaded()
        manager.relays = try config.relays.map(Self.relay)
        manager.matchDomains = config.matchDomains.isEmpty ? nil : config.matchDomains
        manager.excludedDomains = config.excludedDomains.isEmpty ? nil : config.excludedDomains
        manager.matchFQDNs = config.matchFqdns.isEmpty ? nil : config.matchFqdns
        manager.excludedFQDNs = config.excludedFqdns.isEmpty ? nil : config.excludedFqdns
        manager.onDemandRules = try config.onDemandRules.isEmpty ? nil : config.onDemandRules.map(Self.rule)
        manager.isUIToggleEnabled = config.uiToggle
        manager.localizedDescription = config.name
        manager.isEnabled = true
        try await Self.save(manager)
        return Self.status(manager)
    }

    public func set_enabled(enabled: Bool) async throws -> Relay.RelayStatus {
        guard #available(iOS 17.0, macOS 14.0, tvOS 17.0, *) else { throw Self.tooOld }
        let manager = try await Self.loaded()
        guard manager.relays?.isEmpty == false else { throw Relay.RelayError.notInstalled }
        manager.isEnabled = enabled
        try await Self.save(manager)
        return Self.status(manager)
    }

    public func status() async throws -> Relay.RelayStatus {
        guard #available(iOS 17.0, macOS 14.0, tvOS 17.0, *) else { throw Self.tooOld }
        return Self.status(try await Self.loaded())
    }

    public func remove() async throws {
        guard #available(iOS 17.0, macOS 14.0, tvOS 17.0, *) else { throw Self.tooOld }
        let manager = try await Self.loaded()
        guard manager.relays?.isEmpty == false else { return }
        do {
            try await manager.removeFromPreferences()
        } catch {
            throw Self.relayError(error)
        }
    }

    public func last_errors(seconds: UInt32) async throws -> [String] {
        guard #available(iOS 18.0, macOS 15.0, tvOS 18.0, *) else {
            throw Relay.RelayError.unsupported("relay client errors need iOS 18")
        }
        let manager = try await Self.loaded()
        let errors: [Error] = await withCheckedContinuation { continuation in
            manager.getLastClientErrors(TimeInterval(seconds)) { errors in
                continuation.resume(returning: errors ?? [])
            }
        }
        return errors.map { $0.localizedDescription }
    }

    // MARK: - Helpers

    static let tooOld = Relay.RelayError.unsupported("NERelayManager needs iOS 17")

    @available(iOS 17.0, macOS 14.0, tvOS 17.0, *)
    static func loaded() async throws -> NERelayManager {
        let manager = NERelayManager.shared()
        do {
            try await manager.loadFromPreferences()
        } catch {
            throw relayError(error)
        }
        return manager
    }

    @available(iOS 17.0, macOS 14.0, tvOS 17.0, *)
    static func save(_ manager: NERelayManager) async throws {
        do {
            try await manager.saveToPreferences()
            try await manager.loadFromPreferences()
        } catch {
            throw relayError(error)
        }
    }

    @available(iOS 17.0, macOS 14.0, tvOS 17.0, *)
    static func status(_ manager: NERelayManager) -> Relay.RelayStatus {
        let installed = manager.relays?.isEmpty == false
        return Relay.RelayStatus(installed: installed, enabled: installed && manager.isEnabled)
    }

    @available(iOS 17.0, macOS 14.0, tvOS 17.0, *)
    static func relay(_ server: Relay.RelayServer) throws -> NERelay {
        let relay = NERelay()
        relay.http3RelayURL = try server.http3Url.map(url)
        relay.http2RelayURL = try server.http2Url.map(url)
        relay.dnsOverHTTPSURL = try server.dohUrl.map(url)
        var headers: [String: String] = [:]
        for header in server.headers { headers[header.name] = header.value }
        relay.additionalHTTPHeaderFields = headers
        relay.rawPublicKeys = server.rawPublicKeys.isEmpty ? nil : server.rawPublicKeys
        relay.identityData = server.identity?.pkcs12
        relay.identityDataPassword = server.identity?.password
        relay.syntheticDNSAnswerIPv4Prefix = server.syntheticIpv4Prefix
        relay.syntheticDNSAnswerIPv6Prefix = server.syntheticIpv6Prefix
        return relay
    }

    static func url(_ text: String) throws -> URL {
        guard let url = URL(string: text) else { throw Relay.RelayError.invalidConfig("not a URL: \(text)") }
        return url
    }

    static func rule(_ rule: Relay.OnDemandRule) throws -> NEOnDemandRule {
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
            throw Relay.RelayError.unsupported("cellular on-demand rules are iOS only")
            #endif
        case .ethernet:
            #if os(macOS)
            made.interfaceTypeMatch = .ethernet
            #else
            throw Relay.RelayError.unsupported("Ethernet on-demand rules are macOS only")
            #endif
        }
        made.ssidMatch = rule.ssids.isEmpty ? nil : rule.ssids
        made.dnsSearchDomainMatch = rule.dnsDomains.isEmpty ? nil : rule.dnsDomains
        made.dnsServerAddressMatch = rule.dnsServers.isEmpty ? nil : rule.dnsServers
        made.probeURL = try rule.probeUrl.map(Self.ruleUrl)
        return made
    }

    static func connectionRule(_ rule: Relay.EvaluateConnectionRule) throws -> NEEvaluateConnectionRule {
        let action: NEEvaluateConnectionRuleAction
        switch rule.action {
        case .connectIfNeeded: action = .connectIfNeeded
        case .neverConnect: action = .neverConnect
        }
        let made = NEEvaluateConnectionRule(matchDomains: rule.domains, andAction: action)
        made.useDNSServers = rule.dnsServers.isEmpty ? nil : rule.dnsServers
        made.probeURL = try rule.probeUrl.map(Self.ruleUrl)
        return made
    }

    private static func ruleUrl(_ text: String) throws -> URL {
        guard let url = URL(string: text) else {
            throw Relay.RelayError.invalidConfig("not a URL: \(text)")
        }
        return url
    }

    static func relayError(_ error: Error) -> Relay.RelayError {
        let error = error as NSError
        guard error.domain == NERelayErrorDomain,
              let code = NERelayManagerError(rawValue: error.code)
        else {
            return .platform(error.localizedDescription)
        }
        switch code {
        case .configurationInvalid: return .invalidConfig(error.localizedDescription)
        case .configurationDisabled: return .disabled
        case .configurationStale: return .stale
        case .configurationCannotBeRemoved: return .cannotBeRemoved
        @unknown default: return .platform(error.localizedDescription)
        }
    }
}
