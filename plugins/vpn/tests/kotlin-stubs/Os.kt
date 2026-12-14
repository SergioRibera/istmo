@file:Suppress("UNUSED_PARAMETER", "unused")

package android.os

class ParcelFileDescriptor : java.io.Closeable {
    fun detachFd(): Int = -1
    val fileDescriptor: java.io.FileDescriptor get() = java.io.FileDescriptor()
    override fun close() {}

    companion object {
        @JvmStatic
        @Throws(java.io.IOException::class)
        fun fromFd(fd: Int): ParcelFileDescriptor = ParcelFileDescriptor()
    }
}
