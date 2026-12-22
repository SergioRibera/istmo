package dev.istmo.plugins.health

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Intent
import android.net.Uri
import android.os.Bundle

/**
 * The activity Health Connect opens from its permission screen (Android
 * 13: `androidx.health.ACTION_SHOW_PERMISSIONS_RATIONALE`; Android 14+:
 * the `VIEW_PERMISSION_USAGE` alias in the plugin's manifest) to show why
 * the app reads health data. It opens the app's privacy policy, the same
 * one given to Google Play, from the string resource
 * `istmo_health_privacy_policy_url` the app defines, then closes.
 *
 * Apps with their own rationale screen point the manifest entries at it
 * instead (`tools:node="remove"` on these two).
 */
class IstmoHealthPrivacyPolicyActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // A plugin's resources merge into the app, which owns the `R` class.
        val id = resources.getIdentifier(URL_RESOURCE, "string", packageName)
        val url = if (id != 0) getString(id) else ""
        if (url.isNotBlank()) {
            try {
                startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)))
            } catch (_: ActivityNotFoundException) {
                // No browser: nothing else to show.
            }
        }
        finish()
    }

    private companion object {
        const val URL_RESOURCE = "istmo_health_privacy_policy_url"
    }
}
