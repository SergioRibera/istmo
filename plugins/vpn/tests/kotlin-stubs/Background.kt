// What the service's notification and the battery calls use.
@file:Suppress("UNUSED_PARAMETER", "unused")

package android.os

class Looper {
    companion object {
        private val main = Looper()

        @JvmStatic
        fun getMainLooper(): Looper = main
    }
}

open class Handler(val looper: Looper) {
    fun post(r: Runnable): Boolean = true
}

open class PowerManager {
    open fun isIgnoringBatteryOptimizations(packageName: String): Boolean = false
}
