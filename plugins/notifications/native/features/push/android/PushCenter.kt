package dev.istmo.plugins.notifications.push

import android.content.Context
import android.util.Log
import dev.istmo.plugins.notifications.PushDisplay
import dev.istmo.runtime.BackendException
import java.io.File
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.channels.SendChannel
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.withTimeout
import org.json.JSONObject

/**
 * Process-wide push state, shared by [PushNotificationsBackendImpl] and
 * the providers' services (which run without a backend when a message
 * started the process):
 *
 * - The registration, in `SharedPreferences` (`<package>.istmo.push`),
 *   so a rotation while the app was closed is reported at the next start.
 * - Registration events: subscribers of `registrations()`, with a
 *   backlog of 16 until the first one.
 * - Messages: shown through [PushDisplay] when they carry a title, then
 *   handed to the subscribers of `messages()`. Without a backend in the
 *   process (closed app) they go to an inbox file (`noBackupFilesDir`,
 *   the last 32), replayed with `whileClosed` to the first subscriber;
 *   with a backend and no subscriber, to an in-memory backlog of 32.
 */
internal object PushCenter {
    private const val TAG = "istmo.notifications.push"
    private const val EVENT_BACKLOG = 16
    private const val MESSAGE_BACKLOG = 32
    private const val REGISTER_TIMEOUT_MS = 30_000L

    private val lock = Any()
    @Volatile private var appContext: Context? = null
    @Volatile private var attached = false
    private val eventSubscribers = ArrayList<SendChannel<PushRegistrationEvent>>()
    private val eventBacklog = ArrayDeque<PushRegistrationEvent>()
    private val messageSubscribers = ArrayList<SendChannel<PushMessage>>()
    private val messageBacklog = ArrayDeque<PushMessage>()
    private val waiting = HashMap<String, CompletableDeferred<PushRegistration>>()

    fun init(context: Context): Context {
        appContext?.let { return it }
        synchronized(lock) {
            appContext?.let { return it }
            val app = context.applicationContext ?: context
            appContext = app
            return app
        }
    }

    /** A backend lives in this process: messages reach the runtime. */
    fun attach() {
        attached = true
    }

    private val context: Context get() = appContext ?: throw IllegalStateException("PushCenter.init not called")

    fun error(e: PushError): Nothing = throw BackendException(e)

    fun platform(message: String): Nothing = error(PushError.Platform(PlatformError(0L, message)))

    // ---- Registration --------------------------------------------------

    private val prefs get() = context.getSharedPreferences("${context.packageName}.istmo.push", Context.MODE_PRIVATE)

    fun current(): PushRegistration? {
        val p = prefs
        val provider = providerOf(p.getString("provider", null) ?: return null) ?: return null
        val token = p.getString("token", null) ?: return null
        val p256dh = p.getString("p256dh", null)
        val auth = p.getString("auth", null)
        return PushRegistration(
            provider = provider,
            token = token,
            environment = null,
            keys = if (p256dh != null && auth != null) PushKeys(p256dh, auth) else null,
            distributor = p.getString("distributor", null),
            temporary = p.getBoolean("temporary", false),
            registeredMs = p.getLong("registered_ms", 0L),
        )
    }

    /** Stores [registration] and reports it when it differs from the stored one. Returns it. */
    fun changed(registration: PushRegistration): PushRegistration {
        val previous = current()
        prefs.edit()
            .putString("provider", nameOf(registration.provider))
            .putString("token", registration.token)
            .putString("p256dh", registration.keys?.p256dh)
            .putString("auth", registration.keys?.auth)
            .putString("distributor", registration.distributor)
            .putBoolean("temporary", registration.temporary)
            .putLong("registered_ms", registration.registeredMs)
            .apply()
        val same = previous != null && previous.provider == registration.provider &&
            previous.token == registration.token && previous.keys == registration.keys
        if (!same) emit(PushRegistrationEvent.Changed(registration))
        val waiter = synchronized(lock) { waiting.remove(nameOf(registration.provider)) }
        waiter?.complete(registration)
        return registration
    }

    /** The provider dropped its registration. */
    fun removed(provider: PushProvider) {
        if (current()?.provider == provider) clear()
        emit(PushRegistrationEvent.Removed(provider))
        val waiter = synchronized(lock) { waiting.remove(nameOf(provider)) }
        waiter?.completeExceptionally(BackendException(PushError.Platform(PlatformError(0L, "registration removed"))))
    }

    /** A registration attempt failed. */
    fun failed(provider: PushProvider, error: PushError) {
        emit(PushRegistrationEvent.Failed(PushFailure(provider, error)))
        val waiter = synchronized(lock) { waiting.remove(nameOf(provider)) }
        waiter?.completeExceptionally(BackendException(error))
    }

    fun clear() {
        prefs.edit().clear().apply()
    }

    /** Runs [start], then waits for the provider's service to report the registration. */
    suspend fun awaitRegistration(provider: PushProvider, start: () -> Unit): PushRegistration {
        val waiter = CompletableDeferred<PushRegistration>()
        synchronized(lock) { waiting.put(nameOf(provider), waiter)?.cancel() }
        start()
        return try {
            withTimeout(REGISTER_TIMEOUT_MS) { waiter.await() }
        } catch (_: TimeoutCancellationException) {
            synchronized(lock) { if (waiting[nameOf(provider)] === waiter) waiting.remove(nameOf(provider)) }
            platform("no answer from the push provider")
        }
    }

