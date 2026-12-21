package dev.istmo.runtime

import android.app.NativeActivity
import android.content.Intent
import android.os.Bundle
import com.google.androidgamesdk.GameActivity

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
 * Declare it (or a subclass) in `AndroidManifest.xml` with the
 * `android.app.lib_name` meta-data. Apps using it add the
 * `androidx.games:games-activity` dependency.
 */
open class IstmoGameActivity : GameActivity() {
    /** See [ExitOnDestroy]; override to change it. */
    protected open val exitOnDestroy: ExitOnDestroy get() = ExitOnDestroy.WhenNoServiceRuns

    override fun onCreate(savedInstanceState: Bundle?) {
        IstmoHost.onCreate(this)
        super.onCreate(savedInstanceState)
        // A recreated activity (rotation, process restore) already
        // published the intent it was started with.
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

/**
 * `NativeActivity` host for Rust-driven apps (winit / eframe with the
 * `android-native-activity` feature). Plugins whose backend needs a
 * `ComponentActivity` cannot run on it; use [IstmoGameActivity] for those.
 * Links reach the `istmo.deeplinks` queue as with [IstmoGameActivity].
 */
open class IstmoNativeActivity : NativeActivity() {
    /** See [ExitOnDestroy]; override to change it. */
    protected open val exitOnDestroy: ExitOnDestroy get() = ExitOnDestroy.WhenNoServiceRuns

    override fun onCreate(savedInstanceState: Bundle?) {
        IstmoHost.onCreate(this)
        super.onCreate(savedInstanceState)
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
