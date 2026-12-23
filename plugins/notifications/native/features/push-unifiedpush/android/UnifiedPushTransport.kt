package dev.istmo.plugins.notifications.push

import android.content.Context
import android.os.Handler
import android.os.Looper
import androidx.annotation.Keep
import dev.istmo.runtime.IstmoHost
import kotlin.coroutines.resume
import kotlinx.coroutines.suspendCancellableCoroutine
import org.unifiedpush.android.connector.UnifiedPush

/**
 * UnifiedPush through a distributor app (ntfy, NextPush, Sunup, ...): no
 * Google services needed. The connector generates the RFC 8291 keys,
 * reports them with the endpoint and decrypts messages itself.
 */
@Keep
internal object UnifiedPushTransport : PushTransport {
    private const val INSTANCE = "default"

    override val provider: PushProvider = PushProvider.UnifiedPush

    override fun availability(context: Context): PushAvailability =
        if (UnifiedPush.getDistributors(context).isEmpty()) PushAvailability.NoDistributor else PushAvailability.Available

    override suspend fun register(context: Context, request: PushRequest): PushRegistration {
        val distributors = UnifiedPush.getDistributors(context)
        if (distributors.isEmpty()) PushCenter.error(PushError.Unavailable(PushUnavailable.NoDistributor))
        if (UnifiedPush.getAckDistributor(context) == null) chooseDistributor(context, distributors, request.pickDistributor)
        return PushCenter.awaitRegistration(PushProvider.UnifiedPush) {
            try {
                UnifiedPush.register(context, INSTANCE, null, request.vapidKey)
            } catch (_: UnifiedPush.VapidNotValidException) {
                PushCenter.error(
                    PushError.Invalid(InvalidField("vapid_key", Problem.BadCharset)),
                )
            }
        }
    }

    override fun distributors(context: Context): List<String> = UnifiedPush.getDistributors(context)

    override suspend fun unregister(context: Context) {
        UnifiedPush.unregister(context, INSTANCE)
    }

    /**
     * The saved distributor, the system default, or (when asked and an
     * activity is showing) the user's pick; without an activity, the only
     * or first installed one.
     */
    private suspend fun chooseDistributor(context: Context, distributors: List<String>, pick: Boolean) {
        val activity = IstmoHost.currentActivity()
        if (activity != null) {
            val chosen = suspendCancellableCoroutine { cont ->
                Handler(Looper.getMainLooper()).post {
                    val done: (Boolean) -> Unit = { ok -> if (cont.isActive) cont.resume(ok) }
                    if (pick) {
                        UnifiedPush.tryPickDistributor(activity, done)
                    } else {
                        UnifiedPush.tryUseCurrentOrDefaultDistributor(activity, done)
                    }
                }
            }
            if (chosen) return
        }
        UnifiedPush.saveDistributor(context, distributors.first())
    }
}
