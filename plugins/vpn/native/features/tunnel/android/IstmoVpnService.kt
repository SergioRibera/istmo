package dev.istmo.plugins.vpn.tunnel

import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.net.IpPrefix
import android.net.Network
import android.net.ProxyInfo
import android.net.VpnService
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.system.OsConstants
import dev.istmo.plugins.vpn.IstmoVpnStatus
import dev.istmo.runtime.BackendException
import dev.istmo.runtime.IstmoHost
import java.io.IOException
import java.net.InetAddress
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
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
 * Android does not require a notification for a VPN service, but vendors
 * (Xiaomi HyperOS, Samsung, …) stop background services soon after the
 * app leaves the screen. With a notification set (`set_notification` of
 * `istmo.vpn` / `istmo.vpn.tunnel`, kept in [IstmoVpnNotification], or a
 * [notificationFactory] installed from Kotlin, which wins) the service
 * runs in the foreground with the `systemExempted` type declared in the
 * plugin manifest (Android 14+ requires a type; earlier versions take
 * none) from the first line of [onStartCommand] until the tunnel stops.
 * A refused promotion (Android 12+ background limits, a missing
 * permission) leaves the tunnel running in the background.
 *
 * Starts are sticky: when the system kills the process while the tunnel
 * runs, it restarts the service, which starts the handler again as an
 * always-on start (no option bytes: the handler loads its own state).
 *
 * The system VPN dialog's "configure" button opens [configureIntentFactory]'s
 * activity, or the app's launcher activity when unset.
 *
 * # Process
 *
 * With the `tunnel-process` feature the service runs in a process of its
 * own (`android:process=":tunnel"`), as the packet tunnel extension does
 * on iOS: the app's process can then end (its task swiped away, its
 * activity reclaimed) while the tunnel runs on. This process loads the
 * app's Rust library headless ([IstmoHost.startHeadless]) and hosts the
 * Rust `TunnelHandler` and `istmo.vpn.tunnel`; `istmo.vpn` stays in the
 * app's process and reaches the service through [IstmoTunnelLink], which
 * works the same when both share one process (the default).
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

        /**
         * The activity behind the VPN dialog's "configure" button
         * (`Builder.setConfigureIntent`); `null` uses the launcher
         * activity.
         */
        @Volatile
        @JvmStatic
        var configureIntentFactory: ((Context) -> PendingIntent?)? = null

        private val underlayFlow = MutableStateFlow<UnderlayPath?>(null)

        /** The physical network under the tunnel while the service runs. */
        val underlay: StateFlow<UnderlayPath?> = underlayFlow.asStateFlow()

        private const val APP_MESSAGE_QUEUE = 64

        private val appMessageFlow = MutableSharedFlow<ByteArray>(
            extraBufferCapacity = APP_MESSAGE_QUEUE,
            onBufferOverflow = BufferOverflow.DROP_OLDEST,
        )

        /** `Tunnel::send_to_app` messages, for `Vpn::tunnel_messages`. */
        val appMessages: SharedFlow<ByteArray> = appMessageFlow.asSharedFlow()

        fun start(context: Context, options: ByteArray) {
            val intent = Intent(context, IstmoVpnService::class.java)
                .setAction(ACTION_START)
                .putExtra(EXTRA_OPTIONS, options)
            try {
                context.startService(intent)
            } catch (e: IllegalStateException) {
                // Android 8+ refuses a plain start from the background; a
                // foreground start is allowed when the service promotes
                // itself within 5 s, which [onStartCommand] does first.
                if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O || !hasNotification(context)) throw e
                context.startForegroundService(intent)
            }
        }

        /**
         * Keep [notification] for later starts and apply it to the running
         * service: posted (promoting it), updated in place, or removed.
         */
        fun setNotification(context: Context, notification: IstmoVpnNotification?) {
            if (!IstmoVpnNotification.save(context.applicationContext, notification)) return
            current?.applyNotification()
        }

        private fun hasNotification(context: Context): Boolean =
            notificationFactory != null || IstmoVpnNotification.load(context.applicationContext) != null

        /**
         * Ask the service to stop through its start intent. It may run in
         * another process, so the caller decides whether it runs: started
         * when it does not, it stops again at once.
         */
        fun stop(context: Context) {
            context.startService(Intent(context, IstmoVpnService::class.java).setAction(ACTION_STOP))
        }
    }

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)

    private val mainHandler = Handler(Looper.getMainLooper())

    /** Serialises handler start / stop. */
    private val session = Mutex()

    /** The handler's start succeeded and its stop has not run. Guarded by [session]. */
    private var running = false

    @Volatile
    private var underlying: Network? = null

    private var watcher: UnderlayWatcher? = null

    /** The app's link; set from [onCreate] to [onDestroy]. */
    private var link: IstmoTunnelLinkServer? = null

    /** The service runs in the foreground with the notification. Main thread only. */
    private var foreground = false

    override fun onCreate() {
        super.onCreate()
        current = this
        // The link answers the app as soon as the service exists, which can
        // be before `onStartCommand`; the runtime must be loaded by then, in
        // this process (`:tunnel` loads nothing else). Idempotent.
        try {
            IstmoHost.startHeadless(this)
        } catch (e: RuntimeException) {
            // `begin` reports the failure when a start arrives.
        }
        link = IstmoTunnelLinkServer(this, scope)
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
            ACTION_STOP -> {
                scope.launch { end(StopReason.Requested, null) }
                return START_NOT_STICKY
            }
            ACTION_START -> begin(StartTrigger.App, intent.getByteArrayExtra(EXTRA_OPTIONS) ?: ByteArray(0))
            // `VpnService.SERVICE_INTERFACE`: the system starts always-on;
            // `null`: the system restarts the sticky service after killing
            // the process.
            else -> begin(StartTrigger.AlwaysOn, ByteArray(0))
        }
        return START_STICKY
    }

    /** The notification to show, `null` for none. */
    private fun notification(): Notification? {
        notificationFactory?.let { return it(this) }
        val stop = Intent(this, IstmoVpnService::class.java).setAction(ACTION_STOP)
        return IstmoVpnNotification.load(this)?.build(this, stop)
    }

    /** Bring the posted notification in line with the kept one, on the main thread. */
    internal fun applyNotification() {
        mainHandler.post {
            if (current !== this) return@post
            val notification = notification()
            when {
                notification == null && foreground -> leaveForeground()
                notification == null -> Unit
                foreground -> notify(notification)
                else -> promote(notification)
            }
        }
    }

    private fun notify(notification: Notification) {
        val manager = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        try {
            manager.notify(NOTIFICATION_ID, notification)
        } catch (e: SecurityException) {
            // Android 13+ without POST_NOTIFICATIONS: nothing is shown,
            // the service stays in the foreground.
        }
    }

    private fun leaveForeground() {
        foreground = false
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
            stopForeground(Service.STOP_FOREGROUND_REMOVE)
        } else {
            @Suppress("DEPRECATION")
            stopForeground(true)
        }
    }

    private fun begin(trigger: StartTrigger, options: ByteArray) {
        // First: a foreground start must promote within 5 s.
        notification()?.let(::promote)
        IstmoVpnStatus.connecting()
        try {
            // An always-on start may be the first thing this process runs.
            IstmoHost.startHeadless(this)
        } catch (e: RuntimeException) {
            IstmoVpnStatus.disconnected(revoked = false, failure = e.message ?: "the Rust runtime did not start")
            shutDown()
            return
        }
        // The library is loaded now: Rust's synchronous `ProtectHandle`
        // works from the handler's first line on.
        IstmoVpnProtector.bind()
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

    private fun promote(notification: Notification) {
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SYSTEM_EXEMPTED)
            } else {
                startForeground(NOTIFICATION_ID, notification)
            }
            foreground = true
        } catch (e: IllegalStateException) {
            // Android 12+ `ForegroundServiceStartNotAllowedException`: the
            // tunnel keeps running without the notification.
        } catch (e: SecurityException) {
            // The foreground service permission is missing from the manifest.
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

    /** `Tunnel::send_to_app`; dropped when nobody reads and the queue is full. */
    fun sendToApp(message: ByteArray) {
        appMessageFlow.tryEmit(message)
    }

    /** `Vpn::stop` over the link. */
    internal fun stopRequested() {
        scope.launch { end(StopReason.Requested, null) }
    }

    /** Android 10+ `isAlwaysOn` / `isLockdownEnabled`. */
    fun alwaysOnState(): AlwaysOn? =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            AlwaysOn(enabled = isAlwaysOn, lockdown = isLockdownEnabled)
        } else {
            null
        }

    /** `Network.bindSocket` on the current underlying network (Android 6+). */
    fun bindToUnderlay(fd: Int) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.M) {
            throw BackendException(TunnelError.Unsupported("binding a socket to a network needs Android 6"))
        }
        val network = underlying ?: throw BackendException(TunnelError.Failed("no underlying network"))
        // A duplicate refers to the same socket: binding it binds the
        // caller's descriptor, which stays the caller's to close.
        val duplicate = try {
            ParcelFileDescriptor.fromFd(fd)
        } catch (e: IOException) {
            throw BackendException(TunnelError.Failed(e.message ?: "invalid socket descriptor"))
        }
        try {
            network.bindSocket(duplicate.fileDescriptor)
        } catch (e: IOException) {
            throw BackendException(TunnelError.Failed(e.message ?: "binding the socket failed"))
        } finally {
            duplicate.close()
        }
    }

    /** Another VPN took over or consent was withdrawn. */
    override fun onRevoke() {
        scope.launch { end(StopReason.Revoked, null) }
    }

    /** The app's link, for `istmo.vpn` (`Vpn::send_message`, the state, …). */
    override fun onBind(intent: Intent?): IBinder? {
        if (intent?.action == IstmoTunnelLink.ACTION) link?.let { return it.binder }
        // The system's own binding (`android.net.VpnService`).
        return super.onBind(intent)
    }

    /**
     * The app's task was swiped away. The tunnel runs on: the service is
     * not `stopWithTask`, and with `tunnel-process` it keeps its own
     * process while the system ends the app's.
     */
    override fun onTaskRemoved(rootIntent: Intent?) {
        super.onTaskRemoved(rootIntent)
    }

    override fun onDestroy() {
        current = null
        link?.close()
        link = null
        watcher?.stop()
        watcher = null
        underlayFlow.value = null
        // A session still running is ended by the OS (process teardown).
        scope.launch { end(StopReason.System, null) }
        super.onDestroy()
    }

    private fun shutDown() {
        mainHandler.post {
            leaveForeground()
            stopSelf()
        }
    }

    /**
     * Build the interface `config` describes and hand its descriptor over:
     * detached from the `ParcelFileDescriptor`, so closing it is Rust's job.
     */
    fun establish(config: TunnelConfig): Int {
        val builder = Builder()
            .setSession(config.session)
            .setMtu(config.mtu.toInt())
            .setBlocking(config.blocking)
        configureIntent()?.let { builder.setConfigureIntent(it) }
        try {
            for (net in config.addresses) builder.addAddress(net.address.inet(), net.prefix.toInt())
            for (net in config.routes) builder.addRoute(net.address.inet(), net.prefix.toInt())
            if (config.excludedRoutes.isNotEmpty()) {
                if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
                    throw unsupported("excluded routes need Android 13")
                }
                for (net in config.excludedRoutes) {
                    builder.excludeRoute(IpPrefix(net.address.inet(), net.prefix.toInt()))
                }
            }
            config.dns?.let { dns ->
                if (dns.transport !is DnsTransport.Plain) {
                    throw unsupported("encrypted DNS cannot be set for a VPN on Android")
                }
                for (server in dns.servers) builder.addDnsServer(server.inet())
                for (domain in dns.searchDomains) builder.addSearchDomain(domain)
            }
            when (val apps = config.apps) {
                AppFilter.All -> Unit
                is AppFilter.Only -> for (app in apps.value) builder.addAllowedApplication(app)
                is AppFilter.Except -> for (app in apps.value) builder.addDisallowedApplication(app)
            }
            if (config.allowBypass) builder.allowBypass()
            for (family in config.allowedFamilies) {
                builder.allowFamily(
                    when (family) {
                        IpFamily.V4 -> OsConstants.AF_INET
                        IpFamily.V6 -> OsConstants.AF_INET6
                    },
                )
            }
            config.metered?.let { metered ->
                if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
                    throw unsupported("the metered flag needs Android 10")
                }
                builder.setMetered(metered)
            }
            config.proxy?.let { builder.setHttpProxy(proxyInfo(it)) }
            if (config.tunnelOverhead != null) {
                throw unsupported("tunnel overhead is iOS only; set the MTU")
            }
        } catch (e: PackageManager.NameNotFoundException) {
            throw BackendException(TunnelError.InvalidConfig("app not installed: ${e.message}"))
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

    private fun configureIntent(): PendingIntent? {
        configureIntentFactory?.let { return it(this) }
        val launch = packageManager.getLaunchIntentForPackage(packageName) ?: return null
        val flags = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) PendingIntent.FLAG_IMMUTABLE else 0
        return PendingIntent.getActivity(this, 0, launch, flags)
    }

    /** Android 10+ `ProxyInfo`: one direct proxy and an exclusion list. */
    private fun proxyInfo(proxy: ProxyConfig): ProxyInfo {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            throw unsupported("an HTTP proxy for a VPN needs Android 10")
        }
        if (proxy.excludeSimpleHostnames) throw unsupported("excluding simple host names from the proxy")
        if (proxy.matchDomains.isNotEmpty()) throw unsupported("proxy match domains")
        val servers = when (val mode = proxy.mode) {
            is ProxyMode.Servers -> listOfNotNull(mode.value.http, mode.value.https).distinct()
            // `VpnService.Builder.setHttpProxy`: "PAC proxies are not supported over VPNs".
            is ProxyMode.PacUrl, is ProxyMode.PacScript -> throw unsupported("PAC proxies over a VPN")
        }
        val server = servers.singleOrNull() ?: throw unsupported("different HTTP and HTTPS proxies")
        if (server.credentials != null) throw unsupported("proxy credentials")
        return ProxyInfo.buildDirectProxy(server.host, server.port.toInt(), proxy.exceptions)
    }

    private fun unsupported(what: String) = BackendException(TunnelError.Unsupported(what))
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
