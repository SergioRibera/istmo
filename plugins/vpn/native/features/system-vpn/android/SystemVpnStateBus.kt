package dev.istmo.plugins.vpn.system

import android.content.Context
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.SharedFlow

/**
 * Process-wide record of the platform VPN profile: whether this app
 * provisioned one (`VpnManager` cannot say before 13 and returns no state
 * for a profile never started) and the last cause the platform reported.
 * [changes] wakes every `states()` collector to re-read the state.
 */
object SystemVpnStateBus {

    private const val PREFS = "istmo.vpn.system"
    private const val INSTALLED = "installed"

    @Volatile
    var lastCause: SystemVpnDisconnectCause? = null
        private set

    private val pulses = MutableSharedFlow<Unit>(
        extraBufferCapacity = 1,
        onBufferOverflow = BufferOverflow.DROP_OLDEST,
    )

    val changes: SharedFlow<Unit> get() = pulses

    /** Something changed; [cause] replaces the last cause when set. */
    fun changed(cause: SystemVpnDisconnectCause?) {
        if (cause != null) lastCause = cause
        pulses.tryEmit(Unit)
    }

    fun installed(context: Context, installed: Boolean) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putBoolean(INSTALLED, installed).apply()
        if (!installed) lastCause = null
    }

    fun isInstalled(context: Context): Boolean =
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getBoolean(INSTALLED, false)
}
