import Foundation
import IstmoRuntime
import Network
import NetworkExtension

/// Reference iOS backend for `istmo.vpn.tunnel`, hosted by
/// [IstmoPacketTunnelProvider] in the extension process. In the app
/// process (where the generated registry also registers it) no provider
/// runs, so every call fails with `.notRunning`.
///
/// `establish` applies the settings with `setTunnelNetworkSettings` and
/// returns no descriptor: Rust finds the provider's `utun` itself.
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
            let monitor = NWPathMonitor(prohibitedInterfaceTypes: [.other])
            monitor.pathUpdateHandler = { path in
                continuation.yield(IstmoTunnelSettings.underlay(path))
            }
            monitor.start(queue: DispatchQueue(label: "istmo.vpn.underlay"))
            continuation.onTermination = { _ in monitor.cancel() }
        }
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
        // A mesh has no single remote; the address only labels the tunnel.
        let settings = NEPacketTunnelNetworkSettings(tunnelRemoteAddress: "127.0.0.1")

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
            let servers = try dns.servers.map { try text($0) }
            let dnsSettings = NEDNSSettings(servers: servers)
            dnsSettings.searchDomains = dns.searchDomains.isEmpty ? nil : dns.searchDomains
            // `[""]` matches every name: without it a split tunnel only
            // sends the names of its search domains to these servers.
            dnsSettings.matchDomains = dns.matchDomains.isEmpty ? [""] : dns.matchDomains
            settings.dnsSettings = dnsSettings
        }
        settings.mtu = NSNumber(value: config.mtu)
        return settings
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
            expensive: path.isExpensive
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
