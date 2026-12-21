// What `IstmoDeviceSecurity` reads.
@file:Suppress("unused")

package android.app

open class KeyguardManager {
    open val isDeviceSecure: Boolean get() = false
}
