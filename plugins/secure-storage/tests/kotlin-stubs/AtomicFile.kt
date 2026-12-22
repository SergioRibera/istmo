@file:Suppress("UNUSED_PARAMETER", "unused")

package android.util

import java.io.File
import java.io.FileOutputStream

class AtomicFile(baseName: File) {
    fun delete() {}
    fun readFully(): ByteArray = ByteArray(0)
    fun startWrite(): FileOutputStream = FileOutputStream("/dev/null")
    fun finishWrite(str: FileOutputStream?) {}
    fun failWrite(str: FileOutputStream?) {}
}
