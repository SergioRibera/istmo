import Foundation
import IstmoRuntime
#if canImport(LocalAuthentication)
import LocalAuthentication
#endif
import Network
import NetworkExtension
#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif

/// Reference iOS backend for `istmo.vpn.tunnel`, hosted by
/// [IstmoPacketTunnelProvider] in the extension process. In the app
/// process (where the generated registry also registers it) no provider
/// runs, so every call fails with `.notRunning`.
///
/// `establish` applies the settings with `setTunnelNetworkSettings` and
/// returns no descriptor: Rust finds the provider's `utun` itself, or
/// asks for the `packetFlow` bridge ([attach_packet_flow]).
public final class TunnelBackendImpl: TunnelBackend {

    public init() {}

    public func establish(config: Tunnel.TunnelConfig) async throws -> Tunnel.Established {
        let settings = try IstmoTunnelSettings.make(config)
        do {
            try await provider().setTunnelNetworkSettings(settings)
        } catch let error as Tunnel.TunnelError {
            throw error
        } catch {
            throw Tunnel.TunnelError.invalidConfig(error.localizedDescription)
        }
        return Tunnel.Established(fd: nil)
    }

    /// The provider's own sockets never enter the tunnel.
    public func protect(fd: Int32) async throws {
        _ = try provider()
    }

    public func set_reasserting(reasserting: Bool) async throws {
        try provider().reasserting = reasserting
    }

    public func stop(error: Tunnel.TunnelError?) async throws {
        let provider = try provider()
        provider.cancelTunnelWithError(error.map { NSError(domain: "istmo.vpn", code: 1, userInfo: [NSLocalizedDescriptionKey: "\($0)"]) })
    }

    /// Paths of the physical interfaces: `.other` (the `utun` itself) is
    /// left out.
    public func underlay() -> AsyncThrowingStream<Tunnel.UnderlayPath, Error> {
        AsyncThrowingStream { continuation in
            let token = IstmoUnderlayMonitor.shared.observe { path in
                continuation.yield(IstmoTunnelSettings.underlay(path))
            }
            continuation.onTermination = { _ in IstmoUnderlayMonitor.shared.remove(token) }
        }
    }

    /// `IP_BOUND_IF` / `IPV6_BOUND_IF` to the current physical interface;
    /// one of the two applies, depending on the socket's family.
    public func bind_to_underlay(fd: Int32) async throws {
        _ = try provider()
        guard let interface = IstmoUnderlayMonitor.shared.current?.availableInterfaces.first else {
            throw Tunnel.TunnelError.failed("no underlying network")
        }
        #if canImport(Darwin)
        var index = UInt32(interface.index)
        let size = socklen_t(MemoryLayout<UInt32>.size)
        // `<netinet/in.h>` IP_BOUND_IF, `<netinet6/in6.h>` IPV6_BOUND_IF.
        let ipBoundIf: Int32 = 25
        let ipv6BoundIf: Int32 = 125
        let v4 = setsockopt(fd, IPPROTO_IP, ipBoundIf, &index, size)
        let v6 = setsockopt(fd, IPPROTO_IPV6, ipv6BoundIf, &index, size)
        if v4 != 0 && v6 != 0 {
            throw Tunnel.TunnelError.failed("binding the socket to \(interface.name) failed: errno \(errno)")
        }
        #else
        throw Tunnel.TunnelError.unsupported("binding to an interface needs Darwin")
        #endif
    }

    public func provider_configuration() async throws -> Data {
        let proto = try provider().protocolConfiguration as? NETunnelProviderProtocol
        return proto?.providerConfiguration?[IstmoTunnelHandler.providerConfigurationKey] as? Data ?? Data()
    }

    public func always_on() async throws -> Tunnel.AlwaysOn {
        throw Tunnel.TunnelError.unsupported("always-on is an Android setting; iOS uses on-demand rules")
    }

    public func send_to_app(message: Data) async throws {
        try provider().sendToApp(message)
    }

    public func attach_packet_flow(fd: Int32) async throws {
        try provider().attachPacketFlow(fd: fd)
    }

