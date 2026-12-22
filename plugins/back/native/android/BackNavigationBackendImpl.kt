package dev.istmo.plugins.back

import android.app.Activity
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.window.OnBackAnimationCallback
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher
import androidx.activity.BackEventCompat
import androidx.activity.ComponentActivity
import androidx.activity.OnBackPressedCallback
import dev.istmo.runtime.BackendException
import dev.istmo.runtime.IstmoActivityBound
import java.lang.ref.WeakReference
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.suspendCancellableCoroutine

/**
 * Reference backend for `istmo.back`.
 *
 * On a `ComponentActivity` (`GameActivity` is one) the backend adds an
 * `OnBackPressedCallback` to its `OnBackPressedDispatcher`: it works at
 * every API level, and on API 34+ reports the predictive back gesture
 * (`handleOnBackStarted` / `Progressed` / `Cancelled`). On any other
 * activity (`NativeActivity`) it registers with the platform
 * `OnBackInvokedDispatcher` (API 33+; an `OnBackAnimationCallback` on 34+
 * for the progress); below API 33 such an activity gets no back events
 * (`capabilities().systemBack` is false there).
 *
 * The callback is enabled only while Rust said the app can go back
 * (`set_enabled`), which is what predictive back needs: with it disabled
 * the system plays its back-to-home animation and handles back itself.
 * The plugin's manifest opts the app in with
 * `android:enableOnBackInvokedCallback="true"`.
 *
 * The backend outlives its activity ([IstmoActivityBound]): the registry
 * builds it once and hands it each new activity, and the callback moves
 * along with the enabled flag. Every call touching an activity runs on
 * the main thread.
 */
class BackNavigationBackendImpl(activity: Activity) : BackNavigationBackend, IstmoActivityBound {

    private val main = Handler(Looper.getMainLooper())

    /** Every subscriber gets every event; nothing is replayed. */
    private val events = MutableSharedFlow<BackEvent>(
        extraBufferCapacity = 64,
        onBufferOverflow = BufferOverflow.DROP_OLDEST,
    )

    /** What Rust asked for; main thread only, like [host]. */
    private var enabled = false

    /** The current activity's registration. */
    private var host: Host? = null

    private var activityRef = WeakReference(activity)

    init {
        onMain { attach(activity) }
    }

    override fun attachActivity(activity: Activity) {
        onMain { attach(activity) }
    }

    override suspend fun capabilities(): BackCapabilities {
        val activity = activityRef.get()
        val system = activity is ComponentActivity || Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
        return BackCapabilities(
            systemBack = system,
            predictive = system && Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE,
        )
    }

    override suspend fun set_enabled(enabled: Boolean) = onMainAwait {
        this.enabled = enabled
        host?.setEnabled(enabled)
    }

    override fun events(): Flow<BackEvent> = events

    override suspend fun default_back() = onMainAwait {
        val activity = activityRef.get() ?: throw BackendException(BackError.NoActivity)
        // With our callback out of the way, the dispatcher runs the
        // activity's own back: finish, or move a root task to the back.
        host?.setEnabled(false)
        try {
            if (activity is ComponentActivity) {
                activity.onBackPressedDispatcher.onBackPressed()
            } else {
                @Suppress("DEPRECATION")
                activity.onBackPressed()
            }
        } finally {
            host?.setEnabled(enabled)
        }
    }

    /** Main thread. */
    private fun attach(activity: Activity) {
        host?.remove()
        activityRef = WeakReference(activity)
        host = when {
            activity is ComponentActivity -> CompatHost(activity)
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU -> PlatformHost(activity)
            else -> null
        }
        host?.setEnabled(enabled)
    }

    private fun emit(event: BackEvent) {
        events.tryEmit(event)
    }

    private fun progressOf(event: BackEventCompat) = BackProgress(
        progress = event.progress,
        touchX = event.touchX,
        touchY = event.touchY,
        edge = edgeOf(event.swipeEdge),
    )

    /** One activity's back callback. Main thread only. */
    private interface Host {
        fun setEnabled(enabled: Boolean)
        fun remove()
    }

    /** `OnBackPressedDispatcher` of a `ComponentActivity`. */
    private inner class CompatHost(activity: ComponentActivity) : Host {
        private val callback = object : OnBackPressedCallback(false) {
            override fun handleOnBackStarted(backEvent: BackEventCompat) {
                emit(BackEvent.Started(progressOf(backEvent)))
            }

            override fun handleOnBackProgressed(backEvent: BackEventCompat) {
                emit(BackEvent.Progressed(progressOf(backEvent)))
            }

            override fun handleOnBackCancelled() {
                emit(BackEvent.Cancelled)
            }

            override fun handleOnBackPressed() {
                emit(BackEvent.Invoked)
            }
        }

        init {
            // Tied to the activity's lifecycle: removed when it is destroyed.
            activity.onBackPressedDispatcher.addCallback(activity, callback)
        }

        override fun setEnabled(enabled: Boolean) {
            callback.isEnabled = enabled
        }

        override fun remove() {
            callback.remove()
        }
    }

    /**
     * The platform `OnBackInvokedDispatcher` (API 33+) of an activity that
     * is not a `ComponentActivity`. It has no enabled flag: the callback
     * is registered while enabled and unregistered otherwise.
     */
    private inner class PlatformHost(activity: Activity) : Host {
        private val owner = WeakReference(activity)
        private var registered = false
        private val callback: OnBackInvokedCallback =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                object : OnBackAnimationCallback {
                    override fun onBackStarted(backEvent: android.window.BackEvent) {
                        emit(BackEvent.Started(platformProgress(backEvent)))
                    }

                    override fun onBackProgressed(backEvent: android.window.BackEvent) {
                        emit(BackEvent.Progressed(platformProgress(backEvent)))
                    }

                    override fun onBackCancelled() {
                        emit(BackEvent.Cancelled)
                    }

                    override fun onBackInvoked() {
                        emit(BackEvent.Invoked)
                    }
                }
            } else {
                OnBackInvokedCallback { emit(BackEvent.Invoked) }
            }

        override fun setEnabled(enabled: Boolean) {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU || enabled == registered) return
            val dispatcher = owner.get()?.onBackInvokedDispatcher ?: return
            if (enabled) {
                dispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT, callback)
            } else {
                dispatcher.unregisterOnBackInvokedCallback(callback)
            }
            registered = enabled
        }

        override fun remove() {
            setEnabled(false)
        }
    }

    private fun platformProgress(event: android.window.BackEvent) = BackProgress(
        progress = event.progress,
        touchX = event.touchX,
        touchY = event.touchY,
        edge = edgeOf(event.swipeEdge),
    )

    private fun onMain(block: () -> Unit) {
        if (Looper.myLooper() == Looper.getMainLooper()) block() else main.post(block)
    }

    private suspend fun onMainAwait(block: () -> Unit) {
        if (Looper.myLooper() == Looper.getMainLooper()) return block()
        return suspendCancellableCoroutine { waiting ->
            main.post {
                val outcome = runCatching(block)
                if (waiting.isActive) waiting.resumeWith(outcome)
            }
        }
    }

    private companion object {
        /** `BackEvent.EDGE_LEFT` / `EDGE_RIGHT` (same values in androidx). */
        fun edgeOf(edge: Int): BackEdge = when (edge) {
            0 -> BackEdge.Left
            1 -> BackEdge.Right
            else -> BackEdge.NoEdge
        }
    }
}
