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
    open fun getSystemService(name: String): Any? = null
    open fun <T> getSystemService(serviceClass: Class<T>): T = serviceClass.getDeclaredConstructor().newInstance()
    open fun checkSelfPermission(permission: String): Int = -1
    open fun getSharedPreferences(name: String, mode: Int): SharedPreferences = SharedPreferences()
    open fun startService(service: Intent): ComponentName? = null
    open fun startForegroundService(service: Intent): ComponentName? = null
    open fun stopService(service: Intent): Boolean = false
    open fun startActivity(intent: Intent) {}

    companion object {
        const val MODE_PRIVATE: Int = 0
        const val DISPLAY_SERVICE: String = "display"
        const val WINDOW_SERVICE: String = "window"
        const val MEDIA_PROJECTION_SERVICE: String = "media_projection"
        const val NOTIFICATION_SERVICE: String = "notification"
        const val CONNECTIVITY_SERVICE: String = "connectivity"
        const val VPN_MANAGEMENT_SERVICE: String = "vpn_management"
        const val CLIPBOARD_SERVICE: String = "clipboard"
    }
}

data class ComponentName(val packageName: String, val className: String)

open class Intent() {
    private var intentAction: String? = null

    constructor(context: Context, cls: Class<*>) : this()

    constructor(action: String?) : this() {
        intentAction = action
    }

    fun addFlags(flags: Int): Intent = this
    fun putExtra(name: String, value: ByteArray?): Intent = this
    fun getByteArrayExtra(name: String): ByteArray? = null
    fun getIntExtra(name: String, defaultValue: Int): Int = defaultValue

    val categories: Set<String>? get() = null

    val action: String? get() = intentAction

    fun setAction(action: String?): Intent {
        intentAction = action
        return this
    }

    fun setComponent(component: ComponentName?): Intent = this

    companion object {
        const val FLAG_ACTIVITY_NEW_TASK: Int = 268435456
    }
}

open class SharedPreferences {
    open fun getBoolean(key: String, defValue: Boolean): Boolean = defValue
    open fun getString(key: String, defValue: String?): String? = defValue
    open fun edit(): Editor = Editor()

    open class Editor {
        open fun putBoolean(key: String, value: Boolean): Editor = this
        open fun putString(key: String, value: String?): Editor = this
        open fun apply() {}
    }
}
