package dev.istmo.plugins.vpn

import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/**
 * The tunnel's state, kept where the tunnel runs: written by
 * [dev.istmo.plugins.vpn.tunnel.IstmoVpnService] and handed to the app
 * through the service's link ([IstmoTunnelLinkClient] mirrors it), so it
 * reaches the app whether the tunnel runs in the app's process or in one
 * of its own (`tunnel-process`).
 */
object IstmoVpnStatus {

    private val flow = MutableStateFlow(
        VpnState(status = VpnStatus.Disconnected, cause = null, connectedSinceMs = null),
    )

    /** Called with every new state, on the thread that set it, in order. */
    private val listeners = CopyOnWriteArrayList<(VpnState) -> Unit>()

    val states: StateFlow<VpnState> = flow.asStateFlow()

    /**
     * Hear every state as it is set, before anything else runs on that
     * thread (the service ends right after publishing its last state).
     */
    fun addListener(listener: (VpnState) -> Unit) {
        listeners.add(listener)
    }

    fun removeListener(listener: (VpnState) -> Unit) {
        listeners.remove(listener)
    }

    fun connecting() = set(VpnStatus.Connecting, null)

    fun connected() {
        publish(
            VpnState(
                status = VpnStatus.Connected,
                cause = null,
                connectedSinceMs = System.currentTimeMillis().toULong(),
            ),
        )
    }

    fun disconnecting() = set(VpnStatus.Disconnecting, null)

    /** Down: revoked by the system, failed with [failure], or stopped on request. */
    fun disconnected(revoked: Boolean, failure: String?) {
        val cause = when {
            failure != null -> DisconnectCause.Failed(failure)
            revoked -> DisconnectCause.Revoked
            else -> DisconnectCause.Requested
        }
        set(VpnStatus.Disconnected, cause)
    }

    private fun set(status: VpnStatus, cause: DisconnectCause?) {
        publish(VpnState(status = status, cause = cause, connectedSinceMs = null))
    }

    /** Serialised so listeners see the states in the order the flow took them. */
    @Synchronized
    private fun publish(state: VpnState) {
        flow.value = state
        for (listener in listeners) listener(state)
    }
}
