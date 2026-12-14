package dev.istmo.plugins.vpn.system

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.ConnectivityManager
import android.net.Ikev2VpnProfile
import android.net.InetAddresses
import android.net.IpSecAlgorithm
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.VpnManager
import android.net.VpnProfileState
import android.net.eap.EapSessionConfig
import android.net.ipsec.ike.ChildSaProposal
import android.net.ipsec.ike.IkeDerAsn1DnIdentification
import android.net.ipsec.ike.IkeFqdnIdentification
import android.net.ipsec.ike.IkeIdentification
import android.net.ipsec.ike.IkeIpv4AddrIdentification
import android.net.ipsec.ike.IkeIpv6AddrIdentification
import android.net.ipsec.ike.IkeRfc822AddrIdentification
import android.net.ipsec.ike.IkeSaProposal
import android.net.ipsec.ike.IkeSessionParams
import android.net.ipsec.ike.IkeTunnelConnectionParams
import android.net.ipsec.ike.SaProposal
import android.net.ipsec.ike.TunnelModeChildSessionParams
import android.os.Build
import android.security.KeyChain
import android.system.OsConstants
import androidx.activity.ComponentActivity
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.contract.ActivityResultContracts
import dev.istmo.runtime.BackendException
import dev.istmo.runtime.IstmoActivityBound
import java.io.ByteArrayInputStream
import java.lang.ref.WeakReference
import java.net.Inet4Address
import java.net.Inet6Address
import java.security.KeyStore
import java.security.PrivateKey
import java.security.cert.CertificateFactory
import java.security.cert.X509Certificate
import javax.security.auth.x500.X500Principal
import kotlin.coroutines.resume
import kotlinx.coroutines.CancellableContinuation
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.withContext

/**
 * Reference Android backend for `istmo.vpn.system`: the app's platform VPN
 * profile through `VpnManager` (API 30+), IKEv2 through `Ikev2VpnProfile`.
 *
 * The consent dialog of `provisionVpnProfile` runs through the host
 * activity's `ActivityResultRegistry` under a fixed key, so a dialog still
 * open across a recreation reports to the new activity. State comes from
 * `getProvisionedVpnProfileState` (33+), refreshed on `VpnManager` events
 * ([IstmoVpnManagerEventService]) and on VPN network changes.
 */
