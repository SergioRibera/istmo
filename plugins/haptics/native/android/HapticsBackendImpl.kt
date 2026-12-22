package dev.istmo.plugins.haptics

import android.app.Activity
import android.content.Context
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.VibrationAttributes
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import android.provider.Settings
import android.util.Log
import android.view.HapticFeedbackConstants
import dev.istmo.runtime.IstmoActivityBound
import java.lang.ref.WeakReference

/**
 * Reference backend for `istmo.haptics`.
 *
 * Feedback plays through `View.performHapticFeedback` on the current
 * activity's window, with the `HapticFeedbackConstants` the device's API
 * level has (the table below). That path needs no permission and the
 * system applies the user's touch feedback setting itself. When there is
 * no window, or the view refuses, the `Vibrator` plays a matching effect
 * (`VibrationEffect.createPredefined` on API 29+, a short one-shot
 * before), and only while the touch feedback setting is on.
 *
 * - Light impact: `VIRTUAL_KEY`
 * - Medium impact: `KEYBOARD_TAP`
 * - Heavy impact: `CONTEXT_CLICK` (API 23+), else `LONG_PRESS`
 * - Soft impact: `TEXT_HANDLE_MOVE` (API 27+), else `CLOCK_TICK`
 * - Rigid impact: `KEYBOARD_PRESS` (API 27+), else `VIRTUAL_KEY`
 * - Selection: `SEGMENT_TICK` (API 34+), else `CLOCK_TICK`
 * - Success: `CONFIRM` (API 30+), else `VIRTUAL_KEY`
 * - Warning: `LONG_PRESS`
 * - Failure: `REJECT` (API 30+), else `LONG_PRESS`
 *
 * `play` returns once the feedback is queued on the main thread; Android
 * has nothing to warm up, so `prepare` does nothing.
 *
 * The backend outlives its activity ([IstmoActivityBound]): the
 * generated registry builds it once and hands it each new activity.
 */
class HapticsBackendImpl(activity: Activity) : HapticsBackend, IstmoActivityBound {

    private val context: Context = activity.applicationContext
    private val main = Handler(Looper.getMainLooper())

    @Volatile
    private var hostRef = WeakReference(activity)

    override fun attachActivity(activity: Activity) {
        hostRef = WeakReference(activity)
    }

    override suspend fun capabilities(): HapticsCapabilities =
        HapticsCapabilities(
            available = vibrator()?.hasVibrator() == true,
            enabled = touchFeedbackEnabled(),
        )

    override suspend fun prepare(feedback: Feedback) {}

