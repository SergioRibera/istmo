package dev.istmo.plugins.vpn.tunnel

import dev.istmo.runtime.Bincode
import dev.istmo.runtime.IstmoBytesOut
import dev.istmo.runtime.IstmoRuntime
import dev.istmo.runtime.PluginException

/** The Rust `TunnelHandler` failed a call, with its error. */
class TunnelHandlerException(val error: TunnelError?) :
    RuntimeException(error?.let(::describe) ?: "the tunnel handler failed")

/**
 * Calls into the app's Rust `TunnelHandler` (`istmo.vpn.handler`). It has
 * no generated client: the arguments are written here with the
 * generated codecs, in the order of the Rust trait
 * (`start(trigger, options)`, `stop(reason)`, `app_message(message)`).
 * Android has no sleep / wake, so `lifecycle` is never called.
 */
internal object IstmoTunnelHandler {

    private const val PLUGIN_ID = "istmo.vpn.handler"

    private val codecs = TunnelCodecsImpl()

    suspend fun start(trigger: StartTrigger, options: ByteArray) {
        val out = IstmoBytesOut()
        codecs.writeStartTrigger(out, trigger)
        Bincode.writeBytes(out, options)
        try {
            IstmoRuntime.call(PLUGIN_ID, "start", out.toExactArray())
        } catch (e: PluginException) {
            val error = runCatching { codecs.readTunnelError(e.payload, 0).value }.getOrNull()
            throw TunnelHandlerException(error)
        }
    }

    /**
     * `VpnClient::send_message`: the handler's answer, or a
     * [TunnelHandlerException] carrying its error.
     */
    suspend fun appMessage(message: ByteArray): ByteArray {
        val out = IstmoBytesOut()
        Bincode.writeBytes(out, message)
        val reply = try {
            IstmoRuntime.call(PLUGIN_ID, "app_message", out.toExactArray())
        } catch (e: PluginException) {
            val error = runCatching { codecs.readTunnelError(e.payload, 0).value }.getOrNull()
            throw TunnelHandlerException(error)
        }
        return Bincode.readBytes(reply, 0).value
    }

    /** Never throws: the tunnel goes down whatever the handler answers. */
    suspend fun stop(reason: StopReason) {
        val out = IstmoBytesOut()
        codecs.writeStopReason(out, reason)
        try {
            IstmoRuntime.call(PLUGIN_ID, "stop", out.toExactArray())
        } catch (e: PluginException) {
            // `stop` is infallible in Rust; a dispatch failure changes nothing.
        }
    }
}
