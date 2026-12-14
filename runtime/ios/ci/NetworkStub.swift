// Stand-in for the Network framework surface the vpn native backends use:
// the path monitor of the packet tunnel extension and the endpoints of
// the iOS 18 flow API.

import Foundation

public struct NWInterface: Hashable, Sendable {
    public enum InterfaceType: Hashable, Sendable {
        case other, wifi, cellular, wiredEthernet, loopback
    }
    public let type: InterfaceType
    public let name: String
    public let index: Int
}

public struct NWPath: Sendable {
    public enum Status: Sendable { case satisfied, unsatisfied, requiresConnection }
    public let status: Status
    public let isExpensive: Bool
    public let availableInterfaces: [NWInterface]
    public func usesInterfaceType(_ type: NWInterface.InterfaceType) -> Bool { false }
}

public final class NWPathMonitor: @unchecked Sendable {
    public init() {}
    public init(prohibitedInterfaceTypes: [NWInterface.InterfaceType]) {}
    public var pathUpdateHandler: (@Sendable (NWPath) -> Void)?
    public func start(queue: DispatchQueue) {}
    public func cancel() {}
}

public struct IPv4Address: Hashable, Sendable, CustomDebugStringConvertible {
    public var debugDescription: String { "" }
}

public struct IPv6Address: Hashable, Sendable, CustomDebugStringConvertible {
    public var debugDescription: String { "" }
}

public enum NWEndpoint: Hashable, Sendable {
    public enum Host: Hashable, Sendable, CustomDebugStringConvertible {
        case name(String, NWInterface?)
        case ipv4(IPv4Address)
        case ipv6(IPv6Address)
        public init(_ string: String) { self = .name(string, nil) }
        public var debugDescription: String { "" }
    }

    public struct Port: Hashable, Sendable {
        public let rawValue: UInt16
        public init?(rawValue: UInt16) { self.rawValue = rawValue }
    }

    case hostPort(host: Host, port: Port)
    case service(name: String, type: String, domain: String, interface: NWInterface?)
}