    override suspend fun play(feedback: Feedback) {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            perform(feedback)
        } else {
            main.post { perform(feedback) }
        }
    }

    /** Main thread. */
    private fun perform(feedback: Feedback) {
        try {
            val view = hostRef.get()?.window?.peekDecorView()
            if (view != null && view.performHapticFeedback(constantFor(feedback))) return
            if (touchFeedbackEnabled()) vibrate(feedback)
        } catch (error: RuntimeException) {
            // A missing VIBRATE permission or a vibrator service gone:
            // feedback is best effort, never an error for the caller.
            Log.w(TAG, "haptic feedback failed", error)
        }
    }

    private fun constantFor(feedback: Feedback): Int {
        val sdk = Build.VERSION.SDK_INT
        return when (feedback) {
            is Feedback.Impact -> when (feedback.value) {
                ImpactStyle.Light -> HapticFeedbackConstants.VIRTUAL_KEY
                ImpactStyle.Medium -> HapticFeedbackConstants.KEYBOARD_TAP
                ImpactStyle.Heavy ->
                    if (sdk >= Build.VERSION_CODES.M) {
                        HapticFeedbackConstants.CONTEXT_CLICK
                    } else {
                        HapticFeedbackConstants.LONG_PRESS
                    }
                ImpactStyle.Soft ->
                    if (sdk >= Build.VERSION_CODES.O_MR1) {
                        HapticFeedbackConstants.TEXT_HANDLE_MOVE
                    } else {
                        HapticFeedbackConstants.CLOCK_TICK
                    }
                ImpactStyle.Rigid ->
                    if (sdk >= Build.VERSION_CODES.O_MR1) {
                        HapticFeedbackConstants.KEYBOARD_PRESS
                    } else {
                        HapticFeedbackConstants.VIRTUAL_KEY
                    }
            }
            Feedback.Selection ->
                if (sdk >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                    HapticFeedbackConstants.SEGMENT_TICK
                } else {
                    HapticFeedbackConstants.CLOCK_TICK
                }
            is Feedback.Notification -> when (feedback.value) {
                NotificationType.Success ->
                    if (sdk >= Build.VERSION_CODES.R) {
                        HapticFeedbackConstants.CONFIRM
                    } else {
                        HapticFeedbackConstants.VIRTUAL_KEY
                    }
                NotificationType.Warning -> HapticFeedbackConstants.LONG_PRESS
                NotificationType.Failure ->
                    if (sdk >= Build.VERSION_CODES.R) {
                        HapticFeedbackConstants.REJECT
                    } else {
                        HapticFeedbackConstants.LONG_PRESS
                    }
            }
        }
    }

    /** How strong the fallback vibration is. */
    private enum class Strength { Tick, Click, Heavy, Double }

    private fun strengthOf(feedback: Feedback): Strength = when (feedback) {
        is Feedback.Impact -> when (feedback.value) {
            ImpactStyle.Light, ImpactStyle.Soft -> Strength.Tick
            ImpactStyle.Medium, ImpactStyle.Rigid -> Strength.Click
            ImpactStyle.Heavy -> Strength.Heavy
        }
        Feedback.Selection -> Strength.Tick
        is Feedback.Notification -> when (feedback.value) {
            NotificationType.Success -> Strength.Click
            NotificationType.Warning, NotificationType.Failure -> Strength.Double
        }
    }

    private fun vibrate(feedback: Feedback) {
        val vibrator = vibrator() ?: return
        if (!vibrator.hasVibrator()) return
        val strength = strengthOf(feedback)
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) {
            @Suppress("DEPRECATION")
            vibrator.vibrate(if (strength == Strength.Heavy) 40L else 20L)
            return
        }
        val effect = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            VibrationEffect.createPredefined(
                when (strength) {
                    Strength.Tick -> VibrationEffect.EFFECT_TICK
                    Strength.Click -> VibrationEffect.EFFECT_CLICK
                    Strength.Heavy -> VibrationEffect.EFFECT_HEAVY_CLICK
                    Strength.Double -> VibrationEffect.EFFECT_DOUBLE_CLICK
                },
            )
        } else {
            when (strength) {
                Strength.Tick -> VibrationEffect.createOneShot(10L, VibrationEffect.DEFAULT_AMPLITUDE)
                Strength.Click -> VibrationEffect.createOneShot(20L, VibrationEffect.DEFAULT_AMPLITUDE)
                Strength.Heavy -> VibrationEffect.createOneShot(40L, VibrationEffect.DEFAULT_AMPLITUDE)
                Strength.Double -> VibrationEffect.createWaveform(longArrayOf(0L, 20L, 80L, 20L), -1)
            }
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            // Touch usage: the system scales it by the touch feedback
            // intensity the user picked.
            vibrator.vibrate(effect, VibrationAttributes.createForUsage(VibrationAttributes.USAGE_TOUCH))
        } else {
            vibrator.vibrate(effect)
        }
    }

    private fun vibrator(): Vibrator? =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            (context.getSystemService(Context.VIBRATOR_MANAGER_SERVICE) as? VibratorManager)?.defaultVibrator
        } else {
            @Suppress("DEPRECATION")
            context.getSystemService(Context.VIBRATOR_SERVICE) as? Vibrator
        }

    /** The system "touch feedback" switch (on when it cannot be read). */
    private fun touchFeedbackEnabled(): Boolean =
        try {
            @Suppress("DEPRECATION")
            Settings.System.getInt(context.contentResolver, Settings.System.HAPTIC_FEEDBACK_ENABLED, 1) != 0
        } catch (error: SecurityException) {
            true
        }

    private companion object {
        const val TAG = "IstmoHaptics"
    }
}
