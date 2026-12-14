// SDK surface `ServiceControlBackendImpl` uses beyond the shared stubs in
// `runtime/android/ci`, for `runtime/android/ci/compile-goldens.sh`.
@file:Suppress("UNUSED_PARAMETER", "unused")

package android.os

open class PowerManager {
    open fun newWakeLock(levelAndFlags: Int, tag: String): WakeLock = WakeLock()

    open class WakeLock {
        val isHeld: Boolean get() = false
        fun acquire() {}
        fun release() {}
    }

    companion object {
        const val PARTIAL_WAKE_LOCK: Int = 1
    }
}

class Process {
    companion object {
        @JvmStatic
        fun myPid(): Int = 0
    }
}
