package dev.istmo.plugins.clipboard

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.PersistableBundle
import android.os.SystemClock
import dev.istmo.runtime.BackendException
import java.util.UUID
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException
import kotlinx.coroutines.suspendCancellableCoroutine

/**
 * Reference backend for `istmo.clipboard` on top of `ClipboardManager`.
 *
 * Sensitive copies carry `ClipDescription.EXTRA_IS_SENSITIVE`, which
 * Android 13+ honours by masking the content in the copy confirmation
 * preview and keyboards honour by not suggesting it. A copy with a
 * timeout is cleared after it, but only if the clipboard still holds
 * that copy: every copy carries a random token in its description's
 * extras (API 24+; below, the text itself is compared).
 *
 * Android 10+ hides the clipboard from apps without input focus, so at
 * a deadline that falls while the app is in the background the check
 * cannot be made. It is then repeated every [RETRY_MS] for up to
 * [RETRY_WINDOW_MS], clearing the copy once the app is back in front.
 * The timer lives in this process: if the process dies first, nothing
 * clears the copy (Android 13+ clears the clipboard itself after about
 * an hour).
 *
 * Every `ClipboardManager` call runs on the main thread.
 */
class ClipboardBackendImpl(context: Context) : ClipboardBackend {

    private val context: Context = context.applicationContext
    private val main = Handler(Looper.getMainLooper())

    /** The copy a timed clear is waiting for; main thread only. */
    private var pending: Pending? = null

    private inner class Pending(
        val token: String,
        val text: String,
        val giveUpAt: Long,
    ) : Runnable {
        override fun run() = timedClear(this)
    }

    private val manager: ClipboardManager
        get() = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
            ?: throw BackendException(ClipboardError.Unavailable)

    override suspend fun read_text(): String? = onMain {
        val clip = manager.primaryClip ?: return@onMain null
        if (clip.itemCount == 0) return@onMain null
        clip.getItemAt(0).coerceToText(context).toString()
    }

    override suspend fun copy_text(item: CopyText) = onMain<Unit> {
        cancelPending()
        val token = UUID.randomUUID().toString()
        val clip = ClipData.newPlainText("", item.text)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
            val extras = PersistableBundle()
            extras.putString(TOKEN_EXTRA, token)
            if (item.sensitivity == Sensitivity.Sensitive) {
                extras.putBoolean(EXTRA_IS_SENSITIVE, true)
            }
            clip.description.extras = extras
        }
        manager.setPrimaryClip(clip)
        val after = item.clearAfterMs ?: return@onMain
        val delay = if (after > Long.MAX_VALUE.toULong()) Long.MAX_VALUE else after.toLong()
        val now = SystemClock.uptimeMillis()
        val giveUpAt = if (delay > Long.MAX_VALUE - now - RETRY_WINDOW_MS) {
            Long.MAX_VALUE
        } else {
            now + delay + RETRY_WINDOW_MS
        }
        val next = Pending(token, item.text, giveUpAt)
        pending = next
        main.postDelayed(next, delay)
    }

    override suspend fun clear() = onMain<Unit> {
        cancelPending()
        clearClipboard()
    }

    private fun cancelPending() {
        pending?.let { main.removeCallbacks(it) }
        pending = null
    }

    private fun clearClipboard() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            manager.clearPrimaryClip()
        } else {
            manager.setPrimaryClip(ClipData.newPlainText("", ""))
        }
    }

    /** Runs on the main thread at the deadline (and on each retry). */
    private fun timedClear(due: Pending) {
        if (pending !== due) return
        when (holds(due)) {
            true -> {
                pending = null
                runCatching { clearClipboard() }
            }
            false -> pending = null
            null -> if (SystemClock.uptimeMillis() < due.giveUpAt) {
                main.postDelayed(due, RETRY_MS)
            } else {
                pending = null
            }
        }
    }

    /** Whether the clipboard still holds [due]; `null` when hidden from us. */
    private fun holds(due: Pending): Boolean? {
        val manager = runCatching { manager }.getOrNull() ?: return null
        val description = runCatching { manager.primaryClipDescription }.getOrNull()
            ?: return hiddenOrEmpty()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
            return description.extras?.getString(TOKEN_EXTRA) == due.token
        }
        val clip = runCatching { manager.primaryClip }.getOrNull() ?: return null
        return clip.itemCount > 0 && clip.getItemAt(0).text?.toString() == due.text
    }

    /**
     * No description: either the clipboard is empty or Android 10+ hides
     * it from an unfocused app, which cannot tell the two apart. Before
     * Android 10 nothing is hidden, so it is empty.
     */
    private fun hiddenOrEmpty(): Boolean? =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) null else false

    private suspend fun <T> onMain(block: () -> T): T {
        val run = {
            try {
                block()
            } catch (e: BackendException) {
                throw e
            } catch (e: RuntimeException) {
                throw BackendException(ClipboardError.Backend(e.message ?: e.javaClass.name))
            }
        }
        if (Looper.myLooper() == Looper.getMainLooper()) return run()
        return suspendCancellableCoroutine { waiting ->
            main.post {
                try {
                    waiting.resume(run())
                } catch (e: Throwable) {
                    waiting.resumeWithException(e)
                }
            }
        }
    }

    companion object {
        /**
         * `ClipDescription.EXTRA_IS_SENSITIVE` (API 33). Android asks apps
         * on older versions to set the same key by name, which keyboards
         * and clipboard previews there may honour.
         */
        const val EXTRA_IS_SENSITIVE: String = "android.content.extra.IS_SENSITIVE"

        /** Identifies the copy a timed clear belongs to. */
        const val TOKEN_EXTRA: String = "dev.istmo.clipboard.TOKEN"

        /** Interval between checks while the clipboard is hidden from the app. */
        const val RETRY_MS: Long = 2_000

        /** How long after the deadline the checks go on. */
        const val RETRY_WINDOW_MS: Long = 10 * 60 * 1_000
    }
}
