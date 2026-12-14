@file:Suppress("UNUSED_PARAMETER", "unused")

package androidx.core.app

class NotificationCompat {
    class Builder(context: android.content.Context, channelId: String) {
        fun setContentTitle(title: CharSequence?): Builder = this
        fun setContentText(text: CharSequence?): Builder = this
        fun setSmallIcon(icon: Int): Builder = this
        fun setOngoing(ongoing: Boolean): Builder = this
        fun build(): android.app.Notification = android.app.Notification()
    }
}
