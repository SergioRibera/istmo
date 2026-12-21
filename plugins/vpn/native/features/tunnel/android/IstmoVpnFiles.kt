package dev.istmo.plugins.vpn

import android.content.Context
import android.os.Process
import android.util.Log
import java.io.File
import java.io.IOException

/**
 * Small files the app and the tunnel share: what `VpnClient::prepare`
 * and `set_notification` keep for a tunnel the system starts later.
 *
 * The tunnel may run in a process of its own (`tunnel-process`), and
 * `SharedPreferences` caches a file per process without seeing another
 * process's writes, so these are plain files under the app's no-backup
 * directory, read anew every time and replaced whole (written to a
 * temporary file, then renamed over the old one).
 */
internal object IstmoVpnFiles {

    private const val DIRECTORY = "istmo-vpn"

    /** The file's bytes, `null` when it does not exist or cannot be read. */
    fun read(context: Context, name: String): ByteArray? {
        val file = File(directory(context), name)
        return try {
            if (file.isFile) file.readBytes() else null
        } catch (e: IOException) {
            null
        }
    }

    /** Replace the file with [bytes], or delete it when `null`. */
    fun write(context: Context, name: String, bytes: ByteArray?) {
        val directory = directory(context)
        val file = File(directory, name)
        if (bytes == null) {
            file.delete()
            return
        }
        try {
            directory.mkdirs()
            // One temporary file per process: both may write at once.
            val temporary = File(directory, "$name.${Process.myPid()}.tmp")
            temporary.writeBytes(bytes)
            if (!temporary.renameTo(file)) {
                temporary.delete()
                throw IOException("cannot replace ${file.name}")
            }
        } catch (e: IOException) {
            // The previous file stays: later reads see the value before this write.
            Log.w("istmo.vpn", "cannot write $name: ${e.message}")
        }
    }

    private fun directory(context: Context): File = File(context.applicationContext.noBackupFilesDir, DIRECTORY)
}
