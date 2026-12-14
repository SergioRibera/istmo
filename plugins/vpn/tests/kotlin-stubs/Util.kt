@file:Suppress("UNUSED_PARAMETER", "unused")

package android.util

object Base64 {
    const val NO_WRAP: Int = 2

    @JvmStatic
    fun encodeToString(input: ByteArray, flags: Int): String = ""

    @JvmStatic
    fun decode(str: String, flags: Int): ByteArray = ByteArray(0)
}
