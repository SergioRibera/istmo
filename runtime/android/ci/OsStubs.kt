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
}

interface IBinder
