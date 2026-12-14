import Foundation
import IstmoRuntime
import NetworkExtension

/// Base class of an app's packet tunnel provider. It starts the Rust
/// runtime of the extension's static library, hosts `istmo.vpn.tunnel`
/// ([TunnelBackendImpl]) and forwards the system's start / stop to the
/// Rust `TunnelHandler`.
///
/// The extension's principal class is a one-line subclass (see
/// `templates/ios-packet-tunnel/PacketTunnelProvider.swift`):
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

    open override func startTunnel(
        options: [String: NSObject]?,
        completionHandler: @escaping (Error?) -> Void
    ) {
        Self.current = self
        if case .failure(let error) = Self.runtime {
            completionHandler(error)
            return
        }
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
            if Self.current === self {
                Self.current = nil
            }
            completionHandler()
        }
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
