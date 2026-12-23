package dev.istmo.plugins.notifications

import android.content.Context
import android.util.Log
import dev.istmo.runtime.BackendException

/**
 * Shows the alert of a pushed message as an ordinary notification of
 * the plugin, through [NotificationCenter]: the app's channels, the
 * lock-screen visibility, the group, the tap trampoline and the
 * responses lane all apply. Runs without Rust (the messaging service
 * may have started the process).
 *
 * In this package so it builds the notifications contract's types; the
 * push contract (`.push`) carries its own copies of them.
 */
internal object PushDisplay {
    private const val TAG = "istmo.notifications.push"

    /** The fields of one alert, already read from the payload. */
    class Alert(
        val id: String,
        val title: String,
        val subtitle: String?,
        val body: String?,
        val channel: String?,
        val group: String?,
        val url: String?,
        val userData: String?,
        /** `public`, `private` or `secret`. */
        val visibility: String,
        val silent: Boolean,
    )

    /** Whether the notification was posted. An unknown channel falls back to `default`. */
    fun show(context: Context, alert: Alert): Boolean {
        NotificationCenter.init(context)
        val notification = notification(alert)
        return try {
            NotificationCenter.show(notification)
        } catch (e: BackendException) {
            val unknownChannel = e.error is NotificationError.UnknownChannel
            if (unknownChannel && notification.channel != null) {
                try {
                    NotificationCenter.show(notification.copy(channel = null))
                } catch (again: BackendException) {
                    Log.w(TAG, "pushed notification not shown: ${again.error}")
                    false
                }
            } else {
                Log.w(TAG, "pushed notification not shown: ${e.error}")
                false
            }
        }
    }

    private fun notification(a: Alert) = Notification(
        id = NotificationId(a.id),
        channel = a.channel?.let(::ChannelId),
        title = a.title,
        subtitle = a.subtitle,
        body = a.body,
        style = Style.Plain,
        icon = null,
        actions = emptyList(),
        url = a.url,
        userData = a.userData,
        group = a.group?.let { Group(GroupId(it), null, null) },
        category = null,
        interruption = null,
        sound = if (a.silent) Sound.Silent else null,
        progress = null,
        ongoing = false,
        live = false,
        statusText = null,
        timeoutMs = null,
        timestampMs = System.currentTimeMillis(),
        chronometer = null,
        count = null,
        lockScreen = when (a.visibility) {
            "public" -> LockScreen.Public
            "secret" -> LockScreen.Hidden
            else -> LockScreen.HideContent
        },
        hideInForeground = false,
        missed = MissedPolicy.Drop,
        android = null,
        apple = null,
        linuxHints = emptyList(),
    )
}
