package dev.istmo.plugins.notifications.push

import android.content.Context
import androidx.annotation.Keep
import com.google.android.gms.common.ConnectionResult
import com.google.android.gms.common.GoogleApiAvailability
import com.google.android.gms.tasks.Task
import com.google.firebase.FirebaseApp
import com.google.firebase.messaging.FirebaseMessaging
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException
import kotlinx.coroutines.suspendCancellableCoroutine

/**
 * Firebase Cloud Messaging (`firebase-messaging` only).
 *
 * Firebase starts from the string resources istmo-build generates from
 * `[app.notifications.push.fcm]` (`google_app_id`, `google_api_key`,
 * `project_id`, `gcm_defaultSenderId`), which `FirebaseInitProvider`
 * reads at process start: no google-services.json, no google-services
 * Gradle plugin. Auto-init is off in the manifest, so no token exists
 * until the app calls `register`.
 */
@Keep
internal object FcmTransport : PushTransport {
    override val provider: PushProvider = PushProvider.Fcm

    override fun availability(context: Context): PushAvailability = when {
        FirebaseApp.getApps(context).isEmpty() -> PushAvailability.NotConfigured
        !servicesReady(context) -> PushAvailability.ServicesMissing
        else -> PushAvailability.Available
    }

    @Suppress("DEPRECATION") // getToken(): the token also addresses the device through the FID transition.
    override suspend fun register(context: Context, request: PushRequest): PushRegistration {
        if (FirebaseApp.getApps(context).isEmpty()) {
            PushCenter.error(PushError.NotConfigured("firebase values ([app.notifications.push.fcm])"))
        }
        val messaging = FirebaseMessaging.getInstance()
        messaging.isAutoInitEnabled = true
        val token = messaging.token.awaitResult()
        return PushCenter.changed(
            PushRegistration(PushProvider.Fcm, token, null, null, null, false, System.currentTimeMillis()),
        )
    }

    @Suppress("DEPRECATION")
    override suspend fun unregister(context: Context) {
        val messaging = FirebaseMessaging.getInstance()
        messaging.isAutoInitEnabled = false
        messaging.deleteToken().awaitResult()
    }

    /** Google Play services present and recent enough for this client. */
    private fun servicesReady(context: Context): Boolean =
        GoogleApiAvailability.getInstance().isGooglePlayServicesAvailable(context) == ConnectionResult.SUCCESS

    private suspend fun <T> Task<T>.awaitResult(): T = suspendCancellableCoroutine { cont ->
        addOnCompleteListener { task ->
            if (task.isSuccessful) {
                cont.resume(task.result)
            } else {
                val cause = task.exception
                cont.resumeWithException(
                    dev.istmo.runtime.BackendException(
                        PushError.Platform(PlatformError(0L, cause?.message ?: "FCM task failed")),
                    ),
                )
            }
        }
    }
}
