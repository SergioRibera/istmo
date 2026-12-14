// The `IstmoHost` surface the service calls; the real object needs the
// Android SDK and the Rust library.
@file:Suppress("UNUSED_PARAMETER")

package dev.istmo.runtime

object IstmoHost {
    fun startHeadless(context: android.content.Context, libraryName: String? = null) {}
}