    /// iOS shows the VPN itself and keeps the extension running.
    public func set_notification(notification: Tunnel.ForegroundNotification?) async throws {}

    /// Data Protection always encrypts storage and ties its keys to the
    /// passcode, so storage counts as encrypted exactly when a passcode
    /// is set. iOS has no security patch level apart from its version.
    public func device_security() async throws -> Tunnel.DeviceSecurity {
        let lock = IstmoDeviceSecurity.passcodeSet()
        let version = ProcessInfo.processInfo.operatingSystemVersion
        var os = "\(version.majorVersion).\(version.minorVersion)"
        if version.patchVersion > 0 {
            os += ".\(version.patchVersion)"
        }
        return Tunnel.DeviceSecurity(secureLock: lock, storageEncrypted: lock, osVersion: os, securityPatch: nil)
    }

    /// iOS records no process exits for apps.
    public func process_exits() async throws -> [Tunnel.ProcessExit] {
        []
    }

    private func provider() throws -> IstmoPacketTunnelProvider {
        guard let provider = IstmoPacketTunnelProvider.current else {
            throw Tunnel.TunnelError.notRunning
        }
        return provider
    }
}

/// `Tunnel.TunnelConfig` → `NEPacketTunnelNetworkSettings`.
enum IstmoTunnelSettings {

    static func make(_ config: Tunnel.TunnelConfig) throws -> NEPacketTunnelNetworkSettings {
        try checkAndroidOnly(config)
        // A mesh has no single remote; the address only labels the tunnel.
        let settings = NEPacketTunnelNetworkSettings(tunnelRemoteAddress: config.remoteAddress ?? "127.0.0.1")

        var v4Addresses: [String] = []
        var v4Masks: [String] = []
        var v6Addresses: [String] = []
        var v6Prefixes: [NSNumber] = []
        for net in config.addresses {
            switch try family(net) {
            case .v4(let address):
                v4Addresses.append(address)
                v4Masks.append(mask(net.prefix))
            case .v6(let address):
                v6Addresses.append(address)
                v6Prefixes.append(NSNumber(value: net.prefix))
            }
        }

        var v4Included: [NEIPv4Route] = []
        var v6Included: [NEIPv6Route] = []
        for net in config.routes {
            switch try route(net) {
            case .v4(let route): v4Included.append(route)
            case .v6(let route): v6Included.append(route)
            }
        }
        var v4Excluded: [NEIPv4Route] = []
        var v6Excluded: [NEIPv6Route] = []
        for net in config.excludedRoutes {
            switch try route(net) {
            case .v4(let route): v4Excluded.append(route)
            case .v6(let route): v6Excluded.append(route)
            }
        }

        if !v4Addresses.isEmpty {
            let v4 = NEIPv4Settings(addresses: v4Addresses, subnetMasks: v4Masks)
            v4.includedRoutes = v4Included
            v4.excludedRoutes = v4Excluded
            settings.ipv4Settings = v4
        }
        if !v6Addresses.isEmpty {
            let v6 = NEIPv6Settings(addresses: v6Addresses, networkPrefixLengths: v6Prefixes)
            v6.includedRoutes = v6Included
            v6.excludedRoutes = v6Excluded
            settings.ipv6Settings = v6
        }
        if let dns = config.dns {
            settings.dnsSettings = try dnsSettings(dns)
        }
        if let proxy = config.proxy {
            settings.proxySettings = try proxySettings(proxy)
        }
        // iOS derives the MTU from the physical interface when given the
        // overhead; a fixed MTU would override that.
        if let overhead = config.tunnelOverhead {
            settings.tunnelOverheadBytes = NSNumber(value: overhead)
        } else {
            settings.mtu = NSNumber(value: config.mtu)
        }
        return settings
    }

