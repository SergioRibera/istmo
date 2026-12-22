// `android.window` back callbacks (API 33+), for backends that take
// system back (back navigation).
@file:Suppress("UNUSED_PARAMETER", "unused")

package android.window

open class BackEvent(touchX: Float, touchY: Float, progress: Float, swipeEdge: Int) {
    open val touchX: Float get() = 0f
    open val touchY: Float get() = 0f
    open val progress: Float get() = 0f
    open val swipeEdge: Int get() = 0

    companion object {
        const val EDGE_LEFT: Int = 0
        const val EDGE_RIGHT: Int = 1
    }
}

fun interface OnBackInvokedCallback {
    fun onBackInvoked()
}

interface OnBackAnimationCallback : OnBackInvokedCallback {
    fun onBackStarted(backEvent: BackEvent) {}
    fun onBackProgressed(backEvent: BackEvent) {}
    fun onBackCancelled() {}
}

open class OnBackInvokedDispatcher {
    open fun registerOnBackInvokedCallback(priority: Int, callback: OnBackInvokedCallback) {}
    open fun unregisterOnBackInvokedCallback(callback: OnBackInvokedCallback) {}

    companion object {
        const val PRIORITY_DEFAULT: Int = 0
    }
}