class SystemVpnBackendImpl(
    // Only used to register the consent launcher; not kept.
    activity: ComponentActivity,
) : SystemVpnBackend, IstmoActivityBound {

    private val context: Context = activity.applicationContext

    /** One consent dialog at a time. */
    private val consentMutex = Mutex()

    @Volatile
    private var pending: CancellableContinuation<Boolean>? = null

    @Volatile
    private var hostRef = WeakReference<ComponentActivity>(null)

    // Declared after [hostRef], which [register] sets.
    @Volatile
    private var launcher: ActivityResultLauncher<Intent> = register(activity)

    override fun attachActivity(activity: Activity) {
        val host = activity as ComponentActivity
        // Registering the key again on the same registry replaces it, and
        // unregistering the old launcher would then drop the new one.
        if (host === hostRef.get()) return
        val next = register(host)
        val previous = launcher
        launcher = next
        previous.unregister()
    }

    private fun register(activity: ComponentActivity): ActivityResultLauncher<Intent> {
        hostRef = WeakReference(activity)
        return activity.activityResultRegistry.register(
            CONSENT_KEY,
            ActivityResultContracts.StartActivityForResult(),
        ) consent@{ result ->
            val cont = pending ?: return@consent
            pending = null
            cont.resume(result.resultCode == Activity.RESULT_OK)
        }
    }

    override suspend fun capabilities(): SystemVpnCapabilities {
        val tiramisu = Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
        return SystemVpnCapabilities(
            ikev2 = Build.VERSION.SDK_INT >= Build.VERSION_CODES.R &&
                context.packageManager.hasSystemFeature(PackageManager.FEATURE_IPSEC_TUNNELS),
            ipsec = false,
            onDemand = false,
            state = tiramisu,
            disconnectCause = tiramisu,
            excludeLocalNetworks = tiramisu,
            ikeSessionOptions = tiramisu,
            postQuantumKey = false,
        )
    }

    override suspend fun install(profile: SystemVpnProfile): SystemVpnConsent {
        val manager = manager()
        // KeyChain and PKCS#12 reads block.
        val platformProfile = withContext(Dispatchers.IO) { Ikev2Profiles.build(context, profile) }
        val intent = platformCall(SystemVpnError.InvalidProfile("rejected by VpnManager")) {
            manager.provisionVpnProfile(platformProfile)
        }
        SystemVpnStateBus.installed(context, true)
        if (intent == null) {
            SystemVpnStateBus.changed(null)
            return SystemVpnConsent.Granted
        }
        val granted = askConsent(intent)
        SystemVpnStateBus.changed(null)
        return if (granted) SystemVpnConsent.Granted else SystemVpnConsent.Denied
    }

    private suspend fun askConsent(intent: Intent): Boolean {
        if (!consentMutex.tryLock()) {
            throw BackendException(SystemVpnError.Platform("a VPN consent dialog is already showing"))
        }
        try {
            return withContext(Dispatchers.Main) {
                val host = hostRef.get()
                if (host == null || host.isFinishing || host.isDestroyed) {
                    throw BackendException(SystemVpnError.NoActivity)
                }
                suspendCancellableCoroutine { cont ->
                    pending = cont
                    cont.invokeOnCancellation { pending = null }
                    try {
                        launcher.launch(intent)
                    } catch (e: RuntimeException) {
                        pending = null
                        val error = SystemVpnError.Platform(e.message ?: "consent dialog failed to open")
                        cont.resumeWith(Result.failure(BackendException(error)))
                    }
                }
            }
        } finally {
            consentMutex.unlock()
        }
    }

    override suspend fun start(): String? {
        val manager = manager()
        val session = platformCall {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                manager.startProvisionedVpnProfileSession()
            } else {
                @Suppress("DEPRECATION")
                manager.startProvisionedVpnProfile()
                null
            }
        }
        SystemVpnStateBus.changed(null)
        return session
    }

    override suspend fun stop() {
        val manager = manager()
        platformCall { manager.stopProvisionedVpnProfile() }
        SystemVpnStateBus.changed(SystemVpnDisconnectCause.Requested)
    }

    override suspend fun remove() {
        val manager = manager()
        platformCall { manager.deleteProvisionedVpnProfile() }
        SystemVpnStateBus.installed(context, false)
        SystemVpnStateBus.changed(null)
    }

    override suspend fun state(): SystemVpnState {
        val cause = SystemVpnStateBus.lastCause
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) {
            return SystemVpnState(SystemVpnStatus.NotInstalled, null, null, null, null)
        }
        if (!SystemVpnStateBus.isInstalled(context)) {
            return SystemVpnState(SystemVpnStatus.NotInstalled, null, null, null, null)
        }
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
            return SystemVpnState(SystemVpnStatus.Unknown, null, null, null, null)
        }
        // Null: provisioned but never started by this package.
        val state = manager().provisionedVpnProfileState
            ?: return SystemVpnState(SystemVpnStatus.Disconnected, null, null, null, cause)
        val status = when (state.state) {
            VpnProfileState.STATE_CONNECTING -> SystemVpnStatus.Connecting
            VpnProfileState.STATE_CONNECTED -> SystemVpnStatus.Connected
            VpnProfileState.STATE_FAILED -> SystemVpnStatus.Failed
            else -> SystemVpnStatus.Disconnected
        }
        val reported = if (status == SystemVpnStatus.Connected || status == SystemVpnStatus.Connecting) null else cause
        return SystemVpnState(status, state.sessionId, state.isAlwaysOn, state.isLockdownEnabled, reported)
    }

    override fun states(): Flow<SystemVpnState> = callbackFlow {
        val emit: suspend () -> Unit = { send(state()) }
        emit()
        // Events (13+) and the VPN network coming and going both re-read
        // the profile state: VpnManager reports no connect transitions.
        val events = launch { SystemVpnStateBus.changes.collect { emit() } }
        val connectivity = context.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
        val callback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                SystemVpnStateBus.changed(null)
            }

            override fun onLost(network: Network) {
                SystemVpnStateBus.changed(null)
            }
        }
        val request = NetworkRequest.Builder()
            .addTransportType(NetworkCapabilities.TRANSPORT_VPN)
            .removeCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
            .build()
        connectivity.registerNetworkCallback(request, callback)
        awaitClose {
            events.cancel()
            connectivity.unregisterNetworkCallback(callback)
        }
    }

    override suspend fun set_on_demand(on_demand: OnDemand) {
        throw BackendException(
            SystemVpnError.Unsupported("on-demand rules are iOS only; Android always-on is a system setting"),
        )
    }

    private fun manager(): VpnManager {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) {
            throw BackendException(SystemVpnError.Unsupported("platform VPN profiles need Android 11"))
        }
        return context.getSystemService(Context.VPN_MANAGEMENT_SERVICE) as? VpnManager
            ?: throw BackendException(SystemVpnError.Unsupported("no VpnManager on this device"))
    }

    /**
     * Maps the `VpnManager` exceptions to typed errors.
     * `IllegalArgumentException` means no profile for the start calls, an
     * oversized profile for `provisionVpnProfile`: [onIllegalArgument].
     */
    private inline fun <T> platformCall(
        onIllegalArgument: SystemVpnError = SystemVpnError.NotInstalled,
        body: () -> T,
    ): T = try {
        body()
    } catch (e: SecurityException) {
        throw BackendException(SystemVpnError.NotAllowed(e.message ?: "user or device settings forbid it"))
    } catch (e: IllegalArgumentException) {
        throw BackendException(onIllegalArgument)
    } catch (e: IllegalStateException) {
        throw BackendException(SystemVpnError.Platform(e.message ?: "VpnManager failed"))
    }

    private companion object {
        const val CONSENT_KEY = "istmo.vpn.system.consent"
    }
}

