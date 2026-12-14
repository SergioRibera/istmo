import Foundation
import IstmoRuntime

/// Calls into the extension's Rust `ProxyHandler`
/// (`istmo.vpn.flow_proxy.handler`, a `FlowBridge`). It has no generated
/// client: the arguments are written here with the generated codecs, in
/// the order of the Rust trait (`start(kind, options)`, `stop(kind,
/// reason)`, `open_flow(flow)`); `tests/handler_wire.rs` pins the bytes.
public enum IstmoProxyHandler {

    /// `providerConfiguration` key carrying `DnsProxyProfile.options`; the
    /// extension hands its value to `FlowHandler::start`. MDM payloads put
    /// the same key (data) in their vendor configuration for an app proxy.
    public static let optionsKey = "istmo.options"

    static let pluginId = "istmo.vpn.flow_proxy.handler"

    /// Throws the handler's `ProxyProvider.ProxyError`, or `.failed` when
    /// the call itself failed.
    static func start(kind: ProxyProvider.ProxyKind, options: Data) async throws {
        let codecs = ProxyProviderCodecsImpl()
        var payload = Data()
        codecs.writeProxyKind(&payload, kind)
        Bincode.writeData(&payload, options)
        _ = try await call("start", payload)
    }

    /// Never throws: the provider stops whatever the handler answers.
    static func stop(kind: ProxyProvider.ProxyKind, reason: ProxyProvider.StopReason) async {
        let codecs = ProxyProviderCodecsImpl()
        var payload = Data()
        codecs.writeProxyKind(&payload, kind)
        codecs.writeStopReason(&payload, reason)
        _ = await IstmoRuntime.shared.callVoid(pluginId: pluginId, method: "stop", payload: payload)
    }

    /// The descriptor of the native end of the flow's socket pair, owned
    /// by the caller from now on.
    static func openFlow(_ flow: ProxyProvider.FlowInfo) async throws -> Int32 {
        var payload = Data()
        ProxyProviderCodecsImpl().writeFlowInfo(&payload, flow)
        let reply = try await call("open_flow", payload)
        var cursor = Bincode.Cursor(reply)
        do {
            return try Bincode.readVarintI32(&cursor)
        } catch {
            throw ProxyProvider.ProxyError.failed("the proxy handler sent no descriptor")
        }
    }

    private static func call(_ method: String, _ payload: Data) async throws -> Data {
        do {
            return try await IstmoRuntime.shared.call(pluginId: pluginId, method: method, payload: payload)
        } catch let failure as PluginException {
            var cursor = Bincode.Cursor(failure.payload)
            if let error = try? ProxyProviderCodecsImpl().readProxyError(&cursor) {
                throw error
            }
            throw ProxyProvider.ProxyError.failed("the proxy handler failed")
        } catch {
            throw ProxyProvider.ProxyError.failed("the proxy handler is not reachable: \(error)")
        }
    }
}
