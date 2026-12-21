package dev.istmo.plugins.vpn

import android.app.ActivityManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.Message
import android.os.Messenger
import android.os.RemoteException
import android.os.SystemClock
import android.util.Log
import dev.istmo.plugins.vpn.tunnel.IstmoTunnelLink
import dev.istmo.plugins.vpn.tunnel.IstmoVpnService
import dev.istmo.runtime.BackendException
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executor
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withTimeoutOrNull

/**
 * The app's end of [IstmoTunnelLink]: keeps a binding to
 * [IstmoVpnService] for the life of the process and mirrors the tunnel's
 * state and messages, whether the service runs in this process or in one
 * of its own (`tunnel-process`).
 *
 * The binding does not create the service (no `BIND_AUTO_CREATE`): it
 * connects whenever the service runs, started by `Vpn::start` or by the
 * system, and is bound again whenever it ends (the service stopped, or
 * its process died and the system restarts it), so a tunnel process that
 * restarts is found again. While nothing is connected the mirrored state
 * is the last one received, made `Disconnected` when the service went
 * away without saying so.
 */
internal class IstmoTunnelLinkClient private constructor(context: Context) {

    companion object {
        private const val TAG = "istmo.vpn"

        /** How long a call waits for the link to a service that runs. */
        private const val CONNECT_WAIT_MS = 5_000L

        /** How long `send_message` waits for the handler's answer. */
        private const val REPLY_WAIT_MS = 60_000L

        /** After `start`, the service counts as running for this long. */
        private const val START_GRACE_MS = 15_000L

        /** Requests waiting for an answer at once. */
        private const val MAX_PENDING = 64

        /** `send_to_app` messages kept for slow readers; the oldest go first. */
        private const val MESSAGE_QUEUE = 64

        @Volatile
        private var instance: IstmoTunnelLinkClient? = null

        /** The process's link, bound on first use. */
        fun get(context: Context): IstmoTunnelLinkClient =
            instance ?: synchronized(this) {
                instance ?: IstmoTunnelLinkClient(context.applicationContext).also {
                    instance = it
                    it.bind()
                }
            }
    }

    private sealed class Reply {
        class Bytes(val bytes: ByteArray) : Reply()
        class Failed(val error: Int, val detail: String) : Reply()
        class AlwaysOnState(val state: AlwaysOn?) : Reply()
    }

    private val context: Context = context.applicationContext

    private val thread = HandlerThread("istmo-vpn-link").apply { start() }

    private val handler = Handler(thread.looper) { message ->
        handle(message)
        true
    }

    private val inbound = Messenger(handler)

    private val remote = MutableStateFlow<Messenger?>(null)

    private val stateFlow = MutableStateFlow(
        VpnState(status = VpnStatus.Disconnected, cause = null, connectedSinceMs = null),
    )

    private val messageFlow = MutableSharedFlow<ByteArray>(
        extraBufferCapacity = MESSAGE_QUEUE,
        onBufferOverflow = BufferOverflow.DROP_OLDEST,
    )

    private val pending = ConcurrentHashMap<Int, CompletableDeferred<Reply>>()

    private val nextId = AtomicInteger()

    /** Confined to [thread]. */
    private val replies = IstmoTunnelLink.Reassembly<Int>()

    /** Confined to [thread]. */
    private val tunnelMessages = IstmoTunnelLink.Reassembly<Int>()

    /** `SystemClock.elapsedRealtime` of the last `start`, 0 for none. */
    @Volatile
    private var startedAt = 0L

    /** The current binding. Confined to [thread]. */
    private var connection: ServiceConnection? = null

    /** The tunnel's state as the service last said. */
    val states: StateFlow<VpnState> = stateFlow.asStateFlow()

    /** `Tunnel::send_to_app` messages, for `Vpn::tunnel_messages`. */
    val messages: SharedFlow<ByteArray> = messageFlow.asSharedFlow()

    /** `Vpn::start` asked the system to start the service. */
    fun started() {
        startedAt = SystemClock.elapsedRealtime()
    }

    /** The state, waiting for the link first when the service runs. */
    suspend fun state(): VpnState {
        connected()
        return stateFlow.value
    }

    /** `Vpn::send_message`: the tunnel handler's answer. */
    suspend fun appMessage(message: ByteArray): ByteArray =
        when (val reply = request { target, id -> IstmoTunnelLink.sendChunked(target, IstmoTunnelLink.APP_MESSAGE, id, message, inbound) }) {
            is Reply.Bytes -> reply.bytes
            is Reply.Failed -> throw failure(reply)
            is Reply.AlwaysOnState -> throw BackendException(VpnError.Platform("the tunnel answered another request"))
        }

