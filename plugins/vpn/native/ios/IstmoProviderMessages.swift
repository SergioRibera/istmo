import Foundation

/// The provider messages `VpnBackendImpl` sends with
/// `NETunnelProviderSession.sendProviderMessage` and
/// `IstmoPacketTunnelProvider.handleAppMessage` answers. The first byte is
/// the kind.
enum IstmoProviderMessage {

    /// `[call] + message` → `TunnelHandler::app_message`. Answer:
    /// `[ok] + reply` or `[failed] + UTF-8 error`.
    static let call: UInt8 = 0

    /// `[poll]` → the next `Tunnel::send_to_app` message. Answer:
    /// `[ok] + message`, or empty when none came within
    /// [IstmoAppMailbox.pollTimeout] (poll again).
    static let poll: UInt8 = 1

    static let ok: UInt8 = 0
    static let failed: UInt8 = 1

    static func frame(_ kind: UInt8, _ body: Data) -> Data {
        var out = Data([kind])
        out.append(body)
        return out
    }

    /// `(kind, body)`, or `nil` for an empty message.
    static func split(_ message: Data) -> (UInt8, Data)? {
        guard !message.isEmpty else { return nil }
        let start = message.startIndex
        return (message[start], message.subdata(in: (start + 1)..<message.endIndex))
    }
}

/// Messages from the tunnel to the app. iOS has no push from a provider
/// to its app, so the app keeps one `poll` pending; this answers it with
/// the next message, or empty after [pollTimeout].
final class IstmoAppMailbox: @unchecked Sendable {

    static let capacity = 64
    static let pollTimeout: Double = 20

    private let lock = NSLock()
    private var queue: [Data] = []
    private var waiting: ((Data?) -> Void)?
    private var generation: UInt64 = 0

    /// `Tunnel::send_to_app`: to the waiting poll, else queued (oldest
    /// dropped beyond [capacity]).
    func send(_ message: Data) {
        let reply: ((Data?) -> Void)? = lock.vpnLocked {
            if let waiting {
                self.waiting = nil
                return waiting
            }
            queue.append(message)
            if queue.count > Self.capacity {
                queue.removeFirst()
            }
            return nil
        }
        reply?(IstmoProviderMessage.frame(IstmoProviderMessage.ok, message))
    }

    func poll(_ reply: @escaping (Data?) -> Void) {
        enum Next {
            case message(Data, previous: ((Data?) -> Void)?)
            case wait(UInt64, previous: ((Data?) -> Void)?)
        }
        let next: Next = lock.vpnLocked {
            // A newer poll replaces an older one (the app restarted it).
            let previous = waiting
            waiting = nil
            if !queue.isEmpty {
                return .message(queue.removeFirst(), previous: previous)
            }
            waiting = reply
            generation += 1
            return .wait(generation, previous: previous)
        }
        switch next {
        case .message(let message, let previous):
            previous?(Data())
            reply(IstmoProviderMessage.frame(IstmoProviderMessage.ok, message))
        case .wait(let mine, let previous):
            previous?(Data())
            DispatchQueue.global().asyncAfter(deadline: .now() + Self.pollTimeout) { [weak self] in
                self?.expire(mine)
            }
        }
    }

    /// The tunnel stopped: release the pending poll, drop the queue.
    func close() {
        let reply: ((Data?) -> Void)? = lock.vpnLocked {
            queue.removeAll()
            let waiting = self.waiting
            self.waiting = nil
            return waiting
        }
        reply?(Data())
    }

    private func expire(_ mine: UInt64) {
        let reply: ((Data?) -> Void)? = lock.vpnLocked {
            guard generation == mine, let waiting else { return nil }
            self.waiting = nil
            return waiting
        }
        reply?(Data())
    }
}

extension NSLock {
    /// `withLock`, which Foundation only has from iOS 16.
    func vpnLocked<T>(_ body: () throws -> T) rethrows -> T {
        lock()
        defer { unlock() }
        return try body()
    }
}
