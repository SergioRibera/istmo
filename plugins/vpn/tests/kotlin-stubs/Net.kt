@file:Suppress("UNUSED_PARAMETER", "unused")

package android.net

open class VpnService : android.app.Service() {
    open fun onRevoke() {}
    fun protect(socket: Int): Boolean = true
    fun setUnderlyingNetworks(networks: Array<Network>?): Boolean = true

    inner class Builder {
        fun setSession(session: String): Builder = this
        fun setMtu(mtu: Int): Builder = this
        fun addAddress(address: java.net.InetAddress, prefixLength: Int): Builder = this
        fun addRoute(address: java.net.InetAddress, prefixLength: Int): Builder = this
        fun excludeRoute(prefix: IpPrefix): Builder = this
        fun addDnsServer(address: java.net.InetAddress): Builder = this
        fun addSearchDomain(domain: String): Builder = this
        fun setUnderlyingNetworks(networks: Array<Network>?): Builder = this
        fun establish(): android.os.ParcelFileDescriptor? = null
    }

    companion object {
        @JvmStatic
        fun prepare(context: android.content.Context): android.content.Intent? = null
    }
}

class IpPrefix(address: java.net.InetAddress, prefixLength: Int)

class Network

class NetworkCapabilities {
    fun hasCapability(capability: Int): Boolean = false
    fun hasTransport(transportType: Int): Boolean = false

    companion object {
        const val NET_CAPABILITY_INTERNET: Int = 12
        const val NET_CAPABILITY_NOT_METERED: Int = 11
        const val NET_CAPABILITY_NOT_VPN: Int = 15
        const val NET_CAPABILITY_VALIDATED: Int = 16
        const val TRANSPORT_CELLULAR: Int = 0
        const val TRANSPORT_WIFI: Int = 1
        const val TRANSPORT_ETHERNET: Int = 3
    }
}

class NetworkRequest {
    class Builder {
        fun addCapability(capability: Int): Builder = this
        fun build(): NetworkRequest = NetworkRequest()
    }
}

open class ConnectivityManager {
    open class NetworkCallback {
        open fun onCapabilitiesChanged(network: Network, networkCapabilities: NetworkCapabilities) {}
        open fun onLost(network: Network) {}
    }

    fun registerNetworkCallback(request: NetworkRequest, networkCallback: NetworkCallback) {}
    fun unregisterNetworkCallback(networkCallback: NetworkCallback) {}
}
