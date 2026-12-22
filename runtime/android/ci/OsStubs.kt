@file:Suppress("unused")

package android.os

object Build {
    object VERSION {
        const val SDK_INT: Int = 36
        const val RELEASE: String = "16"
        const val SECURITY_PATCH: String = "2026-11-05"
    }

    object VERSION_CODES {
        const val LOLLIPOP_MR1: Int = 22
        const val M: Int = 23
        const val N: Int = 24
        const val O: Int = 26
        const val O_MR1: Int = 27
        const val P: Int = 28
        const val Q: Int = 29
        const val R: Int = 30
        const val S: Int = 31
        const val TIRAMISU: Int = 33
        const val UPSIDE_DOWN_CAKE: Int = 34
        const val VANILLA_ICE_CREAM: Int = 35
    }
}

open class Bundle {
    open fun getString(key: String): String? = null
    open fun putString(key: String, value: String?) {}
    open fun getByteArray(key: String): ByteArray? = null
    open fun putByteArray(key: String, value: ByteArray?) {}
    open fun getBoolean(key: String, defaultValue: Boolean): Boolean = defaultValue
    open fun putBoolean(key: String, value: Boolean) {}
    open fun getInt(key: String, defaultValue: Int): Int = defaultValue
    open fun putInt(key: String, value: Int) {}
    open fun getLong(key: String): Long = 0L
    open fun putLong(key: String, value: Long) {}
    open fun containsKey(key: String): Boolean = false
}

interface IBinder
