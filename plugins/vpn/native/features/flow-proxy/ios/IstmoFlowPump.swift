import Foundation
import Network
import NetworkExtension

/// Pumps one `NEAppProxyFlow` through the native end of the socket pair
/// the Rust `FlowBridge` created, in the bridge's framing:
///
/// ```text
/// frame = u32 big-endian body length, body
/// TCP body = stream bytes; an empty body ends that direction
/// UDP body = u8 host length, host (UTF-8), u16 big-endian port, payload
/// ```
///
/// The pump reads the next chunk from the flow only after the previous one
/// went into the socket, so a slow Rust reader slows the app down instead
/// of growing a buffer. The Rust end closing closes the flow.
final class IstmoFlowPump: @unchecked Sendable {

    private let flow: NEAppProxyFlow
    private let socket: FileHandle
    /// Serialises socket writes, the frame parser and closing.
    private let queue = DispatchQueue(label: "istmo.flow-proxy.pump")
    private var inbound = Data()
    private var closed = false

    /// Retains every live pump until it closes; `close` also drops the
    /// socket handler, which breaks the pump's only cycle.
    private static let lock = NSLock()
    private nonisolated(unsafe) static var live: [ObjectIdentifier: IstmoFlowPump] = [:]

    private init(flow: NEAppProxyFlow, descriptor: Int32) {
        self.flow = flow
        socket = FileHandle(fileDescriptor: descriptor, closeOnDealloc: true)
    }

