import Foundation
import IstmoRuntime
import Network
import NetworkExtension

/// The extension's istmo runtime, started once per process, with
/// `istmo.vpn.flow_proxy.provider` hosted by [ProxyProviderBackendImpl].
enum IstmoProxyRuntime {
    static let started: Result<Void, Error> = {
        do {
            try IstmoRuntime.shared.start()
        } catch {
            return .failure(error)
        }
        IstmoRuntime.shared.registerHandler(
            ProxyProviderDispatcher.PLUGIN_ID,
            ProxyProviderDispatcher(backend: ProxyProviderBackendImpl(), codecs: ProxyProviderCodecsImpl())
        )
        return .success(())
    }()

    /// The provider of this extension process while it runs, for
    /// `ProxyProviderClient::stop`.
    static let lock = NSLock()
    nonisolated(unsafe) static weak var appProxy: NEAppProxyProvider?
    nonisolated(unsafe) static weak var dnsProxy: NEDNSProxyProvider?

    /// The running providers; not from an async context (`NSLock`).
    static func providers() -> (NEAppProxyProvider?, NEDNSProxyProvider?) {
        lock.lock()
        defer { lock.unlock() }
        return (appProxy, dnsProxy)
    }

    static func stopReason(_ reason: NEProviderStopReason) -> ProxyProvider.StopReason {
        switch reason {
        case .userInitiated: return .requested
        case .configurationDisabled, .configurationRemoved: return .revoked
        case .superceded: return .superseded
        case .providerFailed, .connectionFailed, .configurationFailed: return .failed
        default: return .system
        }
    }

    /// Hands `flow` to the Rust handler; closes it when the handler refuses.
    static func handle(_ flow: NEAppProxyFlow, kind: ProxyProvider.ProxyKind) {
        let info = flowInfo(flow, kind: kind)
        Task {
            do {
                let descriptor = try await IstmoProxyHandler.openFlow(info)
                IstmoFlowPump.start(flow, descriptor: descriptor)
            } catch {
                flow.closeReadWithError(error)
                flow.closeWriteWithError(error)
            }
        }
    }

    static func flowInfo(_ flow: NEAppProxyFlow, kind: ProxyProvider.ProxyKind) -> ProxyProvider.FlowInfo {
        var remote: ProxyProvider.FlowEndpoint?
        let transport: ProxyProvider.FlowTransport
        if let tcp = flow as? NEAppProxyTCPFlow {
            transport = .tcp
            if #available(iOS 18.0, macOS 15.0, *) {
                if let (host, port) = IstmoFlowEndpoint.hostPort(tcp.remoteFlowEndpoint) {
                    remote = ProxyProvider.FlowEndpoint(host: host, port: port)
                }
            } else if let host = tcp.remoteEndpoint as? NWHostEndpoint, let port = UInt16(host.port) {
                remote = ProxyProvider.FlowEndpoint(host: host.hostname, port: port)
            }
        } else {
            transport = .udp
        }
        var hostname: String?
        if #available(iOS 14.2, macOS 11.0, *) { hostname = flow.remoteHostname }
        return ProxyProvider.FlowInfo(
            kind: kind, transport: transport, remote: remote, remoteHostname: hostname,
            sourceApp: flow.metaData.sourceAppSigningIdentifier
        )
    }

    static func options(_ configuration: [String: Any]?) -> Data {
        (configuration?[IstmoProxyHandler.optionsKey] as? Data) ?? Data()
    }
}

/// The app proxy provider (per-app VPN, MDM-configured): the principal
/// class of the extension `istmo-build` generates for
/// `[[app.ios_extension]] point = "app-proxy"`. Open, so an app may name a
/// subclass as `principal_class` instead.
///
/// Every flow goes to the Rust `FlowHandler` of the extension's static
/// library through `FlowBridge`.
open class IstmoAppProxyProvider: NEAppProxyProvider {

