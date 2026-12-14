package dev.istmo.plugins.vpn.tunnel

import android.app.Notification
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.IpPrefix
import android.net.Network
import android.net.VpnService
import android.os.Build
import dev.istmo.plugins.vpn.IstmoVpnStatus
import dev.istmo.runtime.BackendException
import dev.istmo.runtime.IstmoHost
import java.net.InetAddress
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

/**
 * The tunnel: the `VpnService` the system binds, hosting
 * `istmo.vpn.tunnel` ([TunnelBackendImpl]) and driving the app's Rust
 * `TunnelHandler` (`istmo.vpn.handler`).
 *
 * Started by `VpnClient::start` (trigger `App`, with the caller's option
 * bytes) or by the system for always-on (trigger `AlwaysOn`, no bytes;
 * the process may have no activity, so the runtime is started headless).
 * The handler brings the interface up through `TunnelClient::open`,
 * which lands in [establish]; the descriptor is detached and owned by
 * Rust from then on.
 *
 * Android does not require a notification for a VPN service. Apps that
 * want one (some vendors stop background services without it) set
 * [notificationFactory] before starting; the service then runs in the
 * foreground with the `systemExempted` type declared in the plugin
 * manifest.
 */
class IstmoVpnService : VpnService() {

    companion object {
        private const val ACTION_START = "dev.istmo.plugins.vpn.action.START"
        private const val ACTION_STOP = "dev.istmo.plugins.vpn.action.STOP"
        private const val EXTRA_OPTIONS = "dev.istmo.plugins.vpn.extra.OPTIONS"
        private const val NOTIFICATION_ID = 0x1570

        /** The running service, `null` when no tunnel session exists. */
        @Volatile
        var current: IstmoVpnService? = null
            private set

        /** Builds the optional ongoing notification; `null` runs without one. */
        @Volatile
        @JvmStatic
        var notificationFactory: ((Service) -> Notification)? = null

        private val underlayFlow = MutableStateFlow<UnderlayPath?>(null)

        /** The physical network under the tunnel while the service runs. */
        val underlay: StateFlow<UnderlayPath?> = underlayFlow.asStateFlow()

        fun start(context: Context, options: ByteArray) {
            val intent = Intent(context, IstmoVpnService::class.java)
                .setAction(ACTION_START)
                .putExtra(EXTRA_OPTIONS, options)
            context.startService(intent)
        }

        fun stop(context: Context) {
            if (current == null) return
            context.startService(Intent(context, IstmoVpnService::class.java).setAction(ACTION_STOP))
        }
    }

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)

    /** Serialises handler start / stop. */
    private val session = Mutex()

    /** The handler's start succeeded and its stop has not run. Guarded by [session]. */
    private var running = false

    @Volatile
    private var underlying: Network? = null

    private var watcher: UnderlayWatcher? = null

    override fun onCreate() {
        super.onCreate()
        current = this
        watcher = UnderlayWatcher(this) { network, path ->
            underlying = network
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.LOLLIPOP_MR1) {
                setUnderlyingNetworks(network?.let { arrayOf(it) })
            }
            underlayFlow.value = path
        }.also { it.start() }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> scope.launch { end(StopReason.Requested, null) }
            ACTION_START -> begin(StartTrigger.App, intent.getByteArrayExtra(EXTRA_OPTIONS) ?: ByteArray(0))
            // `VpnService.SERVICE_INTERFACE`: the system starts always-on.
            else -> begin(StartTrigger.AlwaysOn, ByteArray(0))
        }
        return START_NOT_STICKY
    }

    private fun begin(trigger: StartTrigger, options: ByteArray) {
        notificationFactory?.let { factory ->
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                startForeground(NOTIFICATION_ID, factory(this), ServiceInfo.FOREGROUND_SERVICE_TYPE_SYSTEM_EXEMPTED)
            } else {
                startForeground(NOTIFICATION_ID, factory(this))
            }
        }
        IstmoVpnStatus.connecting()
        try {
            // An always-on start may be the first thing this process runs.
            IstmoHost.startHeadless(this)
        } catch (e: RuntimeException) {
            IstmoVpnStatus.disconnected(revoked = false, failure = e.message ?: "the Rust runtime did not start")
            shutDown()
            return
        }
        scope.launch {
            session.withLock {
                if (running) {
                    running = false
                    IstmoTunnelHandler.stop(StopReason.Requested)
                }
                try {
                    IstmoTunnelHandler.start(trigger, options)
                    running = true
                    IstmoVpnStatus.connected()
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    IstmoVpnStatus.disconnected(revoked = false, failure = e.message ?: "tunnel start failed")
                    shutDown()
                }
            }
        }
    }

    /** Stop the handler (when it runs), publish the state, stop the service. */
    private suspend fun end(reason: StopReason, failure: String?) {
        val wasRunning = session.withLock {
            val was = running
            if (was) {
                running = false
                IstmoVpnStatus.disconnecting()
                IstmoTunnelHandler.stop(reason)
            }
            was
        }
        if (wasRunning || failure != null) {
            IstmoVpnStatus.disconnected(revoked = reason == StopReason.Revoked, failure = failure)
        }
        shutDown()
    }

    /** `Tunnel::stop` from Rust: end the session without blocking the caller. */
    fun stopFromRust(error: TunnelError?) {
        val reason = if (error == null) StopReason.Requested else StopReason.Failed
        scope.launch { end(reason, error?.let(::describe)) }
    }

    /** Another VPN took over or consent was withdrawn. */
    override fun onRevoke() {
        scope.launch { end(StopReason.Revoked, null) }
    }

    override fun onDestroy() {
        current = null
        watcher?.stop()
        watcher = null
        underlayFlow.value = null
        // A session still running is ended by the OS (process teardown).
        scope.launch { end(StopReason.System, null) }
        super.onDestroy()
    }

    private fun shutDown() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
            stopForeground(Service.STOP_FOREGROUND_REMOVE)
        } else {
            @Suppress("DEPRECATION")
            stopForeground(true)
        }
        stopSelf()
    }

    /**
     * Build the interface `config` describes and hand its descriptor over:
     * detached from the `ParcelFileDescriptor`, so closing it is Rust's job.
     */
    fun establish(config: TunnelConfig): Int {
        val builder = Builder()
            .setSession(config.session)
            .setMtu(config.mtu.toInt())
        try {
            for (net in config.addresses) builder.addAddress(net.address.inet(), net.prefix.toInt())
            for (net in config.routes) builder.addRoute(net.address.inet(), net.prefix.toInt())
            if (config.excludedRoutes.isNotEmpty()) {
                if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
                    throw BackendException(TunnelError.Unsupported("excluded routes need Android 13"))
                }
                for (net in config.excludedRoutes) {
                    builder.excludeRoute(IpPrefix(net.address.inet(), net.prefix.toInt()))
                }
            }
            config.dns?.let { dns ->
                for (server in dns.servers) builder.addDnsServer(server.inet())
                for (domain in dns.searchDomains) builder.addSearchDomain(domain)
            }
        } catch (e: IllegalArgumentException) {
            throw BackendException(TunnelError.InvalidConfig(e.message ?: "rejected by VpnService.Builder"))
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.LOLLIPOP_MR1) {
            builder.setUnderlyingNetworks(underlying?.let { arrayOf(it) })
        }
        val interfaceFd = try {
            builder.establish()
        } catch (e: IllegalStateException) {
            throw BackendException(TunnelError.Failed(e.message ?: "establish failed"))
        } catch (e: IllegalArgumentException) {
            throw BackendException(TunnelError.InvalidConfig(e.message ?: "establish rejected the settings"))
        } ?: throw BackendException(TunnelError.ConsentRequired)
        return interfaceFd.detachFd()
    }
}

private fun IpAddress.inet(): InetAddress = InetAddress.getByAddress(octets)

internal fun describe(error: TunnelError): String = when (error) {
    TunnelError.NotRunning -> "no tunnel is running"
    TunnelError.ConsentRequired -> "VPN consent was withdrawn or never given"
    is TunnelError.InvalidConfig -> "configuration rejected: ${error.value}"
    is TunnelError.Unsupported -> "unsupported: ${error.value}"
    TunnelError.ProtectFailed -> "socket protection failed"
    is TunnelError.Failed -> error.value
}
