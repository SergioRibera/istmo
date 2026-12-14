@file:Suppress("UNUSED_PARAMETER", "unused")

package android.net

object InetAddresses {
    @JvmStatic
    fun isNumericAddress(address: String): Boolean = false

    @JvmStatic
    fun parseNumericAddress(address: String): java.net.InetAddress = java.net.InetAddress.getLoopbackAddress()
}
