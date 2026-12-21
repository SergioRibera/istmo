package dev.istmo.plugins.vpn

import android.app.ActivityManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.PowerManager
import android.provider.Settings

/** The app's battery optimization and the screens that change it. */
internal object IstmoBattery {

    fun state(context: Context): BatteryOptimization {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.M) return BatteryOptimization.NotApplicable
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            val activities = context.getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager
            if (activities?.isBackgroundRestricted == true) return BatteryOptimization.Restricted
        }
        val power = context.getSystemService(Context.POWER_SERVICE) as? PowerManager
            ?: return BatteryOptimization.NotApplicable
        return if (power.isIgnoringBatteryOptimizations(context.packageName)) {
            BatteryOptimization.Unrestricted
        } else {
            BatteryOptimization.Optimized
        }
    }

    /** The system dialog asking to exempt this app (needs `REQUEST_IGNORE_BATTERY_OPTIMIZATIONS`). */
    fun exemptionRequest(context: Context): Intent =
        Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:${context.packageName}"))

    /** The system's list of apps and their battery optimization. */
    fun optimizationList(): Intent = Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)

    /** The app's own page in the system settings. */
    fun appDetails(context: Context): Intent =
        Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:${context.packageName}"))
}
