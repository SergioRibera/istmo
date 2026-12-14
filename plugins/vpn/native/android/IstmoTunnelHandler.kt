package dev.istmo.plugins.vpn.tunnel

import dev.istmo.runtime.Bincode
import dev.istmo.runtime.IstmoBytesOut
import dev.istmo.runtime.IstmoRuntime
import dev.istmo.runtime.PluginException

/** The Rust `TunnelHandler` refused to start, with its error. */
class TunnelStartException(val error: TunnelError?) :
    RuntimeException(error?.let(::describe) ?: "the tunnel handler failed")

/**
 * Calls into the app's Rust `TunnelHandler` (`istmo.vpn.handler`). It has
 * no generated client: the arguments are written here with the
 * generated codecs, in the order of the Rust trait
 * (`start(trigger, options)`, `stop(reason)`).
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
            throw TunnelStartException(error)
        }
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