/**
 * Turns the contract's profile into an `Ikev2VpnProfile`: from
 * `IkeTunnelConnectionParams` on Android 13+ (remote identity, DH groups,
 * lifetimes, dead peer detection), from the classic builder before.
 */
internal object Ikev2Profiles {

    fun build(context: Context, profile: SystemVpnProfile): Ikev2VpnProfile {
        val ikev2 = when (val protocol = profile.protocol) {
            is VpnProtocol.Ikev2 -> protocol.value
            is VpnProtocol.IpSec -> throw unsupported("IKEv1 IPsec profiles are iOS only")
        }
        if (ikev2.ppk != null) throw unsupported("post-quantum pre-shared keys are iOS only")
        val auth = ikev2.auth
        val localId = ikev2.localId
            ?: (auth as? Ikev2Auth.UsernamePassword)?.value?.username
            ?: throw BackendException(
                SystemVpnError.InvalidProfile("Android needs a local identity (Ikev2ConfigBuilder::local_id)"),
            )
        val rootCa = ikev2.serverRootCa?.let(::certificate)
        val network = profile.network
        try {
            val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                Ikev2VpnProfile.Builder(IkeParams.tunnel(context, ikev2, localId, rootCa))
            } else {
                classic(context, ikev2, localId, rootCa)
            }
            ikev2.mtu?.let { builder.setMaxMtu(it.toInt()) }
            builder.setBypassable(network.bypassable)
            builder.setMetered(network.metered)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                builder.setRequiresInternetValidation(network.requiresInternetValidation)
                if (network.excludeLocalNetworks) builder.setLocalRoutesExcluded(true)
            } else {
                if (network.excludeLocalNetworks) throw unsupported("excluding local networks needs Android 13")
                if (network.requiresInternetValidation) throw unsupported("internet validation needs Android 13")
            }
            return builder.build()
        } catch (e: IllegalArgumentException) {
            throw BackendException(SystemVpnError.InvalidProfile(e.message ?: "rejected by Ikev2VpnProfile"))
        } catch (e: IllegalStateException) {
            throw BackendException(SystemVpnError.InvalidProfile(e.message ?: "rejected by Ikev2VpnProfile"))
        }
    }

    /**
     * Android 11 and 12: the server address is the remote identity, and
     * only the algorithm list of the proposals counts.
     */
    private fun classic(
        context: Context,
        ikev2: Ikev2Config,
        localId: String,
        rootCa: X509Certificate?,
    ): Ikev2VpnProfile.Builder {
        val auth = ikev2.auth
        val builder = Ikev2VpnProfile.Builder(ikev2.server, localId)
        when (auth) {
            is Ikev2Auth.SharedSecret -> builder.setAuthPsk(secret(auth.value))
            is Ikev2Auth.UsernamePassword -> builder.setAuthUsernamePassword(
                auth.value.username,
                password(auth.value.password),
                rootCa,
            )
            is Ikev2Auth.Certificate -> {
                val (cert, key) = identity(context, auth.value)
                builder.setAuthDigitalSignature(cert, key, rootCa)
            }
        }
        val algorithms = algorithms(listOfNotNull(ikev2.ikeProposal, ikev2.childProposal))
        if (algorithms.isNotEmpty()) builder.setAllowedAlgorithms(algorithms)
        return builder
    }

    /** `IpSecAlgorithm` names of the proposals; empty keeps the platform default. */
    fun algorithms(proposals: List<SecurityAssociation>): List<String> {
        val names = LinkedHashSet<String>()
        for (proposal in proposals) {
            when (proposal.encryption) {
                Encryption.Aes128Cbc, Encryption.Aes256Cbc -> names += IpSecAlgorithm.CRYPT_AES_CBC
                Encryption.Aes128Gcm, Encryption.Aes256Gcm -> names += IpSecAlgorithm.AUTH_CRYPT_AES_GCM
                Encryption.ChaCha20Poly1305 -> {
                    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) {
                        throw unsupported("ChaCha20-Poly1305 needs Android 12")
                    }
                    names += IpSecAlgorithm.AUTH_CRYPT_CHACHA20_POLY1305
                }
            }
            names += when (proposal.integrity) {
                Integrity.Sha256 -> IpSecAlgorithm.AUTH_HMAC_SHA256
                Integrity.Sha384 -> IpSecAlgorithm.AUTH_HMAC_SHA384
                Integrity.Sha512 -> IpSecAlgorithm.AUTH_HMAC_SHA512
            }
        }
        return names.toList()
    }

    fun password(secret: Secret): String = String(secret(secret), Charsets.UTF_8)

    fun secret(secret: Secret): ByteArray = when (secret) {
        is Secret.Value -> secret.value
        is Secret.KeychainRef -> throw unsupported("keychain references are iOS only")
    }

    fun certificate(der: ByteArray): X509Certificate = try {
        CertificateFactory.getInstance("X.509").generateCertificate(ByteArrayInputStream(der)) as X509Certificate
    } catch (e: Exception) {
        throw BackendException(SystemVpnError.InvalidProfile("server root CA: ${e.message}"))
    }

    fun identity(context: Context, identity: Identity): Pair<X509Certificate, PrivateKey> = when (identity) {
        is Identity.Pkcs12 -> pkcs12(identity.value)
        is Identity.AndroidKeyChain -> {
            val alias = identity.value
            val key = KeyChain.getPrivateKey(context, alias)
            val chain = KeyChain.getCertificateChain(context, alias)
            if (key == null || chain.isNullOrEmpty()) {
                throw BackendException(
                    SystemVpnError.NotAllowed("KeyChain alias $alias is missing or was not granted to the app"),
                )
            }
            chain[0] to key
        }
        is Identity.KeychainRef -> throw unsupported("keychain references are iOS only")
    }

    private fun pkcs12(archive: Pkcs12Archive): Pair<X509Certificate, PrivateKey> {
        val password = archive.password.toCharArray()
        try {
            val store = KeyStore.getInstance("PKCS12")
            store.load(ByteArrayInputStream(archive.data), password)
            for (alias in store.aliases()) {
                if (!store.isKeyEntry(alias)) continue
                val key = store.getKey(alias, password) as? PrivateKey ?: continue
                val cert = store.getCertificate(alias) as? X509Certificate ?: continue
                return cert to key
            }
        } catch (e: Exception) {
            throw BackendException(SystemVpnError.InvalidProfile("PKCS#12: ${e.message}"))
        } finally {
            password.fill('\u0000')
        }
        throw BackendException(SystemVpnError.InvalidProfile("PKCS#12 holds no private key entry"))
    }

    fun unsupported(what: String) = BackendException(SystemVpnError.Unsupported(what))
}

