package dev.istmo.plugins.vpn.tunnel

import android.app.KeyguardManager
import android.app.admin.DevicePolicyManager
import android.content.Context
import android.os.Build

/** What `Tunnel.device_security` reads, without any permission or UI. */
internal object IstmoDeviceSecurity {

    fun read(context: Context): DeviceSecurity = DeviceSecurity(
        secureLock = secureLock(context),
        storageEncrypted = storageEncrypted(context),
        osVersion = Build.VERSION.RELEASE.takeIf { it.isNotBlank() },
        securityPatch = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            Build.VERSION.SECURITY_PATCH.takeIf { it.isNotBlank() }
        } else {
            null
        },
    )

    /** A PIN, pattern or password protects the device (API 23+). */
    private fun secureLock(context: Context): Boolean? {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.M) return null
        val keyguard = context.getSystemService(Context.KEYGUARD_SERVICE) as? KeyguardManager ?: return null
        return keyguard.isDeviceSecure
    }

    /**
     * Storage encrypted with keys the person's credential protects:
     * file-based (`ACTIVE_PER_USER`) or full-disk (`ACTIVE`) encryption.
     * `ACTIVE_DEFAULT_KEY` is encrypted with a key no credential protects
     * and counts as not encrypted.
     */
    private fun storageEncrypted(context: Context): Boolean? {
        // By name: `getSystemService(Class)` needs API 23.
        val policy = context.getSystemService(Context.DEVICE_POLICY_SERVICE) as? DevicePolicyManager ?: return null
        return when (policy.storageEncryptionStatus) {
            DevicePolicyManager.ENCRYPTION_STATUS_ACTIVE,
            DevicePolicyManager.ENCRYPTION_STATUS_ACTIVE_PER_USER -> true
            DevicePolicyManager.ENCRYPTION_STATUS_ACTIVE_DEFAULT_KEY,
            DevicePolicyManager.ENCRYPTION_STATUS_INACTIVE,
            DevicePolicyManager.ENCRYPTION_STATUS_UNSUPPORTED -> false
            else -> null
        }
    }
}
