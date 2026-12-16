// The Android SDK surface `ClipboardBackendImpl` uses beyond the shared
// stubs of `runtime/android/ci`, so `scripts/check-plugin-native.sh`
// compiles it on a plain JVM. Never shipped.
@file:Suppress("UNUSED_PARAMETER", "unused")

package android.content

open class ClipDescription {
    var extras: android.os.PersistableBundle? = null
}

open class ClipData {
    val description: ClipDescription = ClipDescription()
    val itemCount: Int get() = 0
    fun getItemAt(index: Int): Item = Item()

    open class Item {
        val text: CharSequence? get() = null
        fun coerceToText(context: Context): CharSequence = ""
    }

    companion object {
        @JvmStatic
        fun newPlainText(label: CharSequence?, text: CharSequence): ClipData = ClipData()
    }
}

open class ClipboardManager {
    open val primaryClip: ClipData? get() = null
    open val primaryClipDescription: ClipDescription? get() = null
    open fun setPrimaryClip(clip: ClipData) {}
    open fun clearPrimaryClip() {}
    open fun hasPrimaryClip(): Boolean = false
}
