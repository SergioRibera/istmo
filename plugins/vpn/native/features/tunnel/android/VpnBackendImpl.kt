package dev.istmo.plugins.vpn

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.VpnService
import android.os.Build
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.contract.ActivityResultContracts
import dev.istmo.plugins.vpn.tunnel.IstmoVpnNotification
import dev.istmo.plugins.vpn.tunnel.IstmoVpnService
import dev.istmo.plugins.vpn.tunnel.TunnelHandlerException
import dev.istmo.plugins.vpn.tunnel.describe
import dev.istmo.runtime.BackendException
import dev.istmo.runtime.IstmoActivityBound
import java.lang.ref.WeakReference
import kotlin.coroutines.resume
import kotlinx.coroutines.CancellableContinuation
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.withContext

/**
 * Reference Android backend for `istmo.vpn`: consent through
 * `VpnService.prepare`, start / stop of [IstmoVpnService], status from
 * [IstmoVpnStatus], the service's notification, and the app's battery
 * optimization.
 *
 * The consent and battery dialogs run through the host activity's
 * `ActivityResultRegistry` under fixed keys, so a dialog still open
 * across a recreation reports to the new activity ([IstmoActivityBound]).
 * Registering it by hand:
 *
 * ```kotlin
 * val backend = VpnBackendImpl(this)
 * IstmoRuntime.registerHandler(VpnDispatcher.PLUGIN_ID, VpnDispatcher(backend, VpnCodecsImpl()))
 * ```
 */
