@file:Suppress("UNUSED_PARAMETER", "unused")

package android.net

abstract class Uri {
    open val scheme: String? get() = null
    open fun normalizeScheme(): Uri = this

    companion object {
        @JvmStatic
        fun parse(uriString: String): Uri = object : Uri() {}
    }
}
