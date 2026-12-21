package dev.istmo.plugins.vpn.tunnel

import android.os.Bundle
import android.os.DeadObjectException
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.Message
import android.os.Messenger
import android.os.RemoteException
import android.util.Log
import dev.istmo.plugins.vpn.DisconnectCause
import dev.istmo.plugins.vpn.IstmoVpnStatus
import dev.istmo.plugins.vpn.VpnState
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

/**
 * The tunnel's end of [IstmoTunnelLink], owned by [IstmoVpnService]
 * from `onCreate` to `onDestroy`: registers app messengers, hands them
 * the tunnel's state and `send_to_app` messages, and serves their
 * requests on the service's [scope].
 *
 * Incoming messages run on a thread of their own ([thread]); sends to
 * the apps happen under [sendLock], so the chunks of one message are
 * never interleaved with another's.
 */
internal class IstmoTunnelLinkServer(
    private val service: IstmoVpnService,
    private val scope: CoroutineScope,
) {
    private companion object {
        const val TAG = "istmo.vpn"

        /** Apps registered at once (one per process of the app). */
        const val MAX_CLIENTS = 8

        /** `send_message` calls the handler answers at once. */
        const val MAX_IN_FLIGHT = 64
    }

    private data class RequestKey(val from: IBinder, val id: Int)

    private val thread = HandlerThread("istmo-vpn-link").apply { start() }

    private val handler = Handler(thread.looper) { message ->
        handle(message)
        true
    }

    private val inbound = Messenger(handler)

    private val clients = CopyOnWriteArrayList<Messenger>()

    /** Confined to [thread]. */
    private val requests = IstmoTunnelLink.Reassembly<RequestKey>()

    private val inFlight = AtomicInteger()

    private val sendLock = Any()

    /** Sequence of `send_to_app` messages. Guarded by [sendLock]. */
    private var sequence = 0

    private val stateListener: (VpnState) -> Unit = { state -> broadcastState(state) }

    private val forwarding: Job

    init {
        IstmoVpnStatus.addListener(stateListener)
        forwarding = scope.launch {
            IstmoVpnService.appMessages.collect { message -> broadcastTunnelMessage(message) }
        }
    }

    /** What [IstmoVpnService.onBind] hands to the app. */
    val binder: IBinder get() = inbound.binder

    /** Stop serving: the service is being destroyed. */
    fun close() {
        IstmoVpnStatus.removeListener(stateListener)
        forwarding.cancel()
        clients.clear()
        thread.quitSafely()
    }

    private fun handle(message: Message) {
        val from = message.replyTo
        when (message.what) {
            IstmoTunnelLink.REGISTER -> if (from != null) register(from)
            IstmoTunnelLink.APP_MESSAGE -> if (from != null) appMessage(from, message)
            IstmoTunnelLink.ALWAYS_ON -> if (from != null) alwaysOn(from, message.arg1)
            IstmoTunnelLink.STOP -> service.stopRequested()
            IstmoTunnelLink.NOTIFICATION -> service.applyNotification()
            else -> Log.w(TAG, "unknown link message ${message.what}")
        }
    }

    private fun register(client: Messenger) {
        if (client !in clients) {
            if (clients.size >= MAX_CLIENTS) {
                // A process of the app that died without its binder
                // being noticed yet: the oldest registration gives way.
                clients.removeAt(0)
            }
            clients.add(client)
        }
        synchronized(sendLock) {
            // Read under the lock: a state published meanwhile follows it.
            val data = stateBundle(IstmoVpnStatus.states.value)
            deliver(client) { IstmoTunnelLink.send(it, IstmoTunnelLink.STATE, 0, data, null) }
        }
    }

    private fun appMessage(from: Messenger, message: Message) {
        val id = message.arg1
        when (val step = requests.add(RequestKey(from.binder, id), message)) {
            IstmoTunnelLink.Reassembly.Step.Partial -> Unit
            IstmoTunnelLink.Reassembly.Step.Refused ->
                fail(from, id, IstmoTunnelLink.ERROR_TOO_LARGE, "the message is over ${IstmoTunnelLink.MAX_MESSAGE} bytes")
            is IstmoTunnelLink.Reassembly.Step.Complete -> {
                if (inFlight.incrementAndGet() > MAX_IN_FLIGHT) {
                    inFlight.decrementAndGet()
                    fail(from, id, IstmoTunnelLink.ERROR_BUSY, "too many messages to the tunnel at once")
                    return
                }
                scope.launch {
                    try {
                        val reply = IstmoTunnelHandler.appMessage(step.bytes)
                        synchronized(sendLock) {
                            deliver(from) { IstmoTunnelLink.sendChunked(it, IstmoTunnelLink.REPLY, id, reply, null) }
                        }
                    } catch (e: CancellationException) {
                        fail(from, id, IstmoTunnelLink.ERROR_NOT_RUNNING, "the tunnel stopped")
                        throw e
                    } catch (e: TunnelHandlerException) {
                        val detail = e.error?.let(::describe) ?: "the tunnel handler failed"
                        fail(from, id, IstmoTunnelLink.ERROR_HANDLER, detail)
                    } catch (e: RuntimeException) {
                        fail(from, id, IstmoTunnelLink.ERROR_HANDLER, e.message ?: "the tunnel handler failed")
                    } finally {
                        inFlight.decrementAndGet()
                    }
                }
            }
        }
    }

    private fun alwaysOn(from: Messenger, id: Int) {
        val state = service.alwaysOnState()
        val data = Bundle()
        data.putBoolean(IstmoTunnelLink.KEY_SUPPORTED, state != null)
        data.putBoolean(IstmoTunnelLink.KEY_ENABLED, state?.enabled ?: false)
        data.putBoolean(IstmoTunnelLink.KEY_LOCKDOWN, state?.lockdown ?: false)
        synchronized(sendLock) {
            deliver(from) { IstmoTunnelLink.send(it, IstmoTunnelLink.ALWAYS_ON_STATE, id, data, null) }
        }
    }

    private fun fail(to: Messenger, id: Int, error: Int, detail: String) {
        synchronized(sendLock) {
            deliver(to) { IstmoTunnelLink.send(it, IstmoTunnelLink.FAILED, id, IstmoTunnelLink.failure(error, detail), null) }
        }
    }

    private fun broadcastState(state: VpnState) {
        val data = stateBundle(state)
        synchronized(sendLock) {
            for (client in clients) {
                deliver(client) { IstmoTunnelLink.send(it, IstmoTunnelLink.STATE, 0, data, null) }
            }
        }
    }

    private fun broadcastTunnelMessage(message: ByteArray) {
        synchronized(sendLock) {
            sequence += 1
            val id = sequence
            for (client in clients) {
                deliver(client) { IstmoTunnelLink.sendChunked(it, IstmoTunnelLink.TUNNEL_MESSAGE, id, message, null) }
            }
        }
    }

    /**
     * Run [send] towards [client]; a client whose process died is
     * forgotten, any other refusal (a full transaction buffer) drops this
     * message only. Callers hold [sendLock].
     */
    private inline fun deliver(client: Messenger, send: (Messenger) -> Unit) {
        try {
            send(client)
        } catch (e: DeadObjectException) {
            clients.remove(client)
            val binder = client.binder
            handler.post { requests.forget { it.from == binder } }
        } catch (e: RemoteException) {
            Log.w(TAG, "a message to the app was dropped: ${e.message}")
        }
    }

    private fun stateBundle(state: VpnState): Bundle {
        val data = Bundle()
        data.putString(IstmoTunnelLink.KEY_STATUS, state.status.name)
        when (val cause = state.cause) {
            null -> Unit
            DisconnectCause.Requested -> data.putInt(IstmoTunnelLink.KEY_CAUSE, IstmoTunnelLink.CAUSE_REQUESTED)
            DisconnectCause.Revoked -> data.putInt(IstmoTunnelLink.KEY_CAUSE, IstmoTunnelLink.CAUSE_REVOKED)
            is DisconnectCause.Failed -> {
                data.putInt(IstmoTunnelLink.KEY_CAUSE, IstmoTunnelLink.CAUSE_FAILED)
                data.putString(IstmoTunnelLink.KEY_FAILURE, cause.value)
            }
        }
        state.connectedSinceMs?.let { data.putLong(IstmoTunnelLink.KEY_SINCE, it.toLong()) }
        return data
    }
}
