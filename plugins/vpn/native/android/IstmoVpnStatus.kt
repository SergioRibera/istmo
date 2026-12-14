package dev.istmo.plugins.vpn

import android.content.Context
import android.net.VpnService
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/**
 * The tunnel's state in this process, written by
 * [dev.istmo.plugins.vpn.tunnel.IstmoVpnService] and read by
 * [VpnBackendImpl]. Both run in the app process.
 */
object IstmoVpnStatus {

    private val flow = MutableStateFlow(
        VpnState(status = VpnStatus.Disconnected, cause = null, connectedSinceMs = null),
    )

    val states: StateFlow<VpnState> = flow.asStateFlow()

    fun connecting() = set(VpnStatus.Connecting, null)

    fun connected() {
        flow.value = VpnState(
            status = VpnStatus.Connected,
            cause = null,
            connectedSinceMs = System.currentTimeMillis().toULong(),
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

    fun current(context: Context): VpnState = withConsent(context, flow.value)

    /** `Disconnected` reads as `Invalid` while consent is missing, as on iOS. */
    fun withConsent(context: Context, state: VpnState): VpnState =
        if (state.status == VpnStatus.Disconnected && VpnService.prepare(context) != null) {
            state.copy(status = VpnStatus.Invalid)
        } else {
            state
        }

    private fun set(status: VpnStatus, cause: DisconnectCause?) {
        flow.value = VpnState(status = status, cause = cause, connectedSinceMs = null)
    }
}
