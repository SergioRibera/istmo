// The androidx.activity back surface `BackNavigationBackendImpl` uses, so
// `scripts/check-plugin-native.sh` compiles it on a plain JVM. Never
// shipped.
@file:Suppress("UNUSED_PARAMETER", "unused")

package androidx.activity

class BackEventCompat(val touchX: Float, val touchY: Float, val progress: Float, val swipeEdge: Int)

abstract class OnBackPressedCallback(enabled: Boolean) {
    var isEnabled: Boolean = enabled
    fun remove() {}
    open fun handleOnBackStarted(backEvent: BackEventCompat) {}
    open fun handleOnBackProgressed(backEvent: BackEventCompat) {}
    open fun handleOnBackCancelled() {}
    abstract fun handleOnBackPressed()
}

class OnBackPressedDispatcher {
    fun addCallback(owner: ComponentActivity, onBackPressedCallback: OnBackPressedCallback) {}
    fun onBackPressed() {}
}

open class ComponentActivity : android.app.Activity() {
    val onBackPressedDispatcher: OnBackPressedDispatcher = OnBackPressedDispatcher()
}