    /** `Vpn::always_on`, read by the running service. */
    suspend fun alwaysOn(): AlwaysOn =
        when (val reply = request { target, id -> IstmoTunnelLink.send(target, IstmoTunnelLink.ALWAYS_ON, id, null, inbound) }) {
            is Reply.AlwaysOnState ->
                reply.state ?: throw BackendException(VpnError.Unsupported("always-on state needs Android 10"))
            is Reply.Failed -> throw failure(reply)
            is Reply.Bytes -> throw BackendException(VpnError.Platform("the tunnel answered another request"))
        }

    /** `Vpn::stop`: over the link, or with a stop intent while it connects. */
    suspend fun stop() {
        val target = connected()
        if (target != null) {
            try {
                IstmoTunnelLink.send(target, IstmoTunnelLink.STOP, 0, null, inbound)
                return
            } catch (e: RemoteException) {
                // The service went away meanwhile: the intent below stops a
                // restarting one, and does nothing to a stopped one.
            }
        }
        if (!serviceRuns()) return
        try {
            IstmoVpnService.stop(context)
        } catch (e: RuntimeException) {
            // Android 8+ refuses a start from the background.
            throw BackendException(VpnError.Platform(e.message ?: "the VPN service did not stop"))
        }
    }

    /** The kept notification changed: the running service shows it. */
    fun notificationChanged() {
        val target = remote.value ?: return
        try {
            IstmoTunnelLink.send(target, IstmoTunnelLink.NOTIFICATION, 0, null, inbound)
        } catch (e: RemoteException) {
            // Gone: the next start reads the kept notification anyway.
        }
    }

    /** The link, after waiting for it when the service runs; `null` when it does not. */
    private suspend fun connected(): Messenger? {
        remote.value?.let { return it }
        if (!serviceRuns()) return null
        return withTimeoutOrNull(CONNECT_WAIT_MS) { remote.filterNotNull().first() }
    }

    /**
     * The service was just started, or the system lists it as running in
     * any process of the app (`getRunningServices` still answers for the
     * caller's own services).
     */
    private fun serviceRuns(): Boolean {
        val started = startedAt
        if (started != 0L && SystemClock.elapsedRealtime() - started < START_GRACE_MS) return true
        val activities = context.getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager ?: return false
        val name = IstmoVpnService::class.java.name
        return try {
            @Suppress("DEPRECATION")
            activities.getRunningServices(Int.MAX_VALUE).any { info ->
                // `started`: this process's own binding (no auto-create)
                // also lists the service, never started and without a process.
                info.started && info.service.packageName == context.packageName && info.service.className == name
            }
        } catch (e: SecurityException) {
            false
        }
    }

    private suspend fun request(send: (Messenger, Int) -> Unit): Reply {
        val target = connected() ?: throw BackendException(VpnError.NotRunning)
        if (pending.size >= MAX_PENDING) {
            throw BackendException(VpnError.Platform("too many requests to the tunnel at once"))
        }
        val id = nextId.incrementAndGet()
        val answer = CompletableDeferred<Reply>()
        pending[id] = answer
        try {
            try {
                send(target, id)
            } catch (e: RemoteException) {
                throw BackendException(VpnError.NotRunning)
            }
            return withTimeoutOrNull(REPLY_WAIT_MS) { answer.await() }
                ?: throw BackendException(VpnError.Platform("the tunnel did not answer"))
        } finally {
            pending.remove(id)
        }
    }

    private fun failure(reply: Reply.Failed): BackendException = BackendException(
        when (reply.error) {
            IstmoTunnelLink.ERROR_NOT_RUNNING -> VpnError.NotRunning
            else -> VpnError.Platform(reply.detail)
        },
    )

    private fun handle(message: Message) {
        when (message.what) {
            IstmoTunnelLink.STATE -> stateFlow.value = readState(message.data)
            IstmoTunnelLink.REPLY -> when (val step = replies.add(message.arg1, message)) {
                is IstmoTunnelLink.Reassembly.Step.Complete -> answer(message.arg1, Reply.Bytes(step.bytes))
                IstmoTunnelLink.Reassembly.Step.Refused ->
                    answer(message.arg1, Reply.Failed(IstmoTunnelLink.ERROR_TOO_LARGE, "the tunnel's answer is too large"))
                IstmoTunnelLink.Reassembly.Step.Partial -> Unit
            }
            IstmoTunnelLink.FAILED -> answer(
                message.arg1,
                Reply.Failed(
                    message.data.getInt(IstmoTunnelLink.KEY_ERROR, IstmoTunnelLink.ERROR_HANDLER),
                    message.data.getString(IstmoTunnelLink.KEY_DETAIL) ?: "the tunnel refused the request",
                ),
            )
            IstmoTunnelLink.ALWAYS_ON_STATE -> {
                val data = message.data
                val state = if (data.getBoolean(IstmoTunnelLink.KEY_SUPPORTED, false)) {
                    AlwaysOn(
                        enabled = data.getBoolean(IstmoTunnelLink.KEY_ENABLED, false),
                        lockdown = data.getBoolean(IstmoTunnelLink.KEY_LOCKDOWN, false),
                    )
                } else {
                    null
                }
                answer(message.arg1, Reply.AlwaysOnState(state))
            }
            IstmoTunnelLink.TUNNEL_MESSAGE -> {
                val step = tunnelMessages.add(message.arg1, message)
                if (step is IstmoTunnelLink.Reassembly.Step.Complete) messageFlow.tryEmit(step.bytes)
            }
            else -> Log.w(TAG, "unknown link message ${message.what}")
        }
    }

