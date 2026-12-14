@file:Suppress("UNUSED_PARAMETER", "unused")

package android.security

object KeyChain {
    @JvmStatic
    fun getPrivateKey(context: android.content.Context, alias: String): java.security.PrivateKey? = null

    @JvmStatic
    fun getCertificateChain(context: android.content.Context, alias: String): Array<java.security.cert.X509Certificate>? = null
}
