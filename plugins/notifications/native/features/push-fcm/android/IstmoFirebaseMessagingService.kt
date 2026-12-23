package dev.istmo.plugins.notifications.push

import android.util.Log
import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage

/**
 * Receives FCM messages, also when a message started the process. The
 * plugin's server sends data messages at high priority, so this runs in
 * the background and with the app closed (not after a force stop: Android
 * delivers nothing to a stopped app until the user opens it again).
 */
class IstmoFirebaseMessagingService : FirebaseMessagingService() {
    @Suppress("OVERRIDE_DEPRECATION") // The token flow stays until the FID one is adopted.
    override fun onNewToken(token: String) {
        PushCenter.init(this)
        // Only a token the app asked for: auto-init stays off until `register`.
        if (PushCenter.current()?.provider != PushProvider.Fcm) return
        PushCenter.changed(PushRegistration(PushProvider.Fcm, token, null, null, null, false, System.currentTimeMillis()))
    }

    override fun onMessageReceived(message: RemoteMessage) {
        PushCenter.deliver(this, PushProvider.Fcm, message.data)
    }

    override fun onDeletedMessages() {
        // Messages expired on the server while the device was offline: the
        // app syncs on its next start.
        Log.i("istmo.notifications.push", "FCM dropped pending messages")
    }
}
