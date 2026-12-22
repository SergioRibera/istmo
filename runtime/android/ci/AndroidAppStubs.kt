@file:Suppress("UNUSED_PARAMETER", "unused")

package android.app

open class Service : android.content.Context() {
    open fun onCreate() {}
    open fun onStartCommand(intent: android.content.Intent?, flags: Int, startId: Int): Int = 0
    open fun onBind(intent: android.content.Intent?): android.os.IBinder? = null
    open fun onDestroy() {}
    open fun onTaskRemoved(rootIntent: android.content.Intent?) {}
    fun startForeground(id: Int, notification: Notification) {}
    fun startForeground(id: Int, notification: Notification, foregroundServiceType: Int) {}
    fun stopForeground(notificationBehavior: Int) {}
    fun stopForeground(removeNotification: Boolean) {}
    fun stopSelf() {}
    fun stopSelf(startId: Int) {}

    companion object {
        const val START_STICKY: Int = 1
        const val START_NOT_STICKY: Int = 2
        const val STOP_FOREGROUND_REMOVE: Int = 1
        const val STOP_FOREGROUND_DETACH: Int = 2
    }
}

open class Activity : android.content.Context() {
    open val window: android.view.Window? get() = null
    open val onBackInvokedDispatcher: android.window.OnBackInvokedDispatcher
        get() = android.window.OnBackInvokedDispatcher()

    @Deprecated("API 33")
    open fun onBackPressed() {}
    val isFinishing: Boolean get() = false
    val isDestroyed: Boolean get() = false
    open fun onCreate(savedInstanceState: android.os.Bundle?) {}
    open fun finish() {}
    fun shouldShowRequestPermissionRationale(permission: String): Boolean = false

    companion object {
        const val RESULT_OK: Int = -1
    }
}

class Notification {
    class Builder(context: android.content.Context, channelId: String) {
        @Deprecated("Channels since API 26")
        constructor(context: android.content.Context) : this(context, "")

        fun setSmallIcon(icon: Int): Builder = this
        fun setContentTitle(title: CharSequence?): Builder = this
        fun setContentText(text: CharSequence?): Builder = this
        fun setSubText(text: CharSequence?): Builder = this
        fun setStyle(style: Style?): Builder = this
        fun setOngoing(ongoing: Boolean): Builder = this
        fun setOnlyAlertOnce(onlyAlertOnce: Boolean): Builder = this
        fun setCategory(category: String?): Builder = this
        fun setVisibility(visibility: Int): Builder = this
        fun setPublicVersion(notification: Notification?): Builder = this
        fun setColorized(colorize: Boolean): Builder = this
        fun setWhen(`when`: Long): Builder = this
        fun setShowWhen(show: Boolean): Builder = this
        fun setContentIntent(intent: PendingIntent?): Builder = this
        fun setForegroundServiceBehavior(behavior: Int): Builder = this

        @Deprecated("Channel importance since API 26")
        fun setPriority(pri: Int): Builder = this
        fun addAction(action: Action): Builder = this

        @Deprecated("Action.Builder since API 23")
        fun addAction(icon: Int, title: CharSequence?, intent: PendingIntent?): Builder = this
        fun build(): Notification = Notification()
    }

    abstract class Style

    class BigTextStyle : Style() {
        fun bigText(text: CharSequence?): BigTextStyle = this
    }

    class Action {
        class Builder(icon: android.graphics.drawable.Icon?, title: CharSequence?, intent: PendingIntent?) {
            fun build(): Action = Action()
        }
    }

    companion object {
        @Deprecated("Channel importance since API 26")
        const val PRIORITY_LOW: Int = -1
        const val CATEGORY_SERVICE: String = "service"
        const val VISIBILITY_PRIVATE: Int = 0
        const val FOREGROUND_SERVICE_IMMEDIATE: Int = 1
    }
}

class NotificationChannel(id: String, name: CharSequence, importance: Int) {
    fun setShowBadge(showBadge: Boolean) {}
}

open class NotificationManager {
    fun createNotificationChannel(channel: NotificationChannel) {}
    fun areNotificationsEnabled(): Boolean = true
    fun getNotificationChannel(channelId: String): NotificationChannel? = null
    fun notify(id: Int, notification: Notification) {}

    companion object {
        const val IMPORTANCE_LOW: Int = 2
    }
}

class PendingIntent {
    companion object {
        const val FLAG_IMMUTABLE: Int = 67108864
        const val FLAG_UPDATE_CURRENT: Int = 134217728

        @JvmStatic
        fun getService(context: android.content.Context, requestCode: Int, intent: android.content.Intent, flags: Int): PendingIntent =
            PendingIntent()

        @JvmStatic
        fun getActivity(context: android.content.Context, requestCode: Int, intent: android.content.Intent, flags: Int): PendingIntent =
            PendingIntent()
    }
}

open class ActivityManager {
    open val isBackgroundRestricted: Boolean get() = false

    @Deprecated("Only the caller's own services since API 26")
    open fun getRunningServices(maxNum: Int): List<RunningServiceInfo> = emptyList()

    open fun getHistoricalProcessExitReasons(packageName: String?, pid: Int, maxNum: Int): List<ApplicationExitInfo> =
        emptyList()

    open class RunningServiceInfo {
        @JvmField var service: android.content.ComponentName = android.content.ComponentName("", "")
        @JvmField var pid: Int = 0
        @JvmField var started: Boolean = false
    }
}

open class ApplicationExitInfo {
    open val timestamp: Long get() = 0L
    open val processName: String get() = ""
    open val reason: Int get() = REASON_UNKNOWN
    open val description: String? get() = null
    open val status: Int get() = 0

    companion object {
        const val REASON_UNKNOWN: Int = 0
        const val REASON_EXIT_SELF: Int = 1
        const val REASON_SIGNALED: Int = 2
        const val REASON_LOW_MEMORY: Int = 3
        const val REASON_CRASH: Int = 4
        const val REASON_CRASH_NATIVE: Int = 5
        const val REASON_ANR: Int = 6
        const val REASON_INITIALIZATION_FAILURE: Int = 7
        const val REASON_PERMISSION_CHANGE: Int = 8
        const val REASON_EXCESSIVE_RESOURCE_USAGE: Int = 9
        const val REASON_USER_REQUESTED: Int = 10
        const val REASON_USER_STOPPED: Int = 11
        const val REASON_DEPENDENCY_DIED: Int = 12
        const val REASON_OTHER: Int = 13
    }
}
