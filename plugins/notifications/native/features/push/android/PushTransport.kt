package dev.istmo.plugins.notifications.push

import android.content.Context

/**
 * One push provider. Each lives in its own feature directory
 * (`push-fcm`, `push-unifiedpush`) and is found by name, so the base
 * backend compiles without either library.
 *
 * Implementations are `@Keep` objects: R8 must keep the name looked up
 * here.
 */
internal interface PushTransport {
    val provider: PushProvider

    fun availability(context: Context): PushAvailability

    suspend fun register(context: Context, request: PushRequest): PushRegistration

    suspend fun unregister(context: Context)

    /** UnifiedPush: the distributor apps installed. */
    fun distributors(context: Context): List<String> = emptyList()
}

internal object PushTransports {
    /**
     * Default order: UnifiedPush first (a user with a distributor chose
     * it; no Google services needed), then FCM.
     */
    private val names = listOf(
        PushProvider.UnifiedPush to "dev.istmo.plugins.notifications.push.UnifiedPushTransport",
        PushProvider.Fcm to "dev.istmo.plugins.notifications.push.FcmTransport",
    )

    /** Every provider Android has, with its transport when compiled in. */
    val known: List<Pair<PushProvider, PushTransport?>> by lazy {
        names.map { (provider, name) -> provider to load(name) }
    }

    private fun load(name: String): PushTransport? = try {
        Class.forName(name).getField("INSTANCE").get(null) as? PushTransport
    } catch (_: ReflectiveOperationException) {
        null
    }

    fun of(provider: PushProvider): PushTransport? = known.firstOrNull { it.first == provider }?.second
}
