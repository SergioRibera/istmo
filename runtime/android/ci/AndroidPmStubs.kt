@file:Suppress("UNUSED_PARAMETER", "unused")

package android.content.pm

open class PackageManager {
    open fun getPackageUid(packageName: String, flags: Int): Int = 0
    open fun checkPermission(permName: String, packageName: String): Int = -1
    open fun getPackageInfo(packageName: String, flags: Int): PackageInfo = PackageInfo()
    open fun getPackageInfo(packageName: String, flags: PackageInfoFlags): PackageInfo = PackageInfo()
    open fun getLaunchIntentForPackage(packageName: String): android.content.Intent? = null
    open fun hasSystemFeature(featureName: String): Boolean = false

    class NameNotFoundException : Exception()

    class PackageInfoFlags private constructor(val value: Long) {
        companion object {
            fun of(value: Long): PackageInfoFlags = PackageInfoFlags(value)
        }
    }

    companion object {
        const val PERMISSION_GRANTED: Int = 0
        const val GET_SERVICES: Int = 4
        const val GET_META_DATA: Int = 128
        const val GET_PERMISSIONS: Int = 4096
        const val FEATURE_IPSEC_TUNNELS: String = "android.software.ipsec_tunnels"
    }
}

open class ApplicationInfo {
    @JvmField var icon: Int = 0
    open fun loadLabel(pm: PackageManager): CharSequence = ""
}

open class PackageInfo {
    @JvmField var services: Array<ServiceInfo>? = null
    @JvmField var requestedPermissions: Array<String>? = null
}

open class ServiceInfo {
    @JvmField var name: String = ""
    @JvmField var metaData: android.os.Bundle? = null
    @JvmField var foregroundServiceType: Int = 0

    companion object {
        const val FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION: Int = 32
        const val FOREGROUND_SERVICE_TYPE_SYSTEM_EXEMPTED: Int = 1024
    }
}
