import Foundation
import IstmoRuntime
import NetworkExtension

/// Base class of an app's packet tunnel provider. It starts the Rust
/// runtime of the extension's static library, hosts `istmo.vpn.tunnel`
/// ([TunnelBackendImpl]) and forwards the system's start / stop, sleep /
/// wake and app messages to the Rust `TunnelHandler`.
///
/// `istmo-build` makes it the extension's principal class when the app
/// declares `[[app.ios_extension]] point = "packet-tunnel"`. A hand-made
/// target can also subclass it:
///
/// ```swift
/// final class PacketTunnelProvider: IstmoPacketTunnelProvider {}
/// ```
///
/// `startTunnel` completes once `TunnelHandler::start` returns: the system
/// shows the tunnel connected on success, failed with the handler's error
/// otherwise.
open class IstmoPacketTunnelProvider: NEPacketTunnelProvider {

    /// The provider of this extension process while a tunnel runs.
    public private(set) nonisolated(unsafe) static weak var current: IstmoPacketTunnelProvider?

    /// The runtime starts once per process; a second `startTunnel` in the
    /// same process reuses it.
    private static let runtime: Result<Void, Error> = {
        do {
            try IstmoRuntime.shared.start()
        } catch {
            return .failure(error)
        }
        IstmoRuntime.shared.registerHandler(
            TunnelDispatcher.PLUGIN_ID,
            TunnelDispatcher(backend: TunnelBackendImpl(), codecs: TunnelCodecsImpl())
        )
        return .success(())
    }()

    private let mailbox = IstmoAppMailbox()
    private let lock = NSLock()
    private var pump: IstmoPacketFlowPump?

    open override func startTunnel(
        options: [String: NSObject]?,
        completionHandler: @escaping (Error?) -> Void
    ) {
        Self.current = self
        if case .failure(let error) = Self.runtime {
            completionHandler(error)
            return
        }
        IstmoUnderlayMonitor.shared.start()
        // The app's `startVPNTunnel(options:)` carries the bytes; on-demand
        // rules and the Settings toggle start without options.
        let options = (options?[IstmoTunnelHandler.optionsKey] as? NSData).map { Data(referencing: $0) }
        let trigger: Tunnel.StartTrigger = options == nil ? .onDemand : .app
        Task {
            do {
                try await IstmoTunnelHandler.start(trigger: trigger, options: options ?? Data())
                completionHandler(nil)
            } catch {
                completionHandler(error)
            }
        }
    }

    open override func stopTunnel(
        with reason: NEProviderStopReason,
        completionHandler: @escaping () -> Void
    ) {
        Task {
            await IstmoTunnelHandler.stop(reason: Self.stopReason(reason))
            replacePump(with: nil)
            mailbox.close()
            if Self.current === self {
                Self.current = nil
            }
            completionHandler()
        }
    }

    /// The system waits for `completionHandler` before sleeping.
    open override func sleep(completionHandler: @escaping () -> Void) {
        guard case .success = Self.runtime else {
            completionHandler()
            return
        }
        Task {
            await IstmoTunnelHandler.lifecycle(.sleep)
            completionHandler()
        }
    }

    open override func wake() {
        guard case .success = Self.runtime else { return }
        Task { await IstmoTunnelHandler.lifecycle(.wake) }
    }

    /// `VpnBackendImpl.send_message` / `tunnel_messages`
    /// (see [IstmoProviderMessage]).
    open override func handleAppMessage(_ messageData: Data, completionHandler: ((Data?) -> Void)?) {
        guard let (kind, body) = IstmoProviderMessage.split(messageData), case .success = Self.runtime else {
            completionHandler?(nil)
            return
        }
        switch kind {
        case IstmoProviderMessage.call:
            Task {
                do {
                    let reply = try await IstmoTunnelHandler.appMessage(body)
                    completionHandler?(IstmoProviderMessage.frame(IstmoProviderMessage.ok, reply))
                } catch {
                    let text = Data(Array("\(error)".utf8))
                    completionHandler?(IstmoProviderMessage.frame(IstmoProviderMessage.failed, text))
                }
            }
        case IstmoProviderMessage.poll:
            mailbox.poll { completionHandler?($0) }
        default:
            completionHandler?(nil)
        }
    }

    /// `Tunnel::send_to_app`.
    func sendToApp(_ message: Data) {
        mailbox.send(message)
    }

    /// `Tunnel::attach_packet_flow`: pump `packetFlow` through `fd`,
    /// replacing an earlier pump.
    func attachPacketFlow(fd: Int32) {
        let next = IstmoPacketFlowPump(fd: fd, flow: packetFlow)
        replacePump(with: next)
        next.start()
    }

    private func replacePump(with next: IstmoPacketFlowPump?) {
        let previous: IstmoPacketFlowPump? = lock.vpnLocked {
            let previous = pump
            pump = next
            return previous
        }
        previous?.stop()
    }

    static func stopReason(_ reason: NEProviderStopReason) -> Tunnel.StopReason {
        switch reason {
        case .userInitiated:
            return .requested
        case .configurationDisabled, .configurationRemoved:
            return .revoked
        case .superceded:
            return .superseded
        case .providerFailed, .connectionFailed, .authenticationCanceled, .configurationFailed:
            return .failed
        default:
            return .system
        }
    }
}
