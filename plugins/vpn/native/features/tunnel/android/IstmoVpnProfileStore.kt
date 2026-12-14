package dev.istmo.plugins.vpn

import android.content.Context
import android.util.Base64

/**
 * Android keeps no VPN profile, but a tunnel the system starts on its own
 * (always-on) still needs the app's configuration: `VpnClient::prepare`
 * saves `VpnProfile.provider_configuration` here and
 * `TunnelClient::provider_configuration` reads it back, as iOS does with
 * `NETunnelProviderProtocol.providerConfiguration`.
 */
object IstmoVpnProfileStore {

    private const val PREFERENCES = "dev.istmo.plugins.vpn"
    private const val KEY = "provider_configuration"

    fun save(context: Context, configuration: ByteArray) {
        context.getSharedPreferences(PREFERENCES, Context.MODE_PRIVATE)
            .edit()
            .putString(KEY, Base64.encodeToString(configuration, Base64.NO_WRAP))
            .apply()
    }

    fun load(context: Context): ByteArray {
        val stored = context.getSharedPreferences(PREFERENCES, Context.MODE_PRIVATE)
            .getString(KEY, null) ?: return ByteArray(0)
        return try {
            Base64.decode(stored, Base64.NO_WRAP)
        } catch (e: IllegalArgumentException) {
            ByteArray(0)
        }
    }
}
