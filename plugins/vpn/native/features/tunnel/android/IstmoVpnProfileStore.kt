package dev.istmo.plugins.vpn

import android.content.Context

/**
 * Android keeps no VPN profile, but a tunnel the system starts on its own
 * (always-on) still needs the app's configuration: `VpnClient::prepare`
 * saves `VpnProfile.provider_configuration` here and
 * `TunnelClient::provider_configuration` reads it back, as iOS does with
 * `NETunnelProviderProtocol.providerConfiguration`.
 *
 * A file ([IstmoVpnFiles]) rather than preferences: the tunnel may run in
 * a process of its own, which must see what the app wrote after it started.
 */
object IstmoVpnProfileStore {

    private const val FILE = "provider_configuration"

    fun save(context: Context, configuration: ByteArray) {
        IstmoVpnFiles.write(context, FILE, configuration)
    }

    fun load(context: Context): ByteArray = IstmoVpnFiles.read(context, FILE) ?: ByteArray(0)
}
