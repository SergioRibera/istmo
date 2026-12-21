// What the app ↔ tunnel link (`IstmoTunnelLink*`) and the shared files use.
@file:Suppress("UNUSED_PARAMETER", "unused")

package android.os

class Message {
    @JvmField var what: Int = 0
    @JvmField var arg1: Int = 0
    @JvmField var arg2: Int = 0
    @JvmField var replyTo: Messenger? = null
    var data: Bundle = Bundle()

    companion object {
        @JvmStatic
        fun obtain(h: Handler?, what: Int, arg1: Int, arg2: Int): Message = Message()
    }
}

class Messenger {
    constructor(target: Handler)
    constructor(target: IBinder)

    val binder: IBinder get() = object : IBinder {}

    @Throws(RemoteException::class)
    fun send(message: Message) {}
}

open class HandlerThread(name: String) : Thread(name) {
    val looper: Looper get() = Looper.getMainLooper()
    fun quitSafely(): Boolean = true
}

open class RemoteException(message: String? = null) : Exception(message)

class DeadObjectException : RemoteException()

object Process {
    @JvmStatic
    fun myPid(): Int = 0
}

object SystemClock {
    @JvmStatic
    fun elapsedRealtime(): Long = 0L
}
