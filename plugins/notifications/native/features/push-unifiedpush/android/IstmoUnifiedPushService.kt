package dev.istmo.plugins.notifications.push

import android.util.Log
import org.json.JSONException
import org.json.JSONObject
import org.unifiedpush.android.connector.FailedReason
import org.unifiedpush.android.connector.PushService
import org.unifiedpush.android.connector.UnifiedPush
import org.unifiedpush.android.connector.data.PushEndpoint
import org.unifiedpush.android.connector.data.PushMessage as UpMessage

/**
 * Receives the distributor's events, also when one started the process.
 * Message bodies are the JSON object of the payload convention,
 * decrypted by the connector.
 */
class IstmoUnifiedPushService : PushService() {
    override fun onNewEndpoint(endpoint: PushEndpoint, instance: String) {
        PushCenter.init(this)
        val keys = endpoint.pubKeySet?.let { PushKeys(it.pubKey, it.auth) }
        val distributor = UnifiedPush.getAckDistributor(this) ?: UnifiedPush.getSavedDistributor(this)
        PushCenter.changed(
            PushRegistration(
                provider = PushProvider.UnifiedPush,
                token = endpoint.url,
                environment = null,
                keys = keys,
                distributor = distributor,
                temporary = endpoint.temporary,
                registeredMs = System.currentTimeMillis(),
            ),
        )
    }

    override fun onMessage(message: UpMessage, instance: String) {
        if (!message.decrypted) {
            Log.w(TAG, "UnifiedPush message not decrypted; dropped")
            return
        }
        val json = try {
            JSONObject(message.content.toString(Charsets.UTF_8))
        } catch (e: JSONException) {
            Log.w(TAG, "UnifiedPush message is not a JSON object; dropped", e)
            return
        }
        val map = json.keys().asSequence().associateWith { json.optString(it) }
        PushCenter.deliver(this, PushProvider.UnifiedPush, map)
    }

    override fun onRegistrationFailed(reason: FailedReason, instance: String) {
        PushCenter.init(this)
        val error = when (reason) {
            FailedReason.ACTION_REQUIRED -> PushError.ActionRequired
            FailedReason.VAPID_REQUIRED -> PushError.NotConfigured("vapid_key")
            FailedReason.NETWORK, FailedReason.INTERNAL_ERROR ->
                PushError.Platform(PlatformError(0L, "UnifiedPush registration failed: $reason"))
        }
        PushCenter.failed(PushProvider.UnifiedPush, error)
    }

    override fun onUnregistered(instance: String) {
        PushCenter.init(this)
        PushCenter.removed(PushProvider.UnifiedPush)
    }

    private companion object {
        const val TAG = "istmo.notifications.push"
    }
}
