package dev.istmo.plugins.vpn.tunnel

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build

/**
 * The ongoing notification of [IstmoVpnService]: what `set_notification`
 * of `istmo.vpn` and `istmo.vpn.tunnel` hand over, kept in the app's
 * private storage so a tunnel the system starts without the app shows it
 * too, and built into a platform [Notification].
 *
 * Both contracts generate their own `ForegroundNotification` class, so the
 * backends convert to this one.
 */
data class IstmoVpnNotification(
    val channelName: String,
    val title: String,
    val text: String,
    val bigText: String?,
    val subText: String?,
    val publicText: String?,
    val sinceMs: Long?,
    val smallIcon: String?,
    val openUri: String?,
    val stopAction: String?,
) {
    companion object {
        private const val PREFERENCES = "dev.istmo.plugins.vpn.notification"
        private const val CHANNEL_ID = "istmo.vpn.tunnel"
        private const val CONTENT_REQUEST = 0x1571
        private const val STOP_REQUEST = 0x1572

        private val lock = Any()

        @Volatile
        private var cached: IstmoVpnNotification? = null

        @Volatile
        private var loaded = false

        /** The notification set last, `null` when none is set. */
        fun load(context: Context): IstmoVpnNotification? {
            if (loaded) return cached
            synchronized(lock) {
                if (!loaded) {
                    cached = read(context)
                    loaded = true
                }
                return cached
            }
        }

        /** Keep [notification] for this and later starts; `false` when it equals the kept one. */
        fun save(context: Context, notification: IstmoVpnNotification?): Boolean {
            synchronized(lock) {
                if (loaded && cached == notification) return false
                cached = notification
                loaded = true
                val editor = context.getSharedPreferences(PREFERENCES, Context.MODE_PRIVATE).edit().clear()
                if (notification != null) {
                    editor
                        .putString("channel_name", notification.channelName)
                        .putString("title", notification.title)
                        .putString("text", notification.text)
                        .putString("big_text", notification.bigText)
                        .putString("sub_text", notification.subText)
                        .putString("public_text", notification.publicText)
                        .putString("since_ms", notification.sinceMs?.toString())
                        .putString("small_icon", notification.smallIcon)
                        .putString("open_uri", notification.openUri)
                        .putString("stop_action", notification.stopAction)
                }
                editor.apply()
                return true
            }
        }

        private fun read(context: Context): IstmoVpnNotification? {
            val prefs = context.getSharedPreferences(PREFERENCES, Context.MODE_PRIVATE)
            val channelName = prefs.getString("channel_name", null) ?: return null
            return IstmoVpnNotification(
                channelName = channelName,
                title = prefs.getString("title", null) ?: "",
                text = prefs.getString("text", null) ?: "",
                bigText = prefs.getString("big_text", null),
                subText = prefs.getString("sub_text", null),
                publicText = prefs.getString("public_text", null),
                sinceMs = prefs.getString("since_ms", null)?.toLongOrNull(),
                smallIcon = prefs.getString("small_icon", null),
                openUri = prefs.getString("open_uri", null),
                stopAction = prefs.getString("stop_action", null),
            )
        }
    }

    /** The platform notification, on a low-importance channel created (or renamed) here. */
    fun build(context: Context, stopIntent: Intent): Notification {
        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val manager = context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
            // Creating an existing channel only updates its name.
            val channel = NotificationChannel(CHANNEL_ID, channelName, NotificationManager.IMPORTANCE_LOW)
            channel.setShowBadge(false)
            manager.createNotificationChannel(channel)
            Notification.Builder(context, CHANNEL_ID)
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(context).setPriority(Notification.PRIORITY_LOW)
        }
        val icon = icon(context)
        builder
            .setSmallIcon(icon)
            .setContentTitle(title)
            .setContentText(text)
            .setStyle(Notification.BigTextStyle().bigText(bigText ?: text))
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setCategory(Notification.CATEGORY_SERVICE)
            .setVisibility(Notification.VISIBILITY_PRIVATE)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) builder.setColorized(false)
        subText?.let { builder.setSubText(it) }
        if (sinceMs != null) {
            builder.setWhen(sinceMs).setShowWhen(true)
        } else {
            builder.setShowWhen(false)
        }
        if (publicText != null) {
            val public = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                Notification.Builder(context, CHANNEL_ID)
            } else {
                @Suppress("DEPRECATION")
                Notification.Builder(context)
            }
            builder.setPublicVersion(
                public.setSmallIcon(icon).setContentTitle(publicText).setShowWhen(false).build(),
            )
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            // Android 12+ otherwise delays a foreground service's notification up to 10 s.
            builder.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        }
        contentIntent(context)?.let { builder.setContentIntent(it) }
        stopAction?.let { label ->
            val stop = PendingIntent.getService(context, STOP_REQUEST, stopIntent, immutable())
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
                builder.addAction(Notification.Action.Builder(null, label, stop).build())
            } else {
                @Suppress("DEPRECATION")
                builder.addAction(0, label, stop)
            }
        }
        return builder.build()
    }

    /** [smallIcon] as a drawable or mipmap of the app, else the launcher icon. */
    private fun icon(context: Context): Int {
        val name = smallIcon
        if (name != null) {
            for (type in arrayOf("drawable", "mipmap")) {
                val id = context.resources.getIdentifier(name, type, context.packageName)
                if (id != 0) return id
            }
        }
        val launcher = context.applicationInfo.icon
        return if (launcher != 0) launcher else android.R.drawable.sym_def_app_icon
    }

    /** [openUri] in this app, or its launcher activity. */
    private fun contentIntent(context: Context): PendingIntent? {
        val pm = context.packageManager
        val view = openUri?.let { uri ->
            Intent(Intent.ACTION_VIEW, Uri.parse(uri))
                .setPackage(context.packageName)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
                .takeIf { it.resolveActivity(pm) != null }
        }
        val intent = view ?: pm.getLaunchIntentForPackage(context.packageName) ?: return null
        return PendingIntent.getActivity(context, CONTENT_REQUEST, intent, immutable() or PendingIntent.FLAG_UPDATE_CURRENT)
    }

    private fun immutable(): Int =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) PendingIntent.FLAG_IMMUTABLE else 0
}
