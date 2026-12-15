package dev.istmo.plugins.vpn.tunnel

import android.content.Context
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import java.net.InetAddress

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

    /** Guarded by [networks]. */
    private val networks = LinkedHashMap<Network, NetworkCapabilities>()

    /** Interface names and resolvers; guarded by [networks]. */
    private val links = HashMap<Network, Link>()

    /** The last report; guarded by [networks]. */
    private var reported: Report? = null

    /** What [publish] reports from a network's link properties. */
    private data class Link(val name: String?, val dnsServers: List<InetAddress>)

    /** What [publish] reported, compared by value. */
    private data class Report(
        val network: Network?,
        val kind: UnderlayKind,
        val expensive: Boolean,
        val link: Link?,
    )

    private val callback = object : ConnectivityManager.NetworkCallback() {
        override fun onCapabilitiesChanged(network: Network, networkCapabilities: NetworkCapabilities) {
            synchronized(networks) { networks[network] = networkCapabilities }
            publish()
        }

        override fun onLinkPropertiesChanged(network: Network, linkProperties: LinkProperties) {
            val link = Link(linkProperties.interfaceName, linkProperties.dnsServers)
            val changed = synchronized(networks) { links.put(network, link) != link }
            if (changed) publish()
        }

        override fun onLost(network: Network) {
            synchronized(networks) {
                networks.remove(network)
                links.remove(network)
            }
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

    /**
     * Reports the best network when what is reported changed. `UnderlayPath`
     * compares its addresses' octets by reference, so the state flow it goes
     * to cannot drop repeats itself.
     */
    private fun publish() {
        val report = synchronized(networks) {
            val best = networks.entries.maxByOrNull { score(it.value) }
            val next = if (best == null) {
                Report(network = null, kind = UnderlayKind.Other, expensive = false, link = null)
            } else {
                Report(
                    network = best.key,
                    kind = kind(best.value),
                    expensive = !best.value.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED),
                    link = links[best.key],
                )
            }
            if (next == reported) return
            reported = next
            next
        }
        onChange(
            report.network,
            UnderlayPath(
                available = report.network != null,
                kind = report.kind,
                expensive = report.expensive,
                `interface` = report.link?.name,
                dnsServers = report.link?.dnsServers.orEmpty().map { IpAddress(octets = it.address) },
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
