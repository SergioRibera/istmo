package dev.istmo.plugins.vpn.tunnel

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest

/**
 * The physical networks under the tunnel. Once the VPN runs, the app's
 * own default network is the VPN itself, so this watches every network
 * that is not a VPN and reports the best one: validated first, then
 * Wi-Fi / Ethernet over cellular, then unmetered.
 */
internal class UnderlayWatcher(
    context: Context,
    private val onChange: (Network?, UnderlayPath) -> Unit,
) {
    private val connectivity =
        context.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager

    /** Guarded by itself. */
    private val networks = LinkedHashMap<Network, NetworkCapabilities>()

    private val callback = object : ConnectivityManager.NetworkCallback() {
        override fun onCapabilitiesChanged(network: Network, networkCapabilities: NetworkCapabilities) {
            synchronized(networks) { networks[network] = networkCapabilities }
            publish()
        }

        override fun onLost(network: Network) {
            synchronized(networks) { networks.remove(network) }
            publish()
        }
    }

    fun start() {
        val request = NetworkRequest.Builder()
            .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
            .addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
            .build()
        connectivity.registerNetworkCallback(request, callback)
        publish()
    }

    fun stop() {
        try {
            connectivity.unregisterNetworkCallback(callback)
        } catch (e: IllegalArgumentException) {
            // Never registered: nothing to undo.
        }
    }

    private fun publish() {
        val best = synchronized(networks) { networks.entries.maxByOrNull { score(it.value) } }
        if (best == null) {
            onChange(null, UnderlayPath(available = false, kind = UnderlayKind.Other, expensive = false))
            return
        }
        val caps = best.value
        onChange(
            best.key,
            UnderlayPath(
                available = true,
                kind = kind(caps),
                expensive = !caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED),
            ),
        )
    }

    private fun score(caps: NetworkCapabilities): Int {
        var score = 0
        if (caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)) score += 4
        if (kind(caps) != UnderlayKind.Cellular) score += 2
        if (caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)) score += 1
        return score
    }

    private fun kind(caps: NetworkCapabilities): UnderlayKind = when {
        caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> UnderlayKind.Wifi
        caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) -> UnderlayKind.Ethernet
        caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> UnderlayKind.Cellular
        else -> UnderlayKind.Other
    }
}