    private fun answer(id: Int, reply: Reply) {
        pending[id]?.complete(reply)
    }

    private fun readState(data: Bundle): VpnState {
        val status = data.getString(IstmoTunnelLink.KEY_STATUS)
            ?.let { name -> VpnStatus.values().firstOrNull { it.name == name } }
            ?: VpnStatus.Disconnected
        val cause = when (data.getInt(IstmoTunnelLink.KEY_CAUSE, 0)) {
            IstmoTunnelLink.CAUSE_REQUESTED -> DisconnectCause.Requested
            IstmoTunnelLink.CAUSE_REVOKED -> DisconnectCause.Revoked
            IstmoTunnelLink.CAUSE_FAILED ->
                DisconnectCause.Failed(data.getString(IstmoTunnelLink.KEY_FAILURE) ?: "the tunnel failed")
            else -> null
        }
        val since = if (data.containsKey(IstmoTunnelLink.KEY_SINCE)) data.getLong(IstmoTunnelLink.KEY_SINCE).toULong() else null
        return VpnState(status = status, cause = cause, connectedSinceMs = since)
    }

    /** Bind (again) on [thread]. */
    private fun bind() {
        handler.post {
            connection?.let { previous ->
                connection = null
                try {
                    context.unbindService(previous)
                } catch (e: IllegalArgumentException) {
                    // Already unbound by the system.
                }
            }
            val next = Connection()
            connection = next
            val intent = Intent(context, IstmoVpnService::class.java).setAction(IstmoTunnelLink.ACTION)
            val bound = try {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    // Callbacks on the link's thread: never behind a busy main thread.
                    val executor = Executor { task -> handler.post(task) }
                    context.bindService(intent, 0, executor, next)
                } else {
                    context.bindService(intent, next, 0)
                }
            } catch (e: SecurityException) {
                Log.w(TAG, "cannot bind the VPN service: ${e.message}")
                false
            }
            if (!bound) {
                connection = null
                Log.w(TAG, "the VPN service cannot be bound; is IstmoVpnService in the manifest?")
            }
        }
    }

    /** The service went away: fail what waits, settle the state, bind again. */
    private fun lost(which: ServiceConnection, rebind: Boolean) {
        handler.post {
            if (connection !== which) return@post
            remote.value = null
            // Whatever was started ended: running again shows in `getRunningServices`.
            startedAt = 0L
            for (answer in pending.values) {
                answer.complete(Reply.Failed(IstmoTunnelLink.ERROR_NOT_RUNNING, "the tunnel stopped"))
            }
            val state = stateFlow.value
            stateFlow.value = when (state.status) {
                VpnStatus.Disconnected, VpnStatus.Invalid -> state
                VpnStatus.Disconnecting ->
                    VpnState(status = VpnStatus.Disconnected, cause = DisconnectCause.Requested, connectedSinceMs = null)
                VpnStatus.Connecting, VpnStatus.Connected, VpnStatus.Reasserting -> VpnState(
                    status = VpnStatus.Disconnected,
                    cause = DisconnectCause.Failed("the tunnel process stopped"),
                    connectedSinceMs = null,
                )
            }
            if (rebind) bind()
        }
    }

    private inner class Connection : ServiceConnection {
        override fun onServiceConnected(name: ComponentName?, service: IBinder?) {
            if (service == null) return
            val target = Messenger(service)
            handler.post {
                if (connection !== this) return@post
                try {
                    IstmoTunnelLink.send(target, IstmoTunnelLink.REGISTER, 0, null, inbound)
                    remote.value = target
                } catch (e: RemoteException) {
                    lost(this, rebind = true)
                }
            }
        }

        // The service's process died; the system restarts a sticky
        // service and connects this binding again, but binding anew
        // works on every version and also covers a service that stopped
        // (Android 7 and earlier say only this).
        override fun onServiceDisconnected(name: ComponentName?) = lost(this, rebind = true)

        // Android 8+: the service stopped; this binding never connects again.
        override fun onBindingDied(name: ComponentName?) = lost(this, rebind = true)

        // Android 9+: the service answered no link (an older istmo build).
        override fun onNullBinding(name: ComponentName?) = lost(this, rebind = false)
    }
}
