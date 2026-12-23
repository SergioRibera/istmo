package dev.istmo.plugins.notifications.push

import android.content.Context
import dev.istmo.runtime.BackendException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.withContext

/**
 * Android backend of `istmo.notifications.push`.
 *
 * Providers come from the cargo features the app enables:
 * `push-unifiedpush` (a distributor app such as ntfy; no Google
 * services) and `push-fcm` (Firebase Cloud Messaging). With both,
 * `register` tries them in the request's order (default UnifiedPush
 * first) and returns the first registration; the stored one is the
 * provider in use. Without a distributor, UnifiedPush reports
 * `NoDistributor` and nothing arrives while the app is closed.
 *
 * Context-bound: built once per process with the application context.
 * The notification permission is the notifications plugin's prompt.
 */
class PushNotificationsBackendImpl(context: Context) : PushNotificationsBackend {
    private val app: Context = PushCenter.init(context)

    init {
        PushCenter.attach()
    }

    override suspend fun capabilities(): PushCapabilities = withContext(Dispatchers.IO) {
        PushCapabilities(
            backend = "android",
            providers = PushTransports.known.map { (provider, transport) ->
                PushProviderStatus(provider, transport?.availability(app) ?: PushAvailability.NotCompiled)
            },
            backgroundDelivery = PushTransports.known.any { it.second != null },
            distributors = PushTransports.known.flatMap { it.second?.distributors(app) ?: emptyList() },
        )
    }

    override suspend fun register(request: PushRequest): PushRegistration = withContext(Dispatchers.IO) {
        val order = request.providers.ifEmpty { PushTransports.known.map { it.first } }
        val candidates = order.mapNotNull(PushTransports::of)
        if (candidates.isEmpty()) PushCenter.error(PushError.Unavailable(PushUnavailable.NoProviderCompiled))
        var failure: BackendException? = null
        for (transport in candidates) {
            when (transport.availability(app)) {
                PushAvailability.Available -> try {
                    return@withContext transport.register(app, request)
                } catch (e: BackendException) {
                    failure = e
                }
                PushAvailability.ServicesMissing ->
                    failure = failure ?: BackendException(PushError.Unavailable(PushUnavailable.ServicesMissing))
                PushAvailability.NoDistributor ->
                    failure = failure ?: BackendException(PushError.Unavailable(PushUnavailable.NoDistributor))
                PushAvailability.NotConfigured ->
                    failure = failure ?: BackendException(PushError.NotConfigured("${PushCenter.nameOf(transport.provider)} configuration"))
                else -> {}
            }
        }
        throw failure ?: BackendException(PushError.Unavailable(PushUnavailable.NoProviderCompiled))
    }

    override suspend fun registration(): PushRegistration? = withContext(Dispatchers.IO) { PushCenter.current() }

    override suspend fun unregister() = withContext(Dispatchers.IO) {
        val current = PushCenter.current() ?: return@withContext
        PushTransports.of(current.provider)?.unregister(app)
        PushCenter.clear()
    }

    override fun registrations(): Flow<PushRegistrationEvent> = PushCenter.registrations()

    override fun messages(): Flow<PushMessage> = PushCenter.messages()
}
