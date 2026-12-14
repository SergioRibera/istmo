package dev.istmo.plugins.vpn.dnssettings

import android.content.Context
import android.net.ConnectivityManager
import android.os.Build
import dev.istmo.runtime.BackendException

/**
 * Reference Android backend for `istmo.vpn.dns_settings`. Apps cannot set
 * the system Private DNS (`WRITE_SECURE_SETTINGS` is privileged), so the
 * configuration calls answer `Unsupported`; [private_dns] reads the
 * default network's state (API 28+ `LinkProperties`).
 */
class DnsSettingsBackendImpl(context: Context) : DnsSettingsBackend {

    private val context: Context = context.applicationContext

    override suspend fun capabilities(): DnsSettingsCapabilities = DnsSettingsCapabilities(
        encryptedDns = false,
        clientIdentity = false,
        failover = false,
        privateDns = Build.VERSION.SDK_INT >= Build.VERSION_CODES.P,
    )

    override suspend fun install(config: DnsSettingsConfig): DnsSettingsStatus = throw notWritable()

    override suspend fun status(): DnsSettingsStatus = throw notWritable()

    override suspend fun remove() = throw notWritable()

    override suspend fun private_dns(): PrivateDns {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.P) {
            throw BackendException(DnsSettingsError.Unsupported("Private DNS needs Android 9"))
        }
        val connectivity = context.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
        // No default network: nothing is resolved, so nothing goes encrypted.
        val network = connectivity.activeNetwork ?: return PrivateDns(active = false, serverName = null)
        val properties = try {
            connectivity.getLinkProperties(network)
        } catch (e: SecurityException) {
            throw BackendException(DnsSettingsError.Platform(e.message ?: "ACCESS_NETWORK_STATE is missing"))
        } ?: return PrivateDns(active = false, serverName = null)
        return PrivateDns(active = properties.isPrivateDnsActive, serverName = properties.privateDnsServerName)
    }

    private fun notWritable() = BackendException(
        DnsSettingsError.Unsupported(
            "apps cannot set the system DNS on Android; a device owner can " +
                "(DevicePolicyManager.setGlobalPrivateDnsModeSpecifiedHost), a VpnService can carry its own",
        ),
    )
}