/**
 * Android 13+ `IkeTunnelConnectionParams` (`android.net.ipsec.ike`, API
 * 31 classes): identities, authentication, one IKE and one child SA
 * proposal, lifetimes and dead peer detection.
 */
internal object IkeParams {

    fun tunnel(
        context: Context,
        ikev2: Ikev2Config,
        localId: String,
        rootCa: X509Certificate?,
    ): IkeTunnelConnectionParams {
        val ike = IkeSessionParams.Builder()
            .setServerHostname(ikev2.server)
            .setRemoteIdentification(identification(ikev2.remoteId))
            .setLocalIdentification(identification(localId))
        when (val auth = ikev2.auth) {
            is Ikev2Auth.SharedSecret -> ike.setAuthPsk(Ikev2Profiles.secret(auth.value))
            is Ikev2Auth.UsernamePassword -> {
                val credentials = auth.value
                val eap = EapSessionConfig.Builder()
                    .setEapIdentity(credentials.username.toByteArray(Charsets.UTF_8))
                    .setEapMsChapV2Config(credentials.username, Ikev2Profiles.password(credentials.password))
                    .build()
                ike.setAuthEap(rootCa, eap)
            }
            is Ikev2Auth.Certificate -> {
                val (cert, key) = Ikev2Profiles.identity(context, auth.value)
                ike.setAuthDigitalSignature(rootCa, cert, key)
            }
        }
        val ikeProposal = ikev2.ikeProposal ?: DEFAULT_PROPOSAL
        ike.addIkeSaProposal(ikeSaProposal(ikeProposal))
        val (ikeHard, ikeSoft) = lifetime(ikeProposal.lifetimeMinutes.toInt())
        ike.setLifetimeSeconds(ikeHard, ikeSoft)
        when (ikev2.deadPeerDetection) {
            DeadPeerDetection.None -> {
                if (Build.VERSION.SDK_INT < Build.VERSION_CODES.VANILLA_ICE_CREAM) {
                    throw Ikev2Profiles.unsupported("turning dead peer detection off needs Android 15")
                }
                ike.setDpdDelaySeconds(IkeSessionParams.IKE_DPD_DELAY_SEC_DISABLED)
            }
            DeadPeerDetection.Low -> ike.setDpdDelaySeconds(30 * 60)
            DeadPeerDetection.Medium -> ike.setDpdDelaySeconds(10 * 60)
            DeadPeerDetection.High -> ike.setDpdDelaySeconds(60)
        }
        if (!ikev2.disableMobike) ike.addIkeOption(IkeSessionParams.IKE_OPTION_MOBIKE)

        val childProposal = ikev2.childProposal ?: DEFAULT_PROPOSAL
        val (childHard, childSoft) = lifetime(childProposal.lifetimeMinutes.toInt())
        val child = TunnelModeChildSessionParams.Builder()
            .addChildSaProposal(childSaProposal(childProposal, ikev2.enablePfs))
            .addInternalAddressRequest(OsConstants.AF_INET)
            .addInternalAddressRequest(OsConstants.AF_INET6)
            .addInternalDnsServerRequest(OsConstants.AF_INET)
            .addInternalDnsServerRequest(OsConstants.AF_INET6)
            .setLifetimeSeconds(childHard, childSoft)
            .build()
        return IkeTunnelConnectionParams(ike.build(), child)
    }

