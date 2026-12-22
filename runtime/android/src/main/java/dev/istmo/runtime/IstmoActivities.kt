package dev.istmo.runtime

import android.app.NativeActivity
import android.content.Intent
import android.os.Bundle
import android.view.View
import android.view.ViewGroup
import android.view.inputmethod.EditorInfo
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import com.google.androidgamesdk.GameActivity
import com.google.androidgamesdk.gametextinput.State

/**
 * What [IstmoGameActivity] and [IstmoNativeActivity] do with the process
 * when the activity is destroyed for good (finishing, its task removed,
 * or reclaimed by the system; never on a configuration change).
 *
 * The Rust side of both (`android-activity`, under winit) waits in
 * `onDestroy` for the `android_main` thread to return, and winit's event
 * loop never returns nor can be created again in the same process: a
 * process kept alive by something else (a foreground service) would hang
 * its main thread there for good, an ANR. Ending the process before that
 * wait avoids it; the next launch starts a fresh process.
 */
enum class ExitOnDestroy {
    /** Keep the process: Android's default, for Rust code that returns from `android_main`. */
    Never,

    /**
     * End the process unless a service of the app was started in it
     * (a tunnel in its own process, e.g. `istmo-vpn`'s `tunnel-process`,
     * does not count) or another istmo activity is still alive. A process
     * that a started service keeps behaves as with [Never].
     */
    WhenNoServiceRuns,

    /** End the process whatever runs in it. */
    Always,
}

/**
 * `GameActivity` host for Rust-driven apps (winit / eframe with the
 * `android-game-activity` feature). Starts the runtime and registers
 * every plugin before the Rust entry point runs; being a
 * `ComponentActivity`, it can host plugins that register activity-result
 * launchers.
 *
 * Links the app is opened with (`[[app.url_scheme]]`) reach the
 * `istmo.deeplinks` queue ([IstmoDeepLinks]), from the intent that
 * started it and from later ones (declare it `singleTop` so they arrive
 * through `onNewIntent` instead of starting a second activity).
 *
 * Text typed on the on-screen keyboard reaches the `istmo.soft_keyboard`
 * queue as edits ([IstmoSoftKeyboard]): winit drops `GameActivity`'s text
 * input state, which is how keyboards such as Gboard deliver letters.
 * Override [publishesSoftKeyboard] to keep `GameActivity`'s own handling.
 *
 * Declare it (or a subclass) in `AndroidManifest.xml` with the
 * `android.app.lib_name` meta-data. Apps using it add the
 * `androidx.games:games-activity` dependency.
 */
open class IstmoGameActivity : GameActivity() {
    /** See [ExitOnDestroy]; override to change it. */
    protected open val exitOnDestroy: ExitOnDestroy get() = ExitOnDestroy.WhenNoServiceRuns

    /**
     * Whether on-screen keyboard text goes to `istmo.soft_keyboard`
     * instead of `GameActivity`'s native text input events (which winit
     * drops). Override with `false` for a Rust side that reads them.
     */
    protected open val publishesSoftKeyboard: Boolean get() = true

    private val softKeyboard = IstmoSoftKeyboard()

    override fun onCreate(savedInstanceState: Bundle?) {
        IstmoHost.onCreate(this)
        super.onCreate(savedInstanceState)
        // The surface view's insets listener is GameActivity's own; the
        // keyboard animation is followed on its parent.
        (mSurfaceView?.parent as? View)?.let { IstmoSafeArea.follow(this, it) }
        // A recreated activity (rotation, process restore) already
        // published the intent it was started with.
        if (savedInstanceState == null) IstmoDeepLinks.publish(intent)
    }

    /** Publishes every inset change to `istmo.safe_area` (see [IstmoSafeArea]). */
    override fun onApplyWindowInsets(v: View, insets: WindowInsetsCompat): WindowInsetsCompat {
        IstmoSafeArea.publish(this, insets)
        return super.onApplyWindowInsets(v, insets)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        IstmoDeepLinks.publish(intent)
    }

    override fun stateChanged(newState: State, dismissed: Boolean) {
        if (!publishesSoftKeyboard) return super.stateChanged(newState, dismissed)
        softKeyboard.stateChanged(newState.text)
    }

    override fun onEditorAction(action: Int) {
        if (!publishesSoftKeyboard) return super.onEditorAction(action)
        if (action != EditorInfo.IME_ACTION_NONE) softKeyboard.editorAction()
    }

    override fun onSoftwareKeyboardVisibilityChanged(visible: Boolean) {
        super.onSoftwareKeyboardVisibilityChanged(visible)
        if (publishesSoftKeyboard && !visible) {
            // Each time the keyboard opens it starts from an empty text.
            softKeyboard.reset()
            setTextInputState(State("", 0, 0, -1, -1))
        }
    }

    override fun onDestroy() {
        // Before `super`, which waits for the Rust thread.
        IstmoHost.exitBeforeTeardown(this, exitOnDestroy)
        super.onDestroy()
        IstmoHost.onDestroy(this)
    }
}

/**
 * `NativeActivity` host for Rust-driven apps (winit / eframe with the
 * `android-native-activity` feature). Plugins whose backend needs a
 * `ComponentActivity` cannot run on it; use [IstmoGameActivity] for those.
 * Links reach the `istmo.deeplinks` queue as with [IstmoGameActivity];
 * having no `GameTextInput`, it publishes nothing on `istmo.soft_keyboard`.
 */
open class IstmoNativeActivity : NativeActivity() {
    /** See [ExitOnDestroy]; override to change it. */
    protected open val exitOnDestroy: ExitOnDestroy get() = ExitOnDestroy.WhenNoServiceRuns

    override fun onCreate(savedInstanceState: Bundle?) {
        IstmoHost.onCreate(this)
        super.onCreate(savedInstanceState)
        val decor = window.decorView
        ViewCompat.setOnApplyWindowInsetsListener(decor) { v, insets ->
            IstmoSafeArea.publish(this, insets)
            ViewCompat.onApplyWindowInsets(v, insets)
        }
        (decor as? ViewGroup)?.getChildAt(0)?.let { IstmoSafeArea.follow(this, it) }
        if (savedInstanceState == null) IstmoDeepLinks.publish(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        IstmoDeepLinks.publish(intent)
    }

    override fun onDestroy() {
        // Before `super`, which waits for the Rust thread.
        IstmoHost.exitBeforeTeardown(this, exitOnDestroy)
        super.onDestroy()
        IstmoHost.onDestroy(this)
    }
}