    private fun emit(event: PushRegistrationEvent) {
        synchronized(eventSubscribers) {
            if (eventSubscribers.isEmpty()) {
                if (eventBacklog.size == EVENT_BACKLOG) eventBacklog.removeFirst()
                eventBacklog.addLast(event)
            } else {
                eventSubscribers.removeAll { it.trySend(event).isClosed }
            }
        }
    }

    fun registrations(): Flow<PushRegistrationEvent> = callbackFlow {
        synchronized(eventSubscribers) {
            while (eventBacklog.isNotEmpty()) trySend(eventBacklog.removeFirst())
            eventSubscribers.add(channel)
        }
        awaitClose { synchronized(eventSubscribers) { eventSubscribers.remove(channel) } }
    }

    // ---- Messages ------------------------------------------------------

    /** A message from [provider]: shows its alert, then hands it on. */
    fun deliver(context: Context, provider: PushProvider, map: Map<String, String>) {
        init(context)
        val parsed = ParsedPush.parse(map)
        val now = System.currentTimeMillis()
        val shown = parsed.alert?.let { alert ->
            PushDisplay.show(
                context,
                PushDisplay.Alert(
                    id = parsed.notificationId ?: "push-$now",
                    title = alert.title,
                    subtitle = alert.subtitle,
                    body = alert.body,
                    channel = alert.channel?.takeIf(ParsedPush::isId),
                    group = alert.group?.takeIf(ParsedPush::isId),
                    url = alert.url,
                    userData = parsed.userData,
                    visibility = when (alert.visibility) {
                        PushVisibility.Public -> "public"
                        PushVisibility.Secret -> "secret"
                        PushVisibility.Private -> "private"
                    },
                    silent = alert.silent,
                ),
            )
        } ?: false
        if (!attached) {
            keep(provider, map, shown, now)
            return
        }
        val message = parsed.message(provider, shown, whileClosed = false, receivedMs = now)
        synchronized(messageSubscribers) {
            if (messageSubscribers.isEmpty()) {
                if (messageBacklog.size == MESSAGE_BACKLOG) messageBacklog.removeFirst()
                messageBacklog.addLast(message)
            } else {
                messageSubscribers.removeAll { it.trySend(message).isClosed }
            }
        }
    }

    fun messages(): Flow<PushMessage> = callbackFlow {
        val kept = takeKept()
        synchronized(messageSubscribers) {
            for (m in kept) trySend(m)
            while (messageBacklog.isNotEmpty()) trySend(messageBacklog.removeFirst())
            messageSubscribers.add(channel)
        }
        awaitClose { synchronized(messageSubscribers) { messageSubscribers.remove(channel) } }
    }

    private val inbox: File get() = File(File(context.noBackupFilesDir, "istmo-notifications"), "push-inbox.jsonl")

    /** Appends a message received with no backend in the process (the last [MESSAGE_BACKLOG] stay). */
    private fun keep(provider: PushProvider, map: Map<String, String>, shown: Boolean, receivedMs: Long) {
        val entry = JSONObject()
            .put("p", nameOf(provider))
            .put("s", shown)
            .put("t", receivedMs)
            .put("m", JSONObject(map as Map<*, *>))
            .toString()
        synchronized(lock) {
            try {
                val file = inbox
                file.parentFile?.mkdirs()
                val lines = if (file.exists()) file.readLines().takeLast(MESSAGE_BACKLOG - 1) else emptyList()
                file.writeText((lines + entry).joinToString("\n", postfix = "\n"))
            } catch (e: Exception) {
                Log.w(TAG, "push message not kept", e)
            }
        }
    }

    private fun takeKept(): List<PushMessage> = synchronized(lock) {
        val file = inbox
        if (!file.exists()) return emptyList()
        val lines = try {
            file.readLines()
        } catch (e: Exception) {
            Log.w(TAG, "push inbox not read", e)
            emptyList()
        }
        file.delete()
        lines.filter { it.isNotBlank() }.mapNotNull { line ->
            try {
                val json = JSONObject(line)
                val provider = providerOf(json.getString("p")) ?: return@mapNotNull null
                val m = json.getJSONObject("m")
                val map = m.keys().asSequence().associateWith { m.getString(it) }
                ParsedPush.parse(map).message(provider, json.getBoolean("s"), whileClosed = true, receivedMs = json.getLong("t"))
            } catch (e: Exception) {
                Log.w(TAG, "push inbox line skipped", e)
                null
            }
        }
    }

    fun nameOf(provider: PushProvider): String = when (provider) {
        PushProvider.Apns -> "apns"
        PushProvider.Fcm -> "fcm"
        PushProvider.UnifiedPush -> "unifiedpush"
        PushProvider.WebPush -> "webpush"
        is PushProvider.Unknown -> "unknown"
    }

    fun providerOf(name: String): PushProvider? = when (name) {
        "apns" -> PushProvider.Apns
        "fcm" -> PushProvider.Fcm
        "unifiedpush" -> PushProvider.UnifiedPush
        "webpush" -> PushProvider.WebPush
        else -> null
    }
}
