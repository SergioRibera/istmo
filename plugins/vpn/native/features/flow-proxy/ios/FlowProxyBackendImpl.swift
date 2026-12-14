import Foundation
import IstmoRuntime
import NetworkExtension

/// Reference iOS backend for `istmo.vpn.flow_proxy` (app process): the DNS
/// proxy configuration (`NEDNSProxyManager`) and the app proxy
/// configurations MDM installed (`NEAppProxyProviderManager`, read only).
public final class FlowProxyBackendImpl: FlowProxyBackend {

    public init() {}

    public func capabilities() async throws -> FlowProxy.FlowProxyCapabilities {
        FlowProxy.FlowProxyCapabilities(appProxy: true, dnsProxy: true)
    }

    public func app_proxies() async throws -> [FlowProxy.AppProxyInfo] {
        let managers: [NEAppProxyProviderManager]
        do {
            managers = try await NEAppProxyProviderManager.loadAllFromPreferences()
        } catch {
            throw FlowProxy.ProxyError.platform(error.localizedDescription)
        }
        return managers.map { manager in
            FlowProxy.AppProxyInfo(
                name: manager.localizedDescription,
                providerBundleId: (manager.protocolConfiguration as? NETunnelProviderProtocol)?.providerBundleIdentifier,
                enabled: manager.isEnabled,
                connected: manager.connection.status == .connected
            )
        }
    }

    public func install_dns_proxy(profile: FlowProxy.DnsProxyProfile) async throws -> FlowProxy.ProxyStatus {
        let manager = try await Self.loadedDnsProxy()
        let proto = manager.providerProtocol ?? NEDNSProxyProviderProtocol()
        proto.providerBundleIdentifier = profile.providerBundleId
            ?? (Bundle.main.bundleIdentifier ?? "") + ".dns-proxy"
        proto.providerConfiguration = [IstmoProxyHandler.optionsKey: NSData(data: profile.options)]
        manager.providerProtocol = proto
        manager.localizedDescription = profile.name
        manager.isEnabled = true
        do {
            try await manager.saveToPreferences()
            try await manager.loadFromPreferences()
        } catch {
            // Apple supports the DNS proxy on supervised devices (and per-app
            // on managed ones from iOS 16) only; elsewhere expect this to fail.
            throw FlowProxy.ProxyError.invalidConfig(error.localizedDescription)
        }
        return Self.status(manager)
    }

    public func dns_proxy_status() async throws -> FlowProxy.ProxyStatus {
        Self.status(try await Self.loadedDnsProxy())
    }

    public func remove_dns_proxy() async throws {
        let manager = try await Self.loadedDnsProxy()
        guard manager.providerProtocol != nil else { return }
        do {
            try await manager.removeFromPreferences()
        } catch {
            throw FlowProxy.ProxyError.platform(error.localizedDescription)
        }
    }

    static func loadedDnsProxy() async throws -> NEDNSProxyManager {
        let manager = NEDNSProxyManager.shared()
        do {
            try await manager.loadFromPreferences()
        } catch {
            throw FlowProxy.ProxyError.platform(error.localizedDescription)
        }
        return manager
    }

    static func status(_ manager: NEDNSProxyManager) -> FlowProxy.ProxyStatus {
        let installed = manager.providerProtocol != nil
        return FlowProxy.ProxyStatus(installed: installed, enabled: installed && manager.isEnabled)
    }
}