    /// Opens `flow` and starts pumping it through `descriptor`, which the
    /// pump owns from now on.
    static func start(_ flow: NEAppProxyFlow, descriptor: Int32) {
        let pump = IstmoFlowPump(flow: flow, descriptor: descriptor)
        lock.lock()
        live[ObjectIdentifier(pump)] = pump
        lock.unlock()
        let opened: @Sendable (Error?) -> Void = { error in
            if let error {
                pump.close(error)
                return
            }
            pump.socket.readabilityHandler = { handle in
                let data = handle.availableData
                pump.queue.async { pump.fromRust(data) }
            }
            pump.read()
        }
        // iOS 18 moved flows to `Network.NWEndpoint`; the `NWHostEndpoint`
        // API stays for older systems.
        if #available(iOS 18.0, macOS 15.0, *) {
            flow.open(withLocalFlowEndpoint: nil, completionHandler: opened)
        } else {
            flow.open(withLocalEndpoint: nil, completionHandler: opened)
        }
    }

    // MARK: - App → Rust

    /// Reads the next chunk (TCP) or batch of datagrams (UDP) from the flow.
    /// The closures capture the pump only: the flow is reached through it.
    private func read() {
        if let tcp = flow as? NEAppProxyTCPFlow {
            readTcp(tcp)
        } else if let udp = flow as? NEAppProxyUDPFlow {
            readUdp(udp)
        }
    }

    private func readTcp(_ flow: NEAppProxyTCPFlow) {
        flow.readData { data, error in
            if let error {
                self.close(error)
                return
            }
            let chunk = data ?? Data()
            self.queue.async {
                // An empty chunk is the app closing its write side.
                guard self.send(chunk), !chunk.isEmpty else { return }
                self.read()
            }
        }
    }

    private func readUdp(_ flow: NEAppProxyUDPFlow) {
        if #available(iOS 18.0, macOS 15.0, *) {
            flow.readDatagrams { pairs, error in
                if let error {
                    self.close(error)
                    return
                }
                guard let pairs, !pairs.isEmpty else {
                    self.close(nil)
                    return
                }
                let frames = pairs.compactMap { payload, endpoint -> Data? in
                    guard let (host, port) = IstmoFlowEndpoint.hostPort(endpoint) else { return nil }
                    return Self.datagram(host: host, port: port, payload: payload)
                }
                self.sendDatagrams(frames)
            }
            return
        }
        flow.readDatagrams { datagrams, endpoints, error in
            if let error {
                self.close(error)
                return
            }
            guard let datagrams, let endpoints, !datagrams.isEmpty else {
                // No datagrams and no error: the flow is done.
                self.close(nil)
                return
            }
            let frames = zip(datagrams, endpoints).compactMap { payload, endpoint -> Data? in
                guard let host = endpoint as? NWHostEndpoint, let port = UInt16(host.port) else { return nil }
                return Self.datagram(host: host.hostname, port: port, payload: payload)
            }
            self.sendDatagrams(frames)
        }
    }

    /// Frames one batch of datagrams into the socket, then reads the next.
    private func sendDatagrams(_ frames: [Data]) {
        queue.async {
            for frame in frames {
                guard self.send(frame) else { return }
            }
            self.read()
        }
    }

    /// Writes one frame; `false` once the socket is gone. On `queue`.
    private func send(_ body: Data) -> Bool {
        guard !closed else { return false }
        var frame = Self.bigEndian(UInt32(body.count))
        frame.append(body)
        do {
            try socket.write(contentsOf: frame)
            return true
        } catch {
            close(error)
            return false
        }
    }

    // MARK: - Rust → app

    /// On `queue`.
    private func fromRust(_ data: Data) {
        guard !closed else { return }
        if data.isEmpty {
            // The Rust end closed: the flow is done.
            close(nil)
            return
        }
        inbound.append(data)
        var offset = inbound.startIndex
        while inbound.endIndex - offset >= 4 {
            let length = Int(Self.readBigEndian(inbound, at: offset))
            guard inbound.endIndex - offset - 4 >= length else { break }
            let body = inbound.subdata(in: (offset + 4) ..< (offset + 4 + length))
            offset += 4 + length
            deliver(body)
        }
        inbound = inbound.subdata(in: offset ..< inbound.endIndex)
    }

    private func deliver(_ body: Data) {
        if let tcp = flow as? NEAppProxyTCPFlow {
            if body.isEmpty {
                tcp.closeWriteWithError(nil)
                return
            }
            tcp.write(body) { error in
                if let error { self.queue.async { self.close(error) } }
            }
        } else if let udp = flow as? NEAppProxyUDPFlow {
            guard let (host, port, payload) = Self.parseDatagram(body) else { return }
            let written: @Sendable (Error?) -> Void = { error in
                if let error { self.queue.async { self.close(error) } }
            }
            if #available(iOS 18.0, macOS 15.0, *) {
                guard let endpoint = IstmoFlowEndpoint.endpoint(host: host, port: port) else { return }
                udp.writeDatagrams([(payload, endpoint)], completionHandler: written)
            } else {
                let endpoint = NWHostEndpoint(hostname: host, port: String(port))
                udp.writeDatagrams([payload], sentBy: [endpoint], completionHandler: written)
            }
        }
    }

    // MARK: - Closing

    private func close(_ error: Error?) {
        guard !closed else { return }
        closed = true
        socket.readabilityHandler = nil
        try? socket.close()
        flow.closeReadWithError(error)
        flow.closeWriteWithError(error)
        Self.lock.lock()
        Self.live[ObjectIdentifier(self)] = nil
        Self.lock.unlock()
    }

    // MARK: - Framing

    static func bigEndian(_ value: UInt32) -> Data {
        Data([UInt8(truncatingIfNeeded: value >> 24), UInt8(truncatingIfNeeded: value >> 16),
              UInt8(truncatingIfNeeded: value >> 8), UInt8(truncatingIfNeeded: value)])
    }

    static func readBigEndian(_ data: Data, at offset: Int) -> UInt32 {
        (UInt32(data[offset]) << 24) | (UInt32(data[offset + 1]) << 16)
            | (UInt32(data[offset + 2]) << 8) | UInt32(data[offset + 3])
    }

    static func datagram(host: String, port: UInt16, payload: Data) -> Data {
        let name = Array(host.utf8.prefix(255))
        var body = Data([UInt8(name.count)])
        body.append(contentsOf: name)
        body.append(contentsOf: [UInt8(port >> 8), UInt8(port & 0xff)])
        body.append(payload)
        return body
    }

    static func parseDatagram(_ body: Data) -> (String, UInt16, Data)? {
        guard !body.isEmpty else { return nil }
        let hostLength = Int(body[body.startIndex])
        let start = body.startIndex + 1
        guard body.endIndex - start >= hostLength + 2,
              let host = String(data: body.subdata(in: start ..< start + hostLength), encoding: .utf8)
        else { return nil }
        let portAt = start + hostLength
        let port = (UInt16(body[portAt]) << 8) | UInt16(body[portAt + 1])
        return (host, port, body.subdata(in: (portAt + 2) ..< body.endIndex))
    }
}

/// `Network.NWEndpoint` ↔ the bridge's host and port (iOS 18 flow API).
enum IstmoFlowEndpoint {
    /// Host text and port of a `.hostPort` endpoint; `nil` for any other
    /// kind (a flow endpoint is always host and port).
    static func hostPort(_ endpoint: Network.NWEndpoint) -> (String, UInt16)? {
        guard case let .hostPort(host, port) = endpoint else { return nil }
        let text: String
        switch host {
        case .name(let name, _): text = name
        case .ipv4(let address): text = "\(address)"
        case .ipv6(let address): text = "\(address)"
        @unknown default: text = "\(host)"
        }
        return (text, port.rawValue)
    }

    static func endpoint(host: String, port: UInt16) -> Network.NWEndpoint? {
        guard let port = Network.NWEndpoint.Port(rawValue: port) else { return nil }
        return .hostPort(host: Network.NWEndpoint.Host(host), port: port)
    }
}
