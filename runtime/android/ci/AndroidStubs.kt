// Minimal stand-ins for the Android / AndroidX surface the generated
// services and workers, and the plugin backends checked by
// `scripts/check-plugin-native.sh`, use, so they compile on a plain JVM.
@file:Suppress("UNUSED_PARAMETER", "unused")

package android.content

open class Context {
    open val applicationContext: Context get() = this
    open val packageName: String get() = ""
    open val packageManager: android.content.pm.PackageManager get() = android.content.pm.PackageManager()
    open val applicationInfo: android.content.pm.ApplicationInfo get() = android.content.pm.ApplicationInfo()
    open val resources: android.content.res.Resources get() = android.content.res.Resources()
    open val contentResolver: ContentResolver get() = ContentResolver()
    open fun getSystemService(name: String): Any? = null
    open fun <T> getSystemService(serviceClass: Class<T>): T = serviceClass.getDeclaredConstructor().newInstance()
    open fun checkSelfPermission(permission: String): Int = -1
    open fun getString(resId: Int): String = ""
    open fun getSharedPreferences(name: String, mode: Int): SharedPreferences = SharedPreferences()
    open fun startService(service: Intent): ComponentName? = null
    open fun startForegroundService(service: Intent): ComponentName? = null
    open fun stopService(service: Intent): Boolean = false
    open fun startActivity(intent: Intent) {}
    open val noBackupFilesDir: java.io.File get() = java.io.File("")
    open fun bindService(service: Intent, conn: ServiceConnection, flags: Int): Boolean = false
    open fun bindService(service: Intent, flags: Int, executor: java.util.concurrent.Executor, conn: ServiceConnection): Boolean =
        false
    open fun unbindService(conn: ServiceConnection) {}

    companion object {
        const val MODE_PRIVATE: Int = 0
        const val DISPLAY_SERVICE: String = "display"
        const val WINDOW_SERVICE: String = "window"
        const val MEDIA_PROJECTION_SERVICE: String = "media_projection"
        const val NOTIFICATION_SERVICE: String = "notification"
        const val CONNECTIVITY_SERVICE: String = "connectivity"
        const val VPN_MANAGEMENT_SERVICE: String = "vpn_management"
        const val CLIPBOARD_SERVICE: String = "clipboard"
        const val VIBRATOR_SERVICE: String = "vibrator"
        const val VIBRATOR_MANAGER_SERVICE: String = "vibrator_manager"
        const val ACTIVITY_SERVICE: String = "activity"
        const val POWER_SERVICE: String = "power"
        const val KEYGUARD_SERVICE: String = "keyguard"
        const val DEVICE_POLICY_SERVICE: String = "device_policy"
    }
}

open class ContentResolver

interface ServiceConnection {
    fun onServiceConnected(name: ComponentName?, service: android.os.IBinder?)
    fun onServiceDisconnected(name: ComponentName?)
    fun onBindingDied(name: ComponentName?) {}
    fun onNullBinding(name: ComponentName?) {}
}

class ActivityNotFoundException(message: String? = null) : RuntimeException(message)

data class ComponentName(val packageName: String, val className: String)

open class Intent() {
    private var intentAction: String? = null

    constructor(context: Context, cls: Class<*>) : this()

    constructor(action: String?) : this() {
        intentAction = action
    }

    constructor(action: String?, uri: android.net.Uri?) : this() {
        intentAction = action
    }

    fun addFlags(flags: Int): Intent = this
    fun addCategory(category: String): Intent = this
    fun putExtra(name: String, value: ByteArray?): Intent = this
    fun putExtra(name: String, value: String?): Intent = this
    fun putExtra(name: String, value: Boolean): Intent = this
    fun getByteArrayExtra(name: String): ByteArray? = null
    fun getIntExtra(name: String, defaultValue: Int): Int = defaultValue

    val categories: Set<String>? get() = null

    val action: String? get() = intentAction

    fun setAction(action: String?): Intent {
        intentAction = action
        return this
    }

    fun setComponent(component: ComponentName?): Intent = this
    fun setPackage(packageName: String?): Intent = this
    fun resolveActivity(pm: android.content.pm.PackageManager): ComponentName? = null

    companion object {
        const val FLAG_ACTIVITY_NEW_TASK: Int = 268435456
        const val FLAG_ACTIVITY_SINGLE_TOP: Int = 536870912
        const val ACTION_VIEW: String = "android.intent.action.VIEW"
        const val CATEGORY_BROWSABLE: String = "android.intent.category.BROWSABLE"
    }
}

open class SharedPreferences {
    open fun getBoolean(key: String, defValue: Boolean): Boolean = defValue
    open fun getString(key: String, defValue: String?): String? = defValue
    open fun edit(): Editor = Editor()

    open class Editor {
        open fun putBoolean(key: String, value: Boolean): Editor = this
        open fun putString(key: String, value: String?): Editor = this
        open fun clear(): Editor = this
        open fun apply() {}
    }
}
