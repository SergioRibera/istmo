package dev.istmo.runtime

import android.app.Activity
import android.view.View
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsAnimationCompat
import androidx.core.view.WindowInsetsCompat

/**
 * Publishes the window's insets to the `istmo.safe_area` stream, in
 * density-independent pixels (the logical points Rust UIs lay out in).
 *
 * `systemBars` carries the status and navigation bars (with gesture
 * navigation, only the gesture handle's strip: never the larger
 * system-gesture areas), `ime` the on-screen keyboard measured from the
 * window's bottom edge, `displayCutout` notches and camera holes.
 *
 * [follow] also publishes every frame of the keyboard's show and hide
 * animation, so a UI that lifts its content above the keyboard moves with
 * it instead of jumping once the animation ended.
 */
object IstmoSafeArea {
    /**
     * Inset animations running. The window's final insets arrive when one
     * starts; its frames are published instead, so the keyboard's height
     * does not jump to its end before sliding.
     */
    @Volatile
    private var animating = 0

    /**
     * Publishes [insets] as seen by [activity]'s window, unless an inset
     * animation [follow] watches is running (its frames are published).
     */
    fun publish(activity: Activity, insets: WindowInsetsCompat) {
        if (animating == 0) send(activity, insets)
    }

    /**
     * Publishes the insets of [view]'s window during inset animations (the
     * keyboard sliding in and out). Install it on a view without its own
     * insets listener: on API 21 to 29 the compat callback takes the view's
     * `OnApplyWindowInsetsListener` slot.
     */
    fun follow(activity: Activity, view: View) {
        ViewCompat.setWindowInsetsAnimationCallback(
            view,
            object : WindowInsetsAnimationCompat.Callback(DISPATCH_MODE_CONTINUE_ON_SUBTREE) {
                override fun onPrepare(animation: WindowInsetsAnimationCompat) {
                    animating += 1
                }

                override fun onProgress(
                    insets: WindowInsetsCompat,
                    running: MutableList<WindowInsetsAnimationCompat>,
                ): WindowInsetsCompat {
                    send(activity, insets)
                    return insets
                }

                override fun onEnd(animation: WindowInsetsAnimationCompat) {
                    animating = (animating - 1).coerceAtLeast(0)
                    ViewCompat.getRootWindowInsets(view)?.let { send(activity, it) }
                }
            },
        )
    }

    private fun send(activity: Activity, insets: WindowInsetsCompat) {
        val density = activity.resources.displayMetrics.density
        val bars = insets.getInsets(WindowInsetsCompat.Type.systemBars())
        val ime = insets.getInsets(WindowInsetsCompat.Type.ime())
        val cutout = insets.getInsets(WindowInsetsCompat.Type.displayCutout())
        IstmoRuntime.publishSafeArea(
            bars.top / density, bars.right / density, bars.bottom / density, bars.left / density,
            ime.top / density, ime.right / density, ime.bottom / density, ime.left / density,
            cutout.top / density, cutout.right / density, cutout.bottom / density, cutout.left / density,
        )
    }
}
