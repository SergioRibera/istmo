@file:Suppress("unused")

package android.os

object Build {
    object VERSION {
        const val SDK_INT: Int = 36
    }

    object VERSION_CODES {
        const val Q: Int = 29
    }
}

open class Bundle {
    open fun getString(key: String): String? = null
}

interface IBinder
