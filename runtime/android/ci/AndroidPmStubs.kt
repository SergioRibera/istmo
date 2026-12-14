@file:Suppress("UNUSED_PARAMETER", "unused")

package android.content.pm

open class PackageManager {
    open fun getPackageUid(packageName: String, flags: Int): Int = 0
    open fun checkPermission(permName: String, packageName: String): Int = -1
    open fun getPackageInfo(packageName: String, flags: Int): PackageInfo = PackageInfo()

    class NameNotFoundException : Exception()

    companion object {
        const val PERMISSION_GRANTED: Int = 0
        const val GET_SERVICES: Int = 4
        const val GET_META_DATA: Int = 128
    }
}

open class ApplicationInfo {
    @JvmField var icon: Int = 0
    open fun loadLabel(pm: PackageManager): CharSequence = ""
}

open class PackageInfo {
    @JvmField var services: Array<ServiceInfo>? = null
}

open class ServiceInfo {
    @JvmField var name: String = ""
    @JvmField var metaData: android.os.Bundle? = null
    @JvmField var foregroundServiceType: Int = 0

    companion object {
        const val FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION: Int = 32
    }
}
