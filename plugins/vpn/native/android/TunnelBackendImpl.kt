package dev.istmo.plugins.vpn.tunnel

import android.content.Context
import dev.istmo.runtime.BackendException
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.filterNotNull

/**
 * Reference Android backend for `istmo.vpn.tunnel`: forwards to the
 * running [IstmoVpnService]. Calls made while no service runs fail with
 * `TunnelError.NotRunning`.
 *
 * Context-bound in the generated registry, so it is also registered when
 * the system starts the service for always-on without an activity.
 */
class TunnelBackendImpl(
    @Suppress("UNUSED_PARAMETER") context: Context,
) : TunnelBackend {

    override suspend fun establish(config: TunnelConfig): Established =
        Established(fd = service().establish(config))

    override suspend fun protect(fd: Int) {
        if (!service().protect(fd)) throw BackendException(TunnelError.ProtectFailed)
    }

    // Android shows no reconnecting state for VPNs.
    override suspend fun set_reasserting(reasserting: Boolean) {}

    override suspend fun stop(error: TunnelError?) {
        service().stopFromRust(error)
    }

    override fun underlay(): Flow<UnderlayPath> = IstmoVpnService.underlay.filterNotNull()

    private fun service(): IstmoVpnService =
        IstmoVpnService.current ?: throw BackendException(TunnelError.NotRunning)
}
