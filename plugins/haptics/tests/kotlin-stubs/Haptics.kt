// The Android SDK surface `HapticsBackendImpl` uses beyond the shared
// stubs of `runtime/android/ci`, so `scripts/check-plugin-native.sh`
// compiles it on a plain JVM. Never shipped.
@file:Suppress("UNUSED_PARAMETER", "unused")

package android.os

class Looper {
    companion object {
        private val main = Looper()

        @JvmStatic
        fun getMainLooper(): Looper = main

        @JvmStatic
        fun myLooper(): Looper? = null
    }
}

open class Handler(val looper: Looper) {
    fun post(r: Runnable): Boolean = true
}

open class VibrationEffect {
    companion object {
        const val DEFAULT_AMPLITUDE: Int = -1
        const val EFFECT_CLICK: Int = 0
        const val EFFECT_DOUBLE_CLICK: Int = 1
        const val EFFECT_TICK: Int = 2
        const val EFFECT_HEAVY_CLICK: Int = 5

        @JvmStatic
        fun createOneShot(milliseconds: Long, amplitude: Int): VibrationEffect = VibrationEffect()

        @JvmStatic
        fun createWaveform(timings: LongArray, repeat: Int): VibrationEffect = VibrationEffect()

        @JvmStatic
        fun createPredefined(effectId: Int): VibrationEffect = VibrationEffect()
    }
}

open class VibrationAttributes {
    companion object {
        const val USAGE_TOUCH: Int = 18

        @JvmStatic
        fun createForUsage(usage: Int): VibrationAttributes = VibrationAttributes()
    }
}

open class Vibrator {
    open fun hasVibrator(): Boolean = false

    @Deprecated("API 26")
    open fun vibrate(milliseconds: Long) {}
    open fun vibrate(effect: VibrationEffect) {}
    open fun vibrate(effect: VibrationEffect, attributes: VibrationAttributes) {}
}

open class VibratorManager {
    open val defaultVibrator: Vibrator get() = Vibrator()
}