    open override func startProxy(options: [String: Any]?, completionHandler: @escaping (Error?) -> Void) {
        if case .failure(let error) = IstmoProxyRuntime.started {
            completionHandler(error)
            return
        }
        IstmoProxyRuntime.lock.lock()
        IstmoProxyRuntime.appProxy = self
        IstmoProxyRuntime.lock.unlock()
        let configuration = (protocolConfiguration as? NETunnelProviderProtocol)?.providerConfiguration
        let options = IstmoProxyRuntime.options(configuration)
        Task {
            do {
                try await IstmoProxyHandler.start(kind: .app, options: options)
                completionHandler(nil)
            } catch {
                completionHandler(error)
            }
        }
    }

    open override func stopProxy(with reason: NEProviderStopReason, completionHandler: @escaping () -> Void) {
        Task {
            await IstmoProxyHandler.stop(kind: .app, reason: IstmoProxyRuntime.stopReason(reason))
            completionHandler()
        }
    }

    /// Takes every flow; the Rust handler may still refuse it, which
    /// closes it.
    open override func handleNewFlow(_ flow: NEAppProxyFlow) -> Bool {
        IstmoProxyRuntime.handle(flow, kind: .app)
        return true
    }
}

/// The DNS proxy provider (supervised devices; per-app on managed devices
/// from iOS 16): the principal class of the extension `istmo-build`
/// generates for `[[app.ios_extension]] point = "dns-proxy"`. Open, so an
/// app may name a subclass as `principal_class` instead.
open class IstmoDNSProxyProvider: NEDNSProxyProvider {

    open override func startProxy(options: [String: Any]?, completionHandler: @escaping (Error?) -> Void) {
        if case .failure(let error) = IstmoProxyRuntime.started {
            completionHandler(error)
            return
        }
        IstmoProxyRuntime.lock.lock()
        IstmoProxyRuntime.dnsProxy = self
        IstmoProxyRuntime.lock.unlock()
        Task {
            do {
                // The provider has no configuration property: read the
                // app's DNS proxy configuration.
                let manager = NEDNSProxyManager.shared()
                try await manager.loadFromPreferences()
                let options = IstmoProxyRuntime.options(manager.providerProtocol?.providerConfiguration)
                try await IstmoProxyHandler.start(kind: .dns, options: options)
                completionHandler(nil)
            } catch {
                completionHandler(error)
            }
        }
    }

    open override func stopProxy(with reason: NEProviderStopReason, completionHandler: @escaping () -> Void) {
        Task {
            await IstmoProxyHandler.stop(kind: .dns, reason: IstmoProxyRuntime.stopReason(reason))
            completionHandler()
        }
    }

    open override func handleNewFlow(_ flow: NEAppProxyFlow) -> Bool {
        IstmoProxyRuntime.handle(flow, kind: .dns)
        return true
    }
}

/// Reference backend for `istmo.vpn.flow_proxy.provider` in the extension.
public final class ProxyProviderBackendImpl: ProxyProviderBackend {

    public init() {}

    public func stop(error: String?) async throws {
        let failure = error.map {
            NSError(domain: "istmo.vpn.flow_proxy", code: 1, userInfo: [NSLocalizedDescriptionKey: $0])
        }
        let (app, dns) = IstmoProxyRuntime.providers()
        guard app != nil || dns != nil else { throw ProxyProvider.ProxyError.notInstalled }
        app?.cancelProxyWithError(failure)
        dns?.cancelProxyWithError(failure)
    }

    public func system_dns() async throws -> [ProxyProvider.SystemDns] {
        guard let dns = IstmoProxyRuntime.providers().1 else { throw ProxyProvider.ProxyError.notInstalled }
        return (dns.systemDNSSettings ?? []).map { settings in
            ProxyProvider.SystemDns(
                servers: settings.servers,
                searchDomains: settings.searchDomains ?? [],
                matchDomains: settings.matchDomains ?? [],
                domainName: settings.domainName
            )
        }
    }
}
