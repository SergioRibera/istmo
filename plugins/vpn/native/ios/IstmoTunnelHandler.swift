import Foundation
import IstmoRuntime

/// Calls into the app's Rust `TunnelHandler` (`istmo.vpn.handler`). It has
/// no generated client: the arguments are written here with the generated
/// codecs, in the order of the Rust trait (`start(trigger, options)`,
/// `stop(reason)`, `lifecycle(event)`, `app_message(message)`).
public enum IstmoTunnelHandler {

    /// `startVPNTunnel(options:)` key carrying the bytes given to
    /// `VpnClient::start`.
    public static let optionsKey = "istmo.vpn.options"

    /// `NETunnelProviderProtocol.providerConfiguration` key carrying
    /// `VpnProfile.provider_configuration`.
    public static let providerConfigurationKey = "istmo.vpn.provider_configuration"

    static let pluginId = "istmo.vpn.handler"

    /// Throws the handler's `Tunnel.TunnelError`, or `.failed` when the
    /// call itself failed.
    static func start(trigger: Tunnel.StartTrigger, options: Data) async throws {
        let codecs = TunnelCodecsImpl()
        var payload = Data()
        codecs.writeStartTrigger(&payload, trigger)
        Bincode.writeData(&payload, options)
        do {
            _ = try await IstmoRuntime.shared.call(pluginId: pluginId, method: "start", payload: payload)
        } catch let failure as PluginException {
            var cursor = Bincode.Cursor(failure.payload)
            if let error = try? codecs.readTunnelError(&cursor) {
                throw error
            }
            throw Tunnel.TunnelError.failed("the tunnel handler failed")
        } catch {
            throw Tunnel.TunnelError.failed("the tunnel handler is not reachable: \(error)")
        }
    }

    /// `sleep` / `wake`; returns once the handler did.
    static func lifecycle(_ event: Tunnel.LifecycleEvent) async {
        var payload = Data()
        TunnelCodecsImpl().writeLifecycleEvent(&payload, event)
        _ = await IstmoRuntime.shared.callVoid(pluginId: pluginId, method: "lifecycle", payload: payload)
    }

    /// `VpnClient::send_message`: the handler's answer. Throws its
    /// `Tunnel.TunnelError`, or `.failed` when the call itself failed.
    static func appMessage(_ message: Data) async throws -> Data {
        let codecs = TunnelCodecsImpl()
        var payload = Data()
        Bincode.writeData(&payload, message)
        let reply: Data
        do {
            reply = try await IstmoRuntime.shared.call(pluginId: pluginId, method: "app_message", payload: payload)
        } catch let failure as PluginException {
            var cursor = Bincode.Cursor(failure.payload)
            if let error = try? codecs.readTunnelError(&cursor) {
                throw error
            }
            throw Tunnel.TunnelError.failed("the tunnel handler failed")
        } catch {
            throw Tunnel.TunnelError.failed("the tunnel handler is not reachable: \(error)")
        }
        var cursor = Bincode.Cursor(reply)
        return try Bincode.readData(&cursor)
    }

    /// Never throws: the tunnel goes down whatever the handler answers.
    static func stop(reason: Tunnel.StopReason) async {
        var payload = Data()
        TunnelCodecsImpl().writeStopReason(&payload, reason)
        _ = await IstmoRuntime.shared.callVoid(pluginId: pluginId, method: "stop", payload: payload)
    }
}