    /// Settings only Android can apply. `allowedFamilies` needs no check:
    /// iOS never blocks a family the tunnel does not configure.
    private static func checkAndroidOnly(_ config: Tunnel.TunnelConfig) throws {
        if case .all = config.apps {} else {
            throw Tunnel.TunnelError.unsupported("per-app filters need an MDM NEAppRule on iOS")
        }
        if config.allowBypass {
            throw Tunnel.TunnelError.unsupported("allowBypass is Android only")
        }
        if config.blocking {
            throw Tunnel.TunnelError.unsupported("a blocking descriptor is Android only")
        }
        if config.metered != nil {
            throw Tunnel.TunnelError.unsupported("the metered flag is Android only")
        }
    }

    private static func dnsSettings(_ dns: Tunnel.DnsConfig) throws -> NEDNSSettings {
        let servers = try dns.servers.map { try text($0) }
        let made: NEDNSSettings
        switch dns.transport {
        case .plain:
            made = NEDNSSettings(servers: servers)
        case .https(let url):
            guard let serverURL = URL(string: url) else {
                throw Tunnel.TunnelError.invalidConfig("not a DNS-over-HTTPS URL: \(url)")
            }
            let https = NEDNSOverHTTPSSettings(servers: servers)
            https.serverURL = serverURL
            made = https
        case .tls(let name):
            let tls = NEDNSOverTLSSettings(servers: servers)
            tls.serverName = name
            made = tls
        }
        made.searchDomains = dns.searchDomains.isEmpty ? nil : dns.searchDomains
        // `[""]` matches every name: without it a split tunnel only
        // sends the names of its search domains to these servers.
        made.matchDomains = dns.matchDomains.isEmpty ? [""] : dns.matchDomains
        made.matchDomainsNoSearch = dns.matchDomainsNoSearch
        return made
    }

    private static func proxySettings(_ proxy: Tunnel.ProxyConfig) throws -> NEProxySettings {
        let made = NEProxySettings()
        switch proxy.mode {
        case .servers(let servers):
            if let http = servers.http {
                made.httpEnabled = true
                made.httpServer = proxyServer(http)
            }
            if let https = servers.https {
                made.httpsEnabled = true
                made.httpsServer = proxyServer(https)
            }
        case .pacUrl(let url):
            guard let pac = URL(string: url) else {
                throw Tunnel.TunnelError.invalidConfig("not a PAC URL: \(url)")
            }
            made.autoProxyConfigurationEnabled = true
            made.proxyAutoConfigurationURL = pac
        case .pacScript(let script):
            made.autoProxyConfigurationEnabled = true
            made.proxyAutoConfigurationJavaScript = script
        }
        made.exceptionList = proxy.exceptions.isEmpty ? nil : proxy.exceptions
        made.excludeSimpleHostnames = proxy.excludeSimpleHostnames
        made.matchDomains = proxy.matchDomains.isEmpty ? nil : proxy.matchDomains
        return made
    }

    private static func proxyServer(_ server: Tunnel.ProxyServer) -> NEProxyServer {
        let made = NEProxyServer(address: server.host, port: Int(server.port))
        if let credentials = server.credentials {
            made.authenticationRequired = true
            made.username = credentials.username
            made.password = credentials.password
        }
        return made
    }

    static func underlay(_ path: NWPath) -> Tunnel.UnderlayPath {
        let kind: Tunnel.UnderlayKind
        if path.usesInterfaceType(.wifi) {
            kind = .wifi
        } else if path.usesInterfaceType(.wiredEthernet) {
            kind = .ethernet
        } else if path.usesInterfaceType(.cellular) {
            kind = .cellular
        } else {
            kind = .other
        }
        return Tunnel.UnderlayPath(
            available: path.status == .satisfied,
            kind: kind,
            expensive: path.isExpensive,
            interface: path.availableInterfaces.first?.name,
            // NWPath exposes no resolvers; apps route their own domains to
            // the tunnel with split DNS (`matchDomains`) instead.
            dnsServers: []
        )
    }

    private enum Family {
        case v4(String)
        case v6(String)
    }

    private enum Route {
        case v4(NEIPv4Route)
        case v6(NEIPv6Route)
    }

    private static func family(_ net: Tunnel.IpNet) throws -> Family {
        let address = try text(net.address)
        return net.address.octets.count == 4 ? .v4(address) : .v6(address)
    }