class VpnBackendImpl(
    // Only used to register the consent launcher; not kept.
    activity: ComponentActivity,
) : VpnBackend, IstmoActivityBound {

    private val context: Context = activity.applicationContext

    /** One system dialog (consent or battery) at a time. */
    private val dialogMutex = Mutex()

    /** The dialog showing; its launcher's result resumes it. */
    @Volatile
    private var pending: CancellableContinuation<Boolean>? = null

    /** Activity whose registry holds [launchers]; weak, never kept alive. */
    @Volatile
    private var hostRef = WeakReference<ComponentActivity>(null)

    // Declared after [hostRef], which [register] sets.
    @Volatile
    private var launchers: Launchers = register(activity)

    override fun attachActivity(activity: Activity) {
        // The registry only hands over activities of the declared class.
        val host = activity as ComponentActivity
        // Registering the key again on the same registry replaces it, and
        // unregistering the old launcher would then drop the new one.
        if (host === hostRef.get()) return
        val next = register(host)
        val previous = launchers
        launchers = next
        previous.consent.unregister()
        previous.battery.unregister()
    }

    private class Launchers(
        val consent: ActivityResultLauncher<Intent>,
        val battery: ActivityResultLauncher<Intent>,
    )

    private fun register(activity: ComponentActivity): Launchers {
        hostRef = WeakReference(activity)
        fun launcher(key: String) = activity.activityResultRegistry.register(
            key,
            ActivityResultContracts.StartActivityForResult(),
        ) result@{ result ->
            val cont = pending ?: return@result
            pending = null
            cont.resume(result.resultCode == Activity.RESULT_OK)
        }
        return Launchers(consent = launcher(CONSENT_KEY), battery = launcher(BATTERY_KEY))
    }

    /**
     * Show [intent] through the launcher [pick] chooses and return whether
     * it answered `RESULT_OK`. Throws `VpnError.NoActivity` without a live
     * host, and lets `ActivityNotFoundException` through.
     */
    private suspend fun showDialog(intent: Intent, pick: (Launchers) -> ActivityResultLauncher<Intent>): Boolean {
        if (!dialogMutex.tryLock()) {
            throw BackendException(VpnError.Platform("a system dialog is already showing"))
        }
        try {
            return withContext(Dispatchers.Main) {
                val host = hostRef.get()
                if (host == null || host.isFinishing || host.isDestroyed) {
                    throw BackendException(VpnError.NoActivity)
                }
                suspendCancellableCoroutine { cont ->
                    pending = cont
                    cont.invokeOnCancellation { pending = null }
                    try {
                        pick(launchers).launch(intent)
                    } catch (e: ActivityNotFoundException) {
                        pending = null
                        cont.resumeWith(Result.failure(e))
                    } catch (e: RuntimeException) {
                        pending = null
                        val error = VpnError.Platform(e.message ?: "the system dialog failed to open")
                        cont.resumeWith(Result.failure(BackendException(error)))
                    }
                }
            }
        } finally {
            dialogMutex.unlock()
        }
    }

    override suspend fun capabilities(): VpnCapabilities {
        val q = Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q
        return VpnCapabilities(
            onDemand = false,
            alwaysOnSettings = true,
            alwaysOnState = q,
            excludedRoutes = Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU,
            splitDns = false,
            encryptedDns = false,
            perApp = true,
            httpProxy = q,
            pacProxy = false,
            metered = q,
            includeAllNetworks = false,
            enforceRoutes = false,
            excludeCellularServices = false,
            excludeDeviceCommunication = false,
            disconnectCause = true,
        )
    }

    override suspend fun consent(): Consent =
        if (VpnService.prepare(context) == null) Consent.Granted else Consent.Required

    override suspend fun prepare(profile: VpnProfile): Consent {
        // The only part of a profile Android keeps: what an always-on
        // start reads through `Tunnel::provider_configuration`.
        IstmoVpnProfileStore.save(context, profile.providerConfiguration)
        val intent = VpnService.prepare(context) ?: return Consent.Granted
        val granted = try {
            showDialog(intent) { it.consent }
        } catch (e: ActivityNotFoundException) {
            throw BackendException(VpnError.Platform(e.message ?: "no VPN consent dialog"))
        }
        return if (granted) Consent.Granted else Consent.Denied
    }

    override suspend fun start(options: ByteArray) {
        if (VpnService.prepare(context) != null) throw BackendException(VpnError.ConsentRequired)
        try {
            IstmoVpnService.start(context, options)
        } catch (e: RuntimeException) {
            // Background start restrictions or a missing manifest entry.
            throw BackendException(VpnError.Platform(e.message ?: "the VPN service did not start"))
        }
    }

    override suspend fun stop() {
        IstmoVpnService.stop(context)
    }

    override suspend fun state(): VpnState = IstmoVpnStatus.current(context)

    override fun states(): Flow<VpnState> =
        IstmoVpnStatus.states.map { IstmoVpnStatus.withConsent(context, it) }

    override suspend fun set_on_demand(on_demand: OnDemand) {
        throw BackendException(
            VpnError.Unsupported("on-demand rules are iOS only; Android always-on is a system setting"),
        )
    }

    // Android keeps no VPN profile.
    override suspend fun remove_profile() {}

    override suspend fun open_settings() {
        val intent = Intent(Settings.ACTION_VPN_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        withContext(Dispatchers.Main) {
            try {
                context.startActivity(intent)
            } catch (e: RuntimeException) {
                throw BackendException(VpnError.Platform(e.message ?: "no VPN settings screen"))
            }
        }
    }

    override suspend fun always_on(): AlwaysOn {
        val service = IstmoVpnService.current ?: throw BackendException(VpnError.NotRunning)
        val state = service.alwaysOnState()
            ?: throw BackendException(VpnError.Unsupported("always-on state needs Android 10"))
        return AlwaysOn(enabled = state.enabled, lockdown = state.lockdown)
    }

    override suspend fun send_message(message: ByteArray): ByteArray {
        val service = IstmoVpnService.current ?: throw BackendException(VpnError.NotRunning)
        return try {
            service.appMessage(message)
        } catch (e: TunnelHandlerException) {
            val detail = e.error?.let(::describe) ?: "the tunnel handler failed"
            throw BackendException(VpnError.Platform(detail))
        }
    }

    override fun tunnel_messages(): Flow<ByteArray> = IstmoVpnService.appMessages

    override suspend fun set_notification(notification: ForegroundNotification?) {
        IstmoVpnService.setNotification(context, notification?.let(::spec))
    }

    override suspend fun battery_optimization(): BatteryOptimization = IstmoBattery.state(context)

    override suspend fun request_battery_exemption(): BatteryOptimization {
        when (IstmoBattery.state(context)) {
            BatteryOptimization.Unrestricted, BatteryOptimization.NotApplicable -> Unit
            // Only the app's own page lifts a background restriction.
            BatteryOptimization.Restricted -> openSettings(IstmoBattery.appDetails(context))
            BatteryOptimization.Optimized -> try {
                showDialog(IstmoBattery.exemptionRequest(context)) { it.battery }
            } catch (missing: ActivityNotFoundException) {
                // A vendor removed the dialog: the system list, else the app's page.
                try {
                    openSettings(IstmoBattery.optimizationList())
                } catch (noList: BackendException) {
                    openSettings(IstmoBattery.appDetails(context))
                }
            }
        }
        return IstmoBattery.state(context)
    }

    /** Start a settings activity from the application context. */
    private suspend fun openSettings(intent: Intent) {
        withContext(Dispatchers.Main) {
            try {
                context.startActivity(intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
            } catch (e: RuntimeException) {
                throw BackendException(VpnError.Platform(e.message ?: "no settings screen"))
            }
        }
    }

    private companion object {
        const val CONSENT_KEY = "istmo.vpn.consent"
        const val BATTERY_KEY = "istmo.vpn.battery"
    }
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
