@file:Suppress("UNUSED_PARAMETER", "unused")

package android.os

class Looper {
    companion object {
        private val main = Looper()

        @JvmStatic
        fun getMainLooper(): Looper = main

        @JvmStatic
        fun myLooper(): Looper? = null
    }
}

open class Handler(val looper: Looper) {
    fun post(r: Runnable): Boolean = true
    fun postDelayed(r: Runnable, delayMillis: Long): Boolean = true
    fun removeCallbacks(r: Runnable) {}
}

open class PersistableBundle {
    fun putString(key: String, value: String?) {}
    fun putBoolean(key: String, value: Boolean) {}
    fun getString(key: String): String? = null
}

object SystemClock {
    @JvmStatic
    fun uptimeMillis(): Long = 0
}
