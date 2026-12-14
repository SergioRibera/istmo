// The android.net surface the system-vpn backend uses (API 30+ VpnManager,
// Ikev2VpnProfile; API 33+ VpnProfileState and events).
@file:Suppress("UNUSED_PARAMETER", "unused")

package android.net

class VpnManager {
    fun provisionVpnProfile(profile: PlatformVpnProfile): android.content.Intent? = null
    @Deprecated("API 33: startProvisionedVpnProfileSession")
    fun startProvisionedVpnProfile() {}
    fun startProvisionedVpnProfileSession(): String = ""
    fun stopProvisionedVpnProfile() {}
    fun deleteProvisionedVpnProfile() {}
    val provisionedVpnProfileState: VpnProfileState? get() = null

    companion object {
        const val ACTION_VPN_MANAGER_EVENT: String = "android.net.action.VPN_MANAGER_EVENT"
        const val CATEGORY_EVENT_IKE_ERROR: String = "android.net.category.EVENT_IKE_ERROR"
        const val CATEGORY_EVENT_NETWORK_ERROR: String = "android.net.category.EVENT_NETWORK_ERROR"
        const val CATEGORY_EVENT_DEACTIVATED_BY_USER: String = "android.net.category.EVENT_DEACTIVATED_BY_USER"
        const val CATEGORY_EVENT_ALWAYS_ON_STATE_CHANGED: String =
            "android.net.category.EVENT_ALWAYS_ON_STATE_CHANGED"
        const val EXTRA_ERROR_CLASS: String = "android.net.extra.ERROR_CLASS"
        const val EXTRA_ERROR_CODE: String = "android.net.extra.ERROR_CODE"
        const val ERROR_CLASS_NOT_RECOVERABLE: Int = 1
        const val ERROR_CLASS_RECOVERABLE: Int = 2
        const val ERROR_CODE_NETWORK_UNKNOWN_HOST: Int = 0
        const val ERROR_CODE_NETWORK_PROTOCOL_TIMEOUT: Int = 1
        const val ERROR_CODE_NETWORK_LOST: Int = 2
        const val ERROR_CODE_NETWORK_IO: Int = 3
    }
}

class VpnProfileState {
    val state: Int get() = STATE_DISCONNECTED
    val sessionId: String? get() = null
    val isAlwaysOn: Boolean get() = false
    val isLockdownEnabled: Boolean get() = false

    companion object {
        const val STATE_DISCONNECTED: Int = 0
        const val STATE_CONNECTING: Int = 1
        const val STATE_CONNECTED: Int = 2
        const val STATE_FAILED: Int = 3
    }
}

abstract class PlatformVpnProfile

class Ikev2VpnProfile : PlatformVpnProfile() {
    class Builder(serverAddr: String, identity: String) {
        fun setAuthPsk(psk: ByteArray): Builder = this
        fun setAuthUsernamePassword(user: String, pass: String, serverRootCa: java.security.cert.X509Certificate?): Builder = this
        fun setAuthDigitalSignature(
            userCert: java.security.cert.X509Certificate,
            key: java.security.PrivateKey,
            serverRootCa: java.security.cert.X509Certificate?,
        ): Builder = this
        fun setAllowedAlgorithms(algorithmNames: List<String>): Builder = this
        fun setMaxMtu(mtu: Int): Builder = this
        fun setBypassable(isBypassable: Boolean): Builder = this
        fun setMetered(isMetered: Boolean): Builder = this
        fun setRequiresInternetValidation(requiresInternetValidation: Boolean): Builder = this
        fun setLocalRoutesExcluded(excludeLocalRoutes: Boolean): Builder = this
        fun build(): Ikev2VpnProfile = Ikev2VpnProfile()
    }
}

class IpSecAlgorithm {
    companion object {
        const val CRYPT_AES_CBC: String = "cbc(aes)"
        const val AUTH_HMAC_SHA256: String = "hmac(sha256)"
        const val AUTH_HMAC_SHA384: String = "hmac(sha384)"
        const val AUTH_HMAC_SHA512: String = "hmac(sha512)"
        const val AUTH_CRYPT_AES_GCM: String = "rfc4106(gcm(aes))"
        const val AUTH_CRYPT_CHACHA20_POLY1305: String = "rfc7539esp(chacha20,poly1305)"
    }
}

class Network

class NetworkCapabilities {
    companion object {
        const val NET_CAPABILITY_NOT_VPN: Int = 15
        const val TRANSPORT_VPN: Int = 4
    }
}

class NetworkRequest {
    class Builder {
        fun addTransportType(transportType: Int): Builder = this
        fun removeCapability(capability: Int): Builder = this
        fun build(): NetworkRequest = NetworkRequest()
    }
}

open class ConnectivityManager {
    open class NetworkCallback {
        open fun onAvailable(network: Network) {}
        open fun onLost(network: Network) {}
    }

    fun registerNetworkCallback(request: NetworkRequest, networkCallback: NetworkCallback) {}
    fun unregisterNetworkCallback(networkCallback: NetworkCallback) {}
}
