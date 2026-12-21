// What `IstmoDeviceSecurity` reads.
@file:Suppress("unused")

package android.app.admin

open class DevicePolicyManager {
    open val storageEncryptionStatus: Int get() = ENCRYPTION_STATUS_UNSUPPORTED

    companion object {
        const val ENCRYPTION_STATUS_UNSUPPORTED: Int = 0
        const val ENCRYPTION_STATUS_INACTIVE: Int = 1
        const val ENCRYPTION_STATUS_ACTIVE: Int = 3
        const val ENCRYPTION_STATUS_ACTIVE_DEFAULT_KEY: Int = 4
        const val ENCRYPTION_STATUS_ACTIVE_PER_USER: Int = 5
    }
}
