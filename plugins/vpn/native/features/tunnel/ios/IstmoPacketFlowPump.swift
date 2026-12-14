import Foundation
import NetworkExtension
#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif

/// Bridges the provider's `NEPacketTunnelFlow` to one end of the datagram
/// socket pair Rust created (`TunnelClient::open` when no `utun`
/// descriptor is found, or `PacketPath::PacketFlow`). Every datagram is
/// one bare IP packet.
///
/// Owns `fd`: closes it once stopped. Rust set the socket's buffers and a
/// receive timeout, so the reader notices [stop] within a second even if
/// nothing arrives.
final class IstmoPacketFlowPump: @unchecked Sendable {

    private let fd: Int32
    private let flow: NEPacketTunnelFlow
    private let lock = NSLock()
    private var stopped = false

    init(fd: Int32, flow: NEPacketTunnelFlow) {
        self.fd = fd
        self.flow = flow
    }

    func start() {
        readFromFlow()
        DispatchQueue(label: "istmo.vpn.packet-flow", qos: .userInitiated).async { [self] in
            readFromSocket()
        }
    }

    /// Idempotent; the reader closes the socket when it sees it.
    func stop() {
        lock.vpnLocked { stopped = true }
    }

    private var isStopped: Bool {
        lock.vpnLocked { stopped }
    }

    /// Packets the system routed into the tunnel → Rust.
    private func readFromFlow() {
        flow.readPackets { [weak self] packets, _ in
            guard let self, !self.isStopped else { return }
            for packet in packets {
                // Never block the flow's callback: when Rust falls behind
                // the packet is dropped (`EAGAIN`), as a full interface
                // queue would.
                let sent = packet.withUnsafeBytes { raw in
                    send(self.fd, raw.baseAddress, raw.count, Int32(MSG_DONTWAIT))
                }
                // Rust dropped its end: nobody reads any more.
                if sent < 0 && (errno == ECONNREFUSED || errno == ENOTCONN || errno == EPIPE) {
                    self.stop()
                    return
                }
            }
            self.readFromFlow()
        }
    }

    /// Packets Rust wrote → the system.
    private func readFromSocket() {
        var buffer = [UInt8](repeating: 0, count: 65_536)
        while !isStopped {
            let count = buffer.withUnsafeMutableBytes { raw in recv(fd, raw.baseAddress, raw.count, 0) }
            if count > 0 {
                let family = buffer[0] >> 4 == 6 ? Int32(AF_INET6) : Int32(AF_INET)
                _ = flow.writePackets([Data(Array(buffer[0..<count]))], withProtocols: [NSNumber(value: family)])
            } else if count < 0 && (errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR) {
                // Receive timeout: look at `stopped` again.
                continue
            } else {
                break
            }
        }
        stop()
        close(fd)
    }
}