    /**
     * An IKE identity from its text: an IP literal, `user@domain`, an
     * X.500 name (`CN=…`), else a host name.
     */
    fun identification(id: String): IkeIdentification {
        if (InetAddresses.isNumericAddress(id)) {
            return when (val address = InetAddresses.parseNumericAddress(id)) {
                is Inet4Address -> IkeIpv4AddrIdentification(address)
                is Inet6Address -> IkeIpv6AddrIdentification(address)
                else -> IkeFqdnIdentification(id)
            }
        }
        if (id.contains('@')) return IkeRfc822AddrIdentification(id)
        if (id.contains('=')) {
            return try {
                IkeDerAsn1DnIdentification(X500Principal(id))
            } catch (e: IllegalArgumentException) {
                throw BackendException(SystemVpnError.InvalidProfile("identity $id: ${e.message}"))
            }
        }
        return IkeFqdnIdentification(id)
    }

    private fun ikeSaProposal(proposal: SecurityAssociation): IkeSaProposal {
        val builder = IkeSaProposal.Builder()
        val (algorithm, keyLength) = encryption(proposal.encryption)
        builder.addEncryptionAlgorithm(algorithm, keyLength)
        if (!isAead(proposal.encryption)) builder.addIntegrityAlgorithm(integrity(proposal.integrity))
        builder.addPseudorandomFunction(prf(proposal.integrity))
        builder.addDhGroup(dhGroup(proposal.dhGroup))
        return builder.build()
    }

