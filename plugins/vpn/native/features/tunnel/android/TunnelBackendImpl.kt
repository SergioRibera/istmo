package dev.istmo.plugins.vpn.tunnel

import android.content.Context
import dev.istmo.plugins.vpn.IstmoVpnProfileStore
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
class TunnelBackendImpl(context: Context) : TunnelBackend {

    private val context: Context = context.applicationContext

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

    override suspend fun bind_to_underlay(fd: Int) {
        service().bindToUnderlay(fd)
    }

    override suspend fun provider_configuration(): ByteArray = IstmoVpnProfileStore.load(context)

    override suspend fun always_on(): AlwaysOn =
        service().alwaysOnState()
            ?: throw BackendException(TunnelError.Unsupported("always-on state needs Android 10"))

    override suspend fun send_to_app(message: ByteArray) {
        service().sendToApp(message)
    }

    // `establish` always hands over the interface descriptor.
    override suspend fun attach_packet_flow(fd: Int) {
        throw BackendException(TunnelError.Unsupported("packetFlow is iOS only"))
    }

    override suspend fun set_notification(notification: ForegroundNotification?) {
        IstmoVpnService.setNotification(context, notification?.let(::spec))
    }

    override suspend fun device_security(): DeviceSecurity = IstmoDeviceSecurity.read(context)

    override suspend fun process_exits(): List<ProcessExit> = IstmoProcessExits.read(context)

    private fun service(): IstmoVpnService =
        IstmoVpnService.current ?: throw BackendException(TunnelError.NotRunning)
}

private fun spec(n: ForegroundNotification) = IstmoVpnNotification(
    channelName = n.channelName,
    title = n.title,
    text = n.text,
    bigText = n.bigText,
    subText = n.subText,
    publicText = n.publicText,
    sinceMs = n.sinceMs?.toLong(),
    smallIcon = n.smallIcon,
    openUri = n.openUri,
    stopAction = n.stopAction,
)
