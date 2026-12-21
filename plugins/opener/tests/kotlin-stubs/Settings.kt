// The Android SDK surface `OpenerBackendImpl` uses beyond the shared
// stubs of `runtime/android/ci`, so `scripts/check-plugin-native.sh`
// compiles it on a plain JVM. Never shipped.
@file:Suppress("unused")

package android.provider

object Settings {
    const val ACTION_APPLICATION_DETAILS_SETTINGS: String = "android.settings.APPLICATION_DETAILS_SETTINGS"
    const val ACTION_APP_NOTIFICATION_SETTINGS: String = "android.settings.APP_NOTIFICATION_SETTINGS"
    const val ACTION_VPN_SETTINGS: String = "android.settings.VPN_SETTINGS"
    const val ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS: String =
        "android.settings.IGNORE_BATTERY_OPTIMIZATION_SETTINGS"
    const val EXTRA_APP_PACKAGE: String = "android.provider.extra.APP_PACKAGE"
}