    /** The child SA's DH group is its PFS group: only with `enable_pfs`. */
    private fun childSaProposal(proposal: SecurityAssociation, pfs: Boolean): ChildSaProposal {
        val builder = ChildSaProposal.Builder()
        val (algorithm, keyLength) = encryption(proposal.encryption)
        builder.addEncryptionAlgorithm(algorithm, keyLength)
        if (!isAead(proposal.encryption)) builder.addIntegrityAlgorithm(integrity(proposal.integrity))
        if (pfs) builder.addDhGroup(dhGroup(proposal.dhGroup))
        return builder.build()
    }

    private fun isAead(encryption: Encryption) = when (encryption) {
        Encryption.Aes128Gcm, Encryption.Aes256Gcm, Encryption.ChaCha20Poly1305 -> true
        Encryption.Aes128Cbc, Encryption.Aes256Cbc -> false
    }

    private fun encryption(encryption: Encryption): Pair<Int, Int> = when (encryption) {
        Encryption.Aes128Cbc -> SaProposal.ENCRYPTION_ALGORITHM_AES_CBC to SaProposal.KEY_LEN_AES_128
        Encryption.Aes256Cbc -> SaProposal.ENCRYPTION_ALGORITHM_AES_CBC to SaProposal.KEY_LEN_AES_256
        Encryption.Aes128Gcm -> SaProposal.ENCRYPTION_ALGORITHM_AES_GCM_16 to SaProposal.KEY_LEN_AES_128
        Encryption.Aes256Gcm -> SaProposal.ENCRYPTION_ALGORITHM_AES_GCM_16 to SaProposal.KEY_LEN_AES_256
        Encryption.ChaCha20Poly1305 -> SaProposal.ENCRYPTION_ALGORITHM_CHACHA20_POLY1305 to SaProposal.KEY_LEN_UNUSED
    }

    private fun integrity(integrity: Integrity): Int = when (integrity) {
        Integrity.Sha256 -> SaProposal.INTEGRITY_ALGORITHM_HMAC_SHA2_256_128
        Integrity.Sha384 -> SaProposal.INTEGRITY_ALGORITHM_HMAC_SHA2_384_192
        Integrity.Sha512 -> SaProposal.INTEGRITY_ALGORITHM_HMAC_SHA2_512_256
    }

    private fun prf(integrity: Integrity): Int = when (integrity) {
        Integrity.Sha256 -> SaProposal.PSEUDORANDOM_FUNCTION_SHA2_256
        Integrity.Sha384 -> SaProposal.PSEUDORANDOM_FUNCTION_SHA2_384
        Integrity.Sha512 -> SaProposal.PSEUDORANDOM_FUNCTION_SHA2_512
    }

    /** Android's IKE library has MODP groups and Curve25519, no ECP groups. */
    private fun dhGroup(group: DhGroup): Int = when (group) {
        DhGroup.Group14 -> SaProposal.DH_GROUP_2048_BIT_MODP
        DhGroup.Group31 -> SaProposal.DH_GROUP_CURVE_25519
        DhGroup.Group19, DhGroup.Group20, DhGroup.Group21 ->
            throw Ikev2Profiles.unsupported("ECP Diffie-Hellman groups (19, 20, 21) are iOS only")
    }

    /**
     * Hard and soft lifetime in seconds: the soft one rekeys a tenth of
     * the hard lifetime earlier, at least a minute.
     */
    private fun lifetime(minutes: Int): Pair<Int, Int> {
        val hard = minutes * 60
        return hard to hard - maxOf(60, hard / 10)
    }

    /** The proposal used when the profile names none: AES-256-GCM, SHA-256 PRF, Curve25519, 24 h. */
    private val DEFAULT_PROPOSAL = SecurityAssociation(
        encryption = Encryption.Aes256Gcm,
        integrity = Integrity.Sha256,
        dhGroup = DhGroup.Group31,
        lifetimeMinutes = 1440u,
    )
}