    private static func route(_ net: Tunnel.IpNet) throws -> Route {
        switch try family(net) {
        case .v4(let address):
            if net.prefix == 0 {
                return .v4(NEIPv4Route.default())
            }
            return .v4(NEIPv4Route(destinationAddress: address, subnetMask: mask(net.prefix)))
        case .v6(let address):
            if net.prefix == 0 {
                return .v6(NEIPv6Route.default())
            }
            return .v6(NEIPv6Route(destinationAddress: address, networkPrefixLength: NSNumber(value: net.prefix)))
        }
    }

    /// Dotted IPv4 or full (uncompressed) IPv6 text.
    static func text(_ address: Tunnel.IpAddress) throws -> String {
        let octets = [UInt8](address.octets)
        switch octets.count {
        case 4:
            return octets.map { String($0) }.joined(separator: ".")
        case 16:
            return stride(from: 0, to: 16, by: 2)
                .map { String(UInt16(octets[$0]) << 8 | UInt16(octets[$0 + 1]), radix: 16) }
                .joined(separator: ":")
        default:
            throw Tunnel.TunnelError.invalidConfig("an address has \(octets.count) octets")
        }
    }

    /// `/24` → `255.255.255.0`.
    static func mask(_ prefix: UInt8) -> String {
        let bits = min(UInt32(prefix), 32)
        let value: UInt32 = bits == 0 ? 0 : UInt32.max << (32 - bits)
        return [24, 16, 8, 0].map { String((value >> UInt32($0)) & 0xff) }.joined(separator: ".")
    }
}

/// One `NWPathMonitor` over the physical interfaces for the whole
/// extension: feeds `Tunnel::underlay` streams and remembers the current
/// path for `bind_to_underlay`.
final class IstmoUnderlayMonitor: @unchecked Sendable {

    static let shared = IstmoUnderlayMonitor()

    private let lock = NSLock()
    private var monitor: NWPathMonitor?
    private var path: NWPath?
    private var observers: [Int: (NWPath) -> Void] = [:]
    private var nextToken = 0

    var current: NWPath? {
        lock.vpnLocked { path }
    }

    /// Start watching (idempotent). The provider calls it when the tunnel
    /// starts, so `bind_to_underlay` knows the path without a stream.
    func start() {
        lock.vpnLocked { startLocked() }
    }

    /// Calls `observer` with the current path, if known, and every change.
    func observe(_ observer: @escaping (NWPath) -> Void) -> Int {
        let (token, known): (Int, NWPath?) = lock.vpnLocked {
            nextToken += 1
            observers[nextToken] = observer
            startLocked()
            return (nextToken, path)
        }
        if let known {
            observer(known)
        }
        return token
    }

    func remove(_ token: Int) {
        lock.vpnLocked { _ = observers.removeValue(forKey: token) }
    }

    private func startLocked() {
        guard monitor == nil else { return }
        let started = NWPathMonitor(prohibitedInterfaceTypes: [.other])
        started.pathUpdateHandler = { [weak self] path in self?.update(path) }
        started.start(queue: DispatchQueue(label: "istmo.vpn.underlay"))
        monitor = started
    }

    private func update(_ next: NWPath) {
        let current: [(NWPath) -> Void] = lock.vpnLocked {
            path = next
            return Array(observers.values)
        }
        for observer in current {
            observer(next)
        }
    }
}

/// Whether a passcode protects the device, as `LocalAuthentication` tells
/// an app or extension without showing anything.
enum IstmoDeviceSecurity {

    static func passcodeSet() -> Bool? {
        #if canImport(LocalAuthentication)
        let context = LAContext()
        var error: NSError?
        if context.canEvaluatePolicy(.deviceOwnerAuthentication, error: &error) {
            return true
        }
        if let error, error.code == LAError.Code.passcodeNotSet.rawValue {
            return false
        }
        // Another refusal (a locked-out biometry, a restricted context)
        // says nothing about the passcode.
        return nil
        #else
        return nil
        #endif
    }
}
