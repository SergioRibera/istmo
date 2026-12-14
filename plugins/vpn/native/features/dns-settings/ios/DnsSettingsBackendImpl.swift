import Foundation
import IstmoRuntime
import NetworkExtension

/// Reference iOS backend for `istmo.vpn.dns_settings`: the app's
/// `NEDNSSettingsManager` (iOS 14+) with a DNS-over-HTTPS or DNS-over-TLS
/// resolver. The plugin's entitlement fragment adds the Network Extension
/// value `dns-settings`. The person enables the configuration in Settings.
public final class DnsSettingsBackendImpl: DnsSettingsBackend {

    public init() {}

    public func capabilities() async throws -> DnsSettings.DnsSettingsCapabilities {
        var clientIdentity = false
        var failover = false
        if #available(iOS 16.0, macOS 13.0, *) { clientIdentity = true }
        if #available(iOS 26.0, macOS 26.0, *) { failover = true }
        return DnsSettings.DnsSettingsCapabilities(
            encryptedDns: true, clientIdentity: clientIdentity, failover: failover, privateDns: false
        )
    }

    public func install(config: DnsSettings.DnsSettingsConfig) async throws -> DnsSettings.DnsSettingsStatus {
        let manager = try await Self.loaded()
        manager.dnsSettings = try Self.settings(config)
        manager.localizedDescription = config.name
        manager.onDemandRules = try config.onDemandRules.isEmpty ? nil : config.onDemandRules.map(Self.rule)
        do {
            try await manager.saveToPreferences()
            try await manager.loadFromPreferences()
        } catch {
            throw Self.dnsError(error)
        }
        return Self.status(manager)
    }

    public func status() async throws -> DnsSettings.DnsSettingsStatus {
        Self.status(try await Self.loaded())
    }

    public func remove() async throws {
        let manager = try await Self.loaded()
        guard manager.dnsSettings != nil else { return }
        do {
            try await manager.removeFromPreferences()
        } catch {
            throw Self.dnsError(error)
        }
    }

    /// iOS exposes no system DNS state to apps.
    public func private_dns() async throws -> DnsSettings.PrivateDns {
        throw DnsSettings.DnsSettingsError.unsupported("the system DNS state is Android only")
    }

    // MARK: - Helpers

    static func loaded() async throws -> NEDNSSettingsManager {
        let manager = NEDNSSettingsManager.shared()
        do {
            try await manager.loadFromPreferences()
        } catch {
            throw dnsError(error)
        }
        return manager
    }

    static func status(_ manager: NEDNSSettingsManager) -> DnsSettings.DnsSettingsStatus {
        let installed = manager.dnsSettings != nil
        return DnsSettings.DnsSettingsStatus(installed: installed, enabled: installed && manager.isEnabled)
    }

    static func settings(_ config: DnsSettings.DnsSettingsConfig) throws -> NEDNSSettings {
        let settings: NEDNSSettings
        switch config.transport {
        case .https(let text):
            guard let url = URL(string: text) else {
                throw DnsSettings.DnsSettingsError.invalidConfig("not a URL: \(text)")
            }
            let doh = NEDNSOverHTTPSSettings(servers: config.servers)
            doh.serverURL = url
            if let identity = config.clientIdentity {
                guard #available(iOS 16.0, macOS 13.0, *) else { throw clientIdentityTooOld }
                doh.identityReference = identity
            }
            settings = doh
        case .tls(let name):
            let dot = NEDNSOverTLSSettings(servers: config.servers)
            dot.serverName = name
            if let identity = config.clientIdentity {
                guard #available(iOS 16.0, macOS 13.0, *) else { throw clientIdentityTooOld }
                dot.identityReference = identity
            }
            settings = dot
        }
        settings.matchDomains = config.matchDomains.isEmpty ? nil : config.matchDomains
        settings.matchDomainsNoSearch = config.matchDomainsNoSearch
        settings.searchDomains = config.searchDomains.isEmpty ? nil : config.searchDomains
        settings.domainName = config.domainName
        if config.allowFailover {
            guard #available(iOS 26.0, macOS 26.0, *) else {
                throw DnsSettings.DnsSettingsError.unsupported("DNS failover needs iOS 26")
            }
            settings.allowFailover = true
        }
        return settings
    }

    static let clientIdentityTooOld = DnsSettings.DnsSettingsError.unsupported(
        "a resolver client identity needs iOS 16"
    )

    static func rule(_ rule: DnsSettings.OnDemandRule) throws -> NEOnDemandRule {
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
            throw DnsSettings.DnsSettingsError.unsupported("cellular on-demand rules are iOS only")
            #endif
        case .ethernet:
            #if os(macOS)
            made.interfaceTypeMatch = .ethernet
            #else
            throw DnsSettings.DnsSettingsError.unsupported("Ethernet on-demand rules are macOS only")
            #endif
        }
        made.ssidMatch = rule.ssids.isEmpty ? nil : rule.ssids
        made.dnsSearchDomainMatch = rule.dnsDomains.isEmpty ? nil : rule.dnsDomains
        made.dnsServerAddressMatch = rule.dnsServers.isEmpty ? nil : rule.dnsServers
        made.probeURL = try rule.probeUrl.map(Self.ruleUrl)
        return made
    }

    static func connectionRule(_ rule: DnsSettings.EvaluateConnectionRule) throws -> NEEvaluateConnectionRule {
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
            throw DnsSettings.DnsSettingsError.invalidConfig("not a URL: \(text)")
        }
        return url
    }

    static func dnsError(_ error: Error) -> DnsSettings.DnsSettingsError {
        let error = error as NSError
        guard error.domain == NEDNSSettingsErrorDomain,
              let code = NEDNSSettingsManagerError(rawValue: error.code)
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
