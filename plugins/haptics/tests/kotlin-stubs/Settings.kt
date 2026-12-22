// `Settings.System` and `Log` for `HapticsBackendImpl`. Never shipped.
@file:Suppress("UNUSED_PARAMETER", "unused")

package android.provider

object Settings {
    object System {
        @Deprecated("API 33")
        const val HAPTIC_FEEDBACK_ENABLED: String = "haptic_feedback_enabled"

        @JvmStatic
        fun getInt(resolver: android.content.ContentResolver, name: String, def: Int): Int = def
    }
}
