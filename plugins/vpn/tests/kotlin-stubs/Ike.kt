// The android.net.ipsec.ike / android.net.eap surface (API 31 classes) the
// system-vpn backend builds Android 13+ profiles from.
@file:Suppress("UNUSED_PARAMETER", "unused")

package android.net.ipsec.ike

abstract class IkeIdentification

class IkeFqdnIdentification(fqdn: String) : IkeIdentification()

class IkeIpv4AddrIdentification(address: java.net.Inet4Address) : IkeIdentification()

class IkeIpv6AddrIdentification(address: java.net.Inet6Address) : IkeIdentification()

class IkeRfc822AddrIdentification(rfc822Name: String) : IkeIdentification()

class IkeDerAsn1DnIdentification(derAsn1Dn: javax.security.auth.x500.X500Principal) : IkeIdentification()

abstract class SaProposal {
    companion object {
        const val ENCRYPTION_ALGORITHM_AES_CBC: Int = 12
        const val ENCRYPTION_ALGORITHM_AES_GCM_16: Int = 20
        const val ENCRYPTION_ALGORITHM_CHACHA20_POLY1305: Int = 28
        const val INTEGRITY_ALGORITHM_HMAC_SHA2_256_128: Int = 12
        const val INTEGRITY_ALGORITHM_HMAC_SHA2_384_192: Int = 13
        const val INTEGRITY_ALGORITHM_HMAC_SHA2_512_256: Int = 14
        const val PSEUDORANDOM_FUNCTION_SHA2_256: Int = 5
        const val PSEUDORANDOM_FUNCTION_SHA2_384: Int = 6
        const val PSEUDORANDOM_FUNCTION_SHA2_512: Int = 7
        const val DH_GROUP_2048_BIT_MODP: Int = 14
        const val DH_GROUP_CURVE_25519: Int = 31
        const val KEY_LEN_AES_128: Int = 128
        const val KEY_LEN_AES_256: Int = 256
        const val KEY_LEN_UNUSED: Int = 0
    }
}

class IkeSaProposal : SaProposal() {
    class Builder {
        fun addEncryptionAlgorithm(algorithm: Int, keyLength: Int): Builder = this
        fun addIntegrityAlgorithm(algorithm: Int): Builder = this
        fun addPseudorandomFunction(algorithm: Int): Builder = this
        fun addDhGroup(dhGroup: Int): Builder = this
        fun build(): IkeSaProposal = IkeSaProposal()
    }
}

class ChildSaProposal : SaProposal() {
    class Builder {
        fun addEncryptionAlgorithm(algorithm: Int, keyLength: Int): Builder = this
        fun addIntegrityAlgorithm(algorithm: Int): Builder = this
        fun addDhGroup(dhGroup: Int): Builder = this
        fun build(): ChildSaProposal = ChildSaProposal()
    }
}

class IkeSessionParams {
    class Builder {
        fun setServerHostname(serverHostname: String): Builder = this
        fun setRemoteIdentification(remoteIdentification: IkeIdentification): Builder = this
        fun setLocalIdentification(localIdentification: IkeIdentification): Builder = this
        fun setAuthPsk(sharedKey: ByteArray): Builder = this
        fun setAuthEap(serverCaCert: java.security.cert.X509Certificate?, eapConfig: android.net.eap.EapSessionConfig): Builder = this
        fun setAuthDigitalSignature(
            serverCaCert: java.security.cert.X509Certificate?,
            clientEndCert: java.security.cert.X509Certificate,
            clientPrivateKey: java.security.PrivateKey,
        ): Builder = this
        fun addIkeSaProposal(proposal: IkeSaProposal): Builder = this
        fun setLifetimeSeconds(hardLifetimeSeconds: Int, softLifetimeSeconds: Int): Builder = this
        fun setDpdDelaySeconds(dpdDelaySeconds: Int): Builder = this
        fun addIkeOption(ikeOption: Int): Builder = this
        fun build(): IkeSessionParams = IkeSessionParams()
    }

    companion object {
        const val IKE_OPTION_MOBIKE: Int = 2
        const val IKE_DPD_DELAY_SEC_DISABLED: Int = Int.MAX_VALUE
    }
}

abstract class ChildSessionParams

class TunnelModeChildSessionParams : ChildSessionParams() {
    class Builder {
        fun addChildSaProposal(proposal: ChildSaProposal): Builder = this
        fun addInternalAddressRequest(addressFamily: Int): Builder = this
        fun addInternalDnsServerRequest(addressFamily: Int): Builder = this
        fun setLifetimeSeconds(hardLifetimeSeconds: Int, softLifetimeSeconds: Int): Builder = this
        fun build(): TunnelModeChildSessionParams = TunnelModeChildSessionParams()
    }
}

class IkeTunnelConnectionParams(ikeParams: IkeSessionParams, childParams: TunnelModeChildSessionParams)
