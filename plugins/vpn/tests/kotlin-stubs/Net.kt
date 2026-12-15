@file:Suppress("UNUSED_PARAMETER", "unused")

package android.net

open class VpnService : android.app.Service() {
    open fun onRevoke() {}
    fun protect(socket: Int): Boolean = true
    fun setUnderlyingNetworks(networks: Array<Network>?): Boolean = true
    val isAlwaysOn: Boolean get() = false
    val isLockdownEnabled: Boolean get() = false

    inner class Builder {
        fun setSession(session: String): Builder = this
        fun setMtu(mtu: Int): Builder = this
        fun addAddress(address: java.net.InetAddress, prefixLength: Int): Builder = this
        fun addRoute(address: java.net.InetAddress, prefixLength: Int): Builder = this
        fun excludeRoute(prefix: IpPrefix): Builder = this
        fun addDnsServer(address: java.net.InetAddress): Builder = this
        fun addSearchDomain(domain: String): Builder = this
        fun setUnderlyingNetworks(networks: Array<Network>?): Builder = this
        @Throws(android.content.pm.PackageManager.NameNotFoundException::class)
        fun addAllowedApplication(packageName: String): Builder = this
        @Throws(android.content.pm.PackageManager.NameNotFoundException::class)
        fun addDisallowedApplication(packageName: String): Builder = this
        fun allowBypass(): Builder = this
        fun allowFamily(family: Int): Builder = this
        fun setBlocking(blocking: Boolean): Builder = this
        fun setMetered(isMetered: Boolean): Builder = this
        fun setHttpProxy(proxyInfo: ProxyInfo): Builder = this
        fun setConfigureIntent(intent: android.app.PendingIntent): Builder = this
        fun establish(): android.os.ParcelFileDescriptor? = null
    }

    companion object {
        @JvmStatic
        fun prepare(context: android.content.Context): android.content.Intent? = null
    }
}

class IpPrefix(address: java.net.InetAddress, prefixLength: Int)

class Network {
    @Throws(java.io.IOException::class)
    fun bindSocket(fd: java.io.FileDescriptor) {}
}

class ProxyInfo {
    companion object {
        @JvmStatic
        fun buildDirectProxy(host: String, port: Int, exclList: List<String>): ProxyInfo = ProxyInfo()
    }
}

class LinkProperties {
    val interfaceName: String? get() = null
    val isPrivateDnsActive: Boolean get() = false
    val privateDnsServerName: String? get() = null
    val dnsServers: List<java.net.InetAddress> get() = emptyList()
}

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
        const val TRANSPORT_VPN: Int = 4
    }
}

class NetworkRequest {
    class Builder {
        fun addCapability(capability: Int): Builder = this
        fun addTransportType(transportType: Int): Builder = this
        fun removeCapability(capability: Int): Builder = this
        fun build(): NetworkRequest = NetworkRequest()
    }
}

open class ConnectivityManager {
    open class NetworkCallback {
        open fun onAvailable(network: Network) {}
        open fun onCapabilitiesChanged(network: Network, networkCapabilities: NetworkCapabilities) {}
        open fun onLinkPropertiesChanged(network: Network, linkProperties: LinkProperties) {}
        open fun onLost(network: Network) {}
    }

    val activeNetwork: Network? get() = null
    fun getLinkProperties(network: Network?): LinkProperties? = null
    fun registerNetworkCallback(request: NetworkRequest, networkCallback: NetworkCallback) {}
    fun unregisterNetworkCallback(networkCallback: NetworkCallback) {}
}
