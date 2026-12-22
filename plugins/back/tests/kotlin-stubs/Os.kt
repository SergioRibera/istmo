// `Looper` / `Handler` for `BackNavigationBackendImpl`. Never shipped.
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
}
