package dev.istmo.plugins.vpn.system

import android.app.Service
import android.content.Intent
import android.net.VpnManager
import android.os.IBinder

/**
 * Receives `VpnManager.ACTION_VPN_MANAGER_EVENT` (Android 13+). The system
 * delivers these events with `startService` to the provisioning package,
 * never as a broadcast, so they need a service declared with that action
 * (the plugin's `AndroidManifest.xml`). It records the cause, wakes
 * `SystemVpnClient::states` collectors and stops at once: the system only
 * grants a short background window.
 *
 * Any app can start an exported service with this action, so an event is
 * only a hint: the state collectors re-read `getProvisionedVpnProfileState`.
 */
class IstmoVpnManagerEventService : Service() {

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        intent?.let { SystemVpnStateBus.changed(cause(it)) }
        stopSelf(startId)
        return START_NOT_STICKY
    }

    override fun onBind(intent: Intent?): IBinder? = null

    internal companion object {
        fun cause(intent: Intent): SystemVpnDisconnectCause? {
            if (intent.action != VpnManager.ACTION_VPN_MANAGER_EVENT) return null
            val categories = intent.categories ?: return null
            val recoverable = intent.getIntExtra(VpnManager.EXTRA_ERROR_CLASS, 0) == VpnManager.ERROR_CLASS_RECOVERABLE
            val code = intent.getIntExtra(VpnManager.EXTRA_ERROR_CODE, -1)
            return when {
                VpnManager.CATEGORY_EVENT_DEACTIVATED_BY_USER in categories -> SystemVpnDisconnectCause.DeactivatedByUser
                VpnManager.CATEGORY_EVENT_IKE_ERROR in categories && code >= 0 ->
                    SystemVpnDisconnectCause.Failed(Failure(FailureKind.Ike(code.toUInt()), recoverable))
                VpnManager.CATEGORY_EVENT_NETWORK_ERROR in categories -> {
                    val kind = when (code) {
                        VpnManager.ERROR_CODE_NETWORK_UNKNOWN_HOST -> FailureKind.UnknownHost
                        VpnManager.ERROR_CODE_NETWORK_PROTOCOL_TIMEOUT -> FailureKind.Timeout
                        VpnManager.ERROR_CODE_NETWORK_LOST -> FailureKind.NetworkLost
                        else -> FailureKind.NetworkIo
                    }
                    SystemVpnDisconnectCause.Failed(Failure(kind, recoverable))
                }
                // CATEGORY_EVENT_ALWAYS_ON_STATE_CHANGED: only the state changed.
                else -> null
            }
        }
    }
}
