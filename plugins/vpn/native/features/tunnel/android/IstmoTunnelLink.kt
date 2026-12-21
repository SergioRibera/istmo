package dev.istmo.plugins.vpn.tunnel

import android.os.Bundle
import android.os.Message
import android.os.Messenger
import android.os.RemoteException
import java.io.ByteArrayOutputStream

/**
 * The link between the app and [IstmoVpnService]: `Messenger`s over the
 * service's binder, bound with the [ACTION] intent action, so it works
 * the same whether the service runs in the app's process or in one of its
 * own (`tunnel-process`, `android:process=":tunnel"`).
 *
 * The app sends [REGISTER] with its messenger as `replyTo` and gets the
 * tunnel's state at once and on every change ([STATE]), and every
 * `Tunnel::send_to_app` message ([TUNNEL_MESSAGE]). Requests carry an id
 * in `arg1` and are answered under it ([REPLY], [FAILED],
 * [ALWAYS_ON_STATE]).
 *
 * Bytes travel in chunks of at most [CHUNK] bytes ([KEY_BYTES], with
 * [KEY_LAST] on the final one) so no binder transaction nears its 1 MB
 * limit; messages to one messenger arrive in the order they were sent, so
 * a receiver joins the chunks of one id ([Reassembly]).
 */
internal object IstmoTunnelLink {
    /** The intent action [IstmoVpnService.onBind] answers with the link. */
    const val ACTION = "dev.istmo.plugins.vpn.action.LINK"

    // App → tunnel.

    /** `replyTo` registers for [STATE] and [TUNNEL_MESSAGE]. */
    const val REGISTER = 1

    /** `Vpn::send_message`, in chunks; answered with [REPLY] or [FAILED]. */
    const val APP_MESSAGE = 2

    /** `Vpn::always_on`; answered with [ALWAYS_ON_STATE] or [FAILED]. */
    const val ALWAYS_ON = 3

    /** `Vpn::stop`. */
    const val STOP = 4

    /** The kept notification changed: apply it again. */
    const val NOTIFICATION = 5

    // Tunnel → app.

    /** The tunnel's state ([putState]). */
    const val STATE = 101

    /** The handler's answer to [APP_MESSAGE], in chunks. */
    const val REPLY = 102

    /** A request failed: [KEY_ERROR] is one of the `ERROR_*`, [KEY_DETAIL] says why. */
    const val FAILED = 103

    /** [KEY_SUPPORTED], [KEY_ENABLED], [KEY_LOCKDOWN]. */
    const val ALWAYS_ON_STATE = 104

    /** One `Tunnel::send_to_app` message, in chunks, under a sequence number. */
    const val TUNNEL_MESSAGE = 105

    const val ERROR_NOT_RUNNING = 1
    const val ERROR_HANDLER = 2
    const val ERROR_BUSY = 3
    const val ERROR_TOO_LARGE = 4

    const val KEY_BYTES = "bytes"
    const val KEY_LAST = "last"
    const val KEY_ERROR = "error"
    const val KEY_DETAIL = "detail"
    const val KEY_SUPPORTED = "supported"
    const val KEY_ENABLED = "enabled"
    const val KEY_LOCKDOWN = "lockdown"
    const val KEY_STATUS = "status"
    const val KEY_CAUSE = "cause"
    const val KEY_FAILURE = "failure"
    const val KEY_SINCE = "since"

    const val CAUSE_REQUESTED = 1
    const val CAUSE_REVOKED = 2
    const val CAUSE_FAILED = 3

    /** Largest chunk of one transaction. */
    const val CHUNK = 128 * 1024

    /** Largest message either side joins; longer ones are refused. */
    const val MAX_MESSAGE = 16 * 1024 * 1024

    /** Messages either side joins at once. */
    const val MAX_PARTIAL = 16

    /**
     * Send [bytes] as `what` messages under [id], in chunks. Throws
     * [RemoteException] when [target] is gone (`DeadObjectException`) or
     * refused a transaction.
     */
    @Throws(RemoteException::class)
    fun sendChunked(target: Messenger, what: Int, id: Int, bytes: ByteArray, replyTo: Messenger?) {
        var offset = 0
        do {
            val end = minOf(bytes.size, offset + CHUNK)
            val message = Message.obtain(null, what, id, 0)
            message.replyTo = replyTo
            val data = Bundle()
            data.putByteArray(KEY_BYTES, bytes.copyOfRange(offset, end))
            data.putBoolean(KEY_LAST, end == bytes.size)
            message.data = data
            target.send(message)
            offset = end
        } while (offset < bytes.size)
    }

    /** One message under [id] with only `what` and [data]. */
    @Throws(RemoteException::class)
    fun send(target: Messenger, what: Int, id: Int, data: Bundle?, replyTo: Messenger?) {
        val message = Message.obtain(null, what, id, 0)
        message.replyTo = replyTo
        if (data != null) message.data = data
        target.send(message)
    }

    /** A [FAILED] payload. */
    fun failure(error: Int, detail: String): Bundle {
        val data = Bundle()
        data.putInt(KEY_ERROR, error)
        data.putString(KEY_DETAIL, detail)
        return data
    }

    /**
     * Joins the chunks of messages by key, at most [MAX_PARTIAL] at once
     * and [MAX_MESSAGE] bytes each. Confined to one thread.
     */
    class Reassembly<K : Any> {
        private val partial = LinkedHashMap<K, ByteArrayOutputStream>()

        /** Messages refused before their last chunk arrived. */
        private val refused = LinkedHashSet<K>()

        sealed class Step {
            /** More chunks to come. */
            object Partial : Step()

            /** The whole message. */
            class Complete(val bytes: ByteArray) : Step()

            /** Over [MAX_MESSAGE], or too many messages at once: dropped. */
            object Refused : Step()
        }

        /** Add the chunk [message] carries for [key]. */
        fun add(key: K, message: Message): Step {
            val data = message.data
            val chunk = data.getByteArray(KEY_BYTES) ?: ByteArray(0)
            val last = data.getBoolean(KEY_LAST, true)
            if (key in refused) {
                // The rest of a refused message: swallowed, already answered.
                if (last) refused.remove(key)
                return Step.Partial
            }
            val existing = partial[key]
            if (existing == null && last) {
                return if (chunk.size > MAX_MESSAGE) Step.Refused else Step.Complete(chunk)
            }
            val buffer = existing ?: run {
                // The oldest message in progress gives way: its sender is
                // gone or broke the protocol.
                if (partial.size >= MAX_PARTIAL) partial.remove(partial.keys.first())
                ByteArrayOutputStream().also { partial[key] = it }
            }
            if (buffer.size() + chunk.size > MAX_MESSAGE) {
                partial.remove(key)
                if (!last) {
                    if (refused.size >= MAX_PARTIAL) refused.remove(refused.first())
                    refused.add(key)
                }
                return Step.Refused
            }
            buffer.write(chunk)
            if (!last) return Step.Partial
            partial.remove(key)
            return Step.Complete(buffer.toByteArray())
        }

        /** Drop what [matches] names, e.g. a sender that went away. */
        fun forget(matches: (K) -> Boolean) {
            partial.keys.removeAll(matches)
            refused.removeAll(matches)
        }
    }
}
