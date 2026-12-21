package dev.istmo.plugins.vpn.tunnel

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import dev.istmo.plugins.vpn.IstmoVpnFiles
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.util.Properties

/**
 * The ongoing notification of [IstmoVpnService]: what `set_notification`
 * of `istmo.vpn` and `istmo.vpn.tunnel` hand over, kept in a file of the
 * app ([IstmoVpnFiles]) so a tunnel the system starts without the app,
 * or in a process of its own, shows it too, and built into a platform
 * [Notification].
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
        private const val FILE = "notification.properties"
        private const val CHANNEL_ID = "istmo.vpn.tunnel"
        private const val CONTENT_REQUEST = 0x1571
        private const val STOP_REQUEST = 0x1572

        private val lock = Any()

        /**
         * The notification set last, `null` when none is set. Read from
         * disk every time: the app and the tunnel may be two processes,
         * and either may have set it since.
         */
        fun load(context: Context): IstmoVpnNotification? {
            val bytes = IstmoVpnFiles.read(context, FILE) ?: return null
            val properties = Properties()
            try {
                properties.load(ByteArrayInputStream(bytes))
            } catch (e: IOException) {
                return null
            } catch (e: IllegalArgumentException) {
                return null
            }
            val channelName = properties.getProperty("channel_name") ?: return null
            return IstmoVpnNotification(
                channelName = channelName,
                title = properties.getProperty("title") ?: "",
                text = properties.getProperty("text") ?: "",
                bigText = properties.getProperty("big_text"),
                subText = properties.getProperty("sub_text"),
                publicText = properties.getProperty("public_text"),
                sinceMs = properties.getProperty("since_ms")?.toLongOrNull(),
                smallIcon = properties.getProperty("small_icon"),
                openUri = properties.getProperty("open_uri"),
                stopAction = properties.getProperty("stop_action"),
            )
        }

        /** Keep [notification] for this and later starts; `false` when it equals the kept one. */
        fun save(context: Context, notification: IstmoVpnNotification?): Boolean {
            synchronized(lock) {
                if (load(context) == notification) return false
                if (notification == null) {
                    IstmoVpnFiles.write(context, FILE, null)
                    return true
                }
                val properties = Properties()
                fun put(key: String, value: String?) {
                    if (value != null) properties.setProperty(key, value)
                }
                put("channel_name", notification.channelName)
                put("title", notification.title)
                put("text", notification.text)
                put("big_text", notification.bigText)
                put("sub_text", notification.subText)
                put("public_text", notification.publicText)
                put("since_ms", notification.sinceMs?.toString())
                put("small_icon", notification.smallIcon)
                put("open_uri", notification.openUri)
                put("stop_action", notification.stopAction)
                val out = ByteArrayOutputStream()
                properties.store(out, null)
                IstmoVpnFiles.write(context, FILE, out.toByteArray())
                return true
            }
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
