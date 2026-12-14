//! The VPN profile the OS runs: protocol, credentials, routing options,
//! built and validated in Rust before it crosses to the native side.

use std::fmt;

use istmo_macros::message;

/// Smallest MTU the OS accepts (IPv6 minimum; Android `setMaxMtu`).
pub const MIN_MTU: u16 = 1280;

/// Secret material: a pre-shared key or a password.
#[message(crate = "::istmo_core")]
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum Secret {
    /// The secret itself.
    ///
    /// * iOS → stored by the plugin as a keychain generic password item
    ///   and handed to the profile as its persistent reference, which is
    ///   the only form `NEVPNProtocol` accepts. The item is replaced on
    ///   every [`SystemVpn::install`](crate::system_vpn::SystemVpn::install) and
    ///   deleted by [`SystemVpn::remove`](crate::system_vpn::SystemVpn::remove).
    /// * Android → passed to `Ikev2VpnProfile.Builder` as is.
    Value(Vec<u8>),
    /// iOS: a persistent keychain reference the app created itself
    /// (`kSecReturnPersistentRef`). Android answers
    /// [`SystemVpnError::Unsupported`](crate::system_vpn::SystemVpnError::Unsupported).
    KeychainRef(Vec<u8>),
}

/// Never prints the secret.
impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Value(_) => f.write_str("Secret::Value(..)"),
            Self::KeychainRef(_) => f.write_str("Secret::KeychainRef(..)"),
        }
    }
}

impl Secret {
    /// A secret given as text (a password).
    #[must_use]
    pub fn text(value: impl Into<String>) -> Self {
        Self::Value(value.into().into_bytes())
    }

    const fn is_empty(&self) -> bool {
        match self {
            Self::Value(bytes) | Self::KeychainRef(bytes) => bytes.is_empty(),
        }
    }
}

/// A client certificate with its private key.
#[message(crate = "::istmo_core")]
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum Identity {
    /// A PKCS#12 archive and its passphrase. iOS `identityData` +
    /// `identityDataPassword`; Android reads the first key entry through
    /// `KeyStore.getInstance("PKCS12")`.
    Pkcs12(Pkcs12Archive),
    /// iOS: persistent keychain reference of a `SecIdentity`
    /// (`identityReference`). Android answers `Unsupported`.
    KeychainRef(Vec<u8>),
    /// Android: alias of a key installed in the system `KeyChain` the
    /// app was granted (`KeyChain.choosePrivateKeyAlias`). iOS answers
    /// `Unsupported`.
    AndroidKeyChain(String),
}

/// A PKCS#12 archive (certificate and private key) and its passphrase.
#[message(crate = "::istmo_core")]
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Pkcs12Archive {
    pub data: Vec<u8>,
    pub password: String,
}

/// Never prints key material.
impl fmt::Debug for Pkcs12Archive {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Pkcs12Archive(..)")
    }
}

/// A user name and password.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Credentials {
    pub username: String,
    pub password: Secret,
}

impl Credentials {
    #[must_use]
    pub fn new(username: impl Into<String>, password: Secret) -> Self {
        Self {
            username: username.into(),
            password,
        }
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if self.username.is_empty() {
            return Err(ConfigError::EmptyUsername);
        }
        validate_password(&self.password)
    }
}

/// Never prints key material.
impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pkcs12(_) => f.write_str("Identity::Pkcs12(..)"),
            Self::KeychainRef(_) => f.write_str("Identity::KeychainRef(..)"),
            Self::AndroidKeyChain(alias) => f
                .debug_tuple("Identity::AndroidKeyChain")
                .field(alias)
                .finish(),
        }
    }
}

impl Identity {
    const fn is_empty(&self) -> bool {
        match self {
            Self::Pkcs12(Pkcs12Archive { data, .. }) | Self::KeychainRef(data) => data.is_empty(),
            Self::AndroidKeyChain(alias) => alias.is_empty(),
        }
    }
}

/// How the client authenticates to an IKEv2 server.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Ikev2Auth {
    /// Pre-shared key. iOS `.sharedSecret`; Android `setAuthPsk`.
    SharedSecret(Secret),
    /// EAP with a user name and password, the server proving itself
    /// with its certificate. iOS `useExtendedAuthentication` (EAP-MSCHAPv2,
    /// EAP-TLS, …); Android `setAuthUsernamePassword` (EAP-MSCHAPv2).
    UsernamePassword(Credentials),
    /// Client certificate. iOS `.certificate`; Android
    /// `setAuthDigitalSignature`.
    Certificate(Identity),
}

/// IKE / ESP encryption.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Encryption {
    Aes128Cbc,
    Aes256Cbc,
    Aes128Gcm,
    Aes256Gcm,
    /// iOS 13+, Android 12+.
    ChaCha20Poly1305,
}

/// IKE / ESP integrity.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Integrity {
    Sha256,
    Sha384,
    Sha512,
}

/// Diffie-Hellman group (iOS only: Android negotiates its own).
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DhGroup {
    /// MODP 2048.
    Group14,
    /// ECP 256.
    Group19,
    /// ECP 384.
    Group20,
    /// ECP 521.
    Group21,
    /// Curve25519 (iOS 13+).
    Group31,
}

/// One IKE or child security association proposal.
///
/// * iOS → `NEVPNIKEv2SecurityAssociationParameters`, every field used.
/// * Android → only `encryption` and `integrity` count: their union over
///   the IKE and child proposals becomes `setAllowedAlgorithms`. The DH
///   group and lifetime are the platform's choice.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SecurityAssociation {
    pub encryption: Encryption,
    pub integrity: Integrity,
    pub dh_group: DhGroup,
    /// Lifetime in minutes (iOS: 10 to 1440).
    pub lifetime_minutes: u32,
}

/// iOS dead peer detection rate.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeadPeerDetection {
    None,
    Low,
    Medium,
    High,
}

/// Type of the client certificate (iOS `NEVPNIKEv2CertificateType`;
/// Android reads it from the certificate and ignores this).
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CertificateType {
    Rsa,
    Ecdsa256,
    Ecdsa384,
    Ecdsa521,
    /// iOS 13+.
    Ed25519,
    /// RSA-PSS, iOS 17+.
    RsaPss,
}

/// TLS version bound for EAP-TLS (iOS 11+ `NEVPNIKEv2TLSVersion`).
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TlsVersion {
    Tls10,
    Tls11,
    Tls12,
}

/// A post-quantum pre-shared key (RFC 8784 PPK; iOS 18+
/// `NEVPNIKEv2PPKConfiguration`). Android answers `Unsupported`.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PostQuantumKey {
    /// The PPK identifier sent to the server.
    pub identifier: String,
    /// The key. A [`Secret::Value`] is stored in the keychain like the
    /// other secrets.
    pub key: Secret,
    /// Fail when the server does not use the PPK, instead of falling back
    /// to a classic key exchange.
    pub mandatory: bool,
}

/// An IKEv2 configuration (iOS `NEVPNProtocolIKEv2`, Android
/// `Ikev2VpnProfile`). Built with [`Ikev2Config::builder`].
///
/// On Android 13+ the profile is built from `IkeTunnelConnectionParams`,
/// which carries the remote identity, the DH group and lifetime of each
/// proposal and the dead peer detection rate; Android 11 and 12 use the
/// classic builder, where the remote identity is the server address and
/// only the algorithm list of the proposals counts.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one independent IKEv2 switch per flag"
)]
pub struct Ikev2Config {
    server: String,
    remote_id: String,
    local_id: Option<String>,
    auth: Ikev2Auth,
    server_root_ca: Option<Vec<u8>>,
    server_certificate_issuer: Option<String>,
    server_certificate_name: Option<String>,
    ike_proposal: Option<SecurityAssociation>,
    child_proposal: Option<SecurityAssociation>,
    dead_peer_detection: DeadPeerDetection,
    enable_pfs: bool,
    disable_mobike: bool,
    revocation_check: bool,
    strict_revocation_check: bool,
    disable_redirect: bool,
    use_internal_ip_subnet: bool,
    enable_fallback: bool,
    certificate_type: Option<CertificateType>,
    min_tls: Option<TlsVersion>,
    max_tls: Option<TlsVersion>,
    ppk: Option<PostQuantumKey>,
    mtu: Option<u16>,
}

impl Ikev2Config {
    /// An IKEv2 configuration for `server` (host name or address),
    /// expecting the server to identify as `remote_id`.
    pub fn builder(
        server: impl Into<String>,
        remote_id: impl Into<String>,
        auth: Ikev2Auth,
    ) -> Ikev2ConfigBuilder {
        Ikev2ConfigBuilder(Self {
            server: server.into(),
            remote_id: remote_id.into(),
            local_id: None,
            auth,
            server_root_ca: None,
            server_certificate_issuer: None,
            server_certificate_name: None,
            ike_proposal: None,
            child_proposal: None,
            dead_peer_detection: DeadPeerDetection::Medium,
            enable_pfs: false,
            disable_mobike: false,
            revocation_check: false,
            strict_revocation_check: false,
            disable_redirect: false,
            use_internal_ip_subnet: false,
            enable_fallback: false,
            certificate_type: None,
            min_tls: None,
            max_tls: None,
            ppk: None,
            mtu: None,
        })
    }

    #[must_use]
    pub fn server(&self) -> &str {
        &self.server
    }

    #[must_use]
    pub fn remote_id(&self) -> &str {
        &self.remote_id
    }

    #[must_use]
    pub fn local_id(&self) -> Option<&str> {
        self.local_id.as_deref()
    }

    #[must_use]
    pub const fn auth(&self) -> &Ikev2Auth {
        &self.auth
    }

    #[must_use]
    pub const fn mtu(&self) -> Option<u16> {
        self.mtu
    }
}

/// Builder of [`Ikev2Config`]; [`build`](Self::build) validates.
#[derive(Debug, Clone)]
#[must_use]
pub struct Ikev2ConfigBuilder(Ikev2Config);

impl Ikev2ConfigBuilder {
    /// Local IKE identity (an IP address, `user@domain`, an X.500 name
    /// such as `CN=client` or a host name). Android requires one: without it, the user name
    /// of [`Ikev2Auth::UsernamePassword`] is used, and other methods fail
    /// at install on Android with
    /// [`SystemVpnError::InvalidProfile`](crate::system_vpn::SystemVpnError::InvalidProfile).
    pub fn local_id(mut self, id: impl Into<String>) -> Self {
        self.0.local_id = Some(id.into());
        self
    }

    /// Android: DER X.509 root the server certificate must chain to
    /// (`serverRootCa`); the system trust store when unset. iOS cannot
    /// take a root per profile (install it with a configuration profile):
    /// a set root answers `Unsupported` there.
    pub fn server_root_ca(mut self, der: impl Into<Vec<u8>>) -> Self {
        self.0.server_root_ca = Some(der.into());
        self
    }

    /// iOS `serverCertificateIssuerCommonName`. Ignored on Android.
    pub fn server_certificate_issuer(mut self, common_name: impl Into<String>) -> Self {
        self.0.server_certificate_issuer = Some(common_name.into());
        self
    }

    /// iOS `serverCertificateCommonName`. Ignored on Android.
    pub fn server_certificate_name(mut self, common_name: impl Into<String>) -> Self {
        self.0.server_certificate_name = Some(common_name.into());
        self
    }

    /// IKE SA proposal; see [`SecurityAssociation`] for Android.
    pub const fn ike_proposal(mut self, proposal: SecurityAssociation) -> Self {
        self.0.ike_proposal = Some(proposal);
        self
    }

    /// Child (ESP) SA proposal; see [`SecurityAssociation`] for Android.
    pub const fn child_proposal(mut self, proposal: SecurityAssociation) -> Self {
        self.0.child_proposal = Some(proposal);
        self
    }

    /// Dead peer detection (default medium): iOS `deadPeerDetectionRate`;
    /// Android 13+ DPD delay (none: disabled, low 30 min, medium 10 min,
    /// high 1 min; Android before 13 keeps its default).
    pub const fn dead_peer_detection(mut self, rate: DeadPeerDetection) -> Self {
        self.0.dead_peer_detection = rate;
        self
    }

    /// iOS `enablePFS`. Ignored on Android.
    pub const fn enable_pfs(mut self, enable: bool) -> Self {
        self.0.enable_pfs = enable;
        self
    }

    /// iOS `disableMOBIKE`. Ignored on Android.
    pub const fn disable_mobike(mut self, disable: bool) -> Self {
        self.0.disable_mobike = disable;
        self
    }

    /// iOS `enableRevocationCheck`. Ignored on Android.
    pub const fn revocation_check(mut self, enable: bool) -> Self {
        self.0.revocation_check = enable;
        self
    }

    /// iOS `strictRevocationCheck`: fail when the revocation status cannot
    /// be determined. Ignored on Android.
    pub const fn strict_revocation_check(mut self, strict: bool) -> Self {
        self.0.strict_revocation_check = strict;
        self
    }

    /// iOS `disableRedirect`: refuse IKEv2 redirects (RFC 5685). Ignored
    /// on Android.
    pub const fn disable_redirect(mut self, disable: bool) -> Self {
        self.0.disable_redirect = disable;
        self
    }

    /// iOS `useConfigurationAttributeInternalIPSubnet`: route the internal
    /// subnet the server assigns. Ignored on Android.
    pub const fn use_internal_ip_subnet(mut self, enable: bool) -> Self {
        self.0.use_internal_ip_subnet = enable;
        self
    }

    /// iOS 13+ `enableFallback`: keep the tunnel over cellular when Wi-Fi
    /// is poor (Wi-Fi Assist). Ignored on Android.
    pub const fn enable_fallback(mut self, enable: bool) -> Self {
        self.0.enable_fallback = enable;
        self
    }

    /// iOS `certificateType` of [`Ikev2Auth::Certificate`]. Ignored on
    /// Android.
    pub const fn certificate_type(mut self, certificate_type: CertificateType) -> Self {
        self.0.certificate_type = Some(certificate_type);
        self
    }

    /// iOS 11+ `minimumTLSVersion` / `maximumTLSVersion` for EAP-TLS;
    /// `None` keeps the system default. Ignored on Android.
    pub const fn tls_versions(mut self, min: Option<TlsVersion>, max: Option<TlsVersion>) -> Self {
        self.0.min_tls = min;
        self.0.max_tls = max;
        self
    }

    /// iOS 18+ post-quantum pre-shared key (`ppkConfiguration`). Older iOS
    /// and Android answer `Unsupported` at install.
    pub fn post_quantum_key(mut self, ppk: PostQuantumKey) -> Self {
        self.0.ppk = Some(ppk);
        self
    }

    /// Largest tunnel MTU (iOS 14+ `mtu`; Android `setMaxMtu`). At
    /// least [`MIN_MTU`].
    pub const fn mtu(mut self, mtu: u16) -> Self {
        self.0.mtu = Some(mtu);
        self
    }

    /// # Errors
    /// [`ConfigError`] naming the first invalid field.
    pub fn build(self) -> Result<Ikev2Config, ConfigError> {
        let config = self.0;
        if config.server.trim().is_empty() {
            return Err(ConfigError::EmptyServer);
        }
        if config.remote_id.trim().is_empty() {
            return Err(ConfigError::EmptyRemoteId);
        }
        if config
            .local_id
            .as_deref()
            .is_some_and(|id| id.trim().is_empty())
        {
            return Err(ConfigError::EmptyLocalId);
        }
        validate_ikev2_auth(&config.auth)?;
        if config.server_root_ca.as_ref().is_some_and(Vec::is_empty) {
            return Err(ConfigError::EmptyCertificate);
        }
        if let Some(ppk) = &config.ppk {
            if ppk.identifier.trim().is_empty() {
                return Err(ConfigError::EmptyPpkIdentifier);
            }
            if ppk.key.is_empty() {
                return Err(ConfigError::EmptySecret);
            }
        }
        if let (Some(min), Some(max)) = (config.min_tls, config.max_tls)
            && min > max
        {
            return Err(ConfigError::TlsRange { min, max });
        }
        if let Some(mtu) = config.mtu
            && mtu < MIN_MTU
        {
            return Err(ConfigError::MtuTooSmall { mtu });
        }
        for proposal in [config.ike_proposal, config.child_proposal]
            .into_iter()
            .flatten()
        {
            if !(10..=1440).contains(&proposal.lifetime_minutes) {
                return Err(ConfigError::LifetimeOutOfRange {
                    minutes: proposal.lifetime_minutes,
                });
            }
        }
        Ok(config)
    }
}

fn validate_ikev2_auth(auth: &Ikev2Auth) -> Result<(), ConfigError> {
    match auth {
        Ikev2Auth::SharedSecret(secret) if secret.is_empty() => Err(ConfigError::EmptySecret),
        Ikev2Auth::UsernamePassword(credentials) => credentials.validate(),
        Ikev2Auth::Certificate(identity) if identity.is_empty() => {
            Err(ConfigError::EmptyCertificate)
        }
        Ikev2Auth::SharedSecret(_) | Ikev2Auth::Certificate(_) => Ok(()),
    }
}

/// Android takes the password as a `String`.
fn validate_password(password: &Secret) -> Result<(), ConfigError> {
    match password {
        Secret::Value(bytes) if bytes.is_empty() => Err(ConfigError::EmptySecret),
        Secret::Value(bytes) if std::str::from_utf8(bytes).is_err() => {
            Err(ConfigError::PasswordNotUtf8)
        }
        Secret::KeychainRef(bytes) if bytes.is_empty() => Err(ConfigError::EmptySecret),
        Secret::Value(_) | Secret::KeychainRef(_) => Ok(()),
    }
}

/// How the client authenticates to an IKEv1 (Cisco IPsec) server.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum IpSecAuth {
    /// Group shared secret, optionally with the group name as local id.
    SharedSecret(Secret),
    Certificate(Identity),
}

/// An IKEv1 "IPsec" configuration (iOS `NEVPNProtocolIPSec` only;
/// Android has no app API for it). Built with [`IpSecConfig::builder`].
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IpSecConfig {
    server: String,
    auth: IpSecAuth,
    local_id: Option<String>,
    remote_id: Option<String>,
    /// XAUTH user name and password (`useExtendedAuthentication`).
    xauth: Option<Credentials>,
}

impl IpSecConfig {
    pub fn builder(server: impl Into<String>, auth: IpSecAuth) -> IpSecConfigBuilder {
        IpSecConfigBuilder(Self {
            server: server.into(),
            auth,
            local_id: None,
            remote_id: None,
            xauth: None,
        })
    }

    #[must_use]
    pub fn server(&self) -> &str {
        &self.server
    }

    #[must_use]
    pub const fn auth(&self) -> &IpSecAuth {
        &self.auth
    }
}

/// Builder of [`IpSecConfig`]; [`build`](Self::build) validates.
#[derive(Debug, Clone)]
#[must_use]
pub struct IpSecConfigBuilder(IpSecConfig);

impl IpSecConfigBuilder {
    /// `localIdentifier` (the group name for Cisco servers).
    pub fn local_id(mut self, id: impl Into<String>) -> Self {
        self.0.local_id = Some(id.into());
        self
    }

    /// `remoteIdentifier`.
    pub fn remote_id(mut self, id: impl Into<String>) -> Self {
        self.0.remote_id = Some(id.into());
        self
    }

    /// XAUTH with `username` and `password`.
    pub fn xauth(mut self, credentials: Credentials) -> Self {
        self.0.xauth = Some(credentials);
        self
    }

    /// # Errors
    /// [`ConfigError`] naming the first invalid field.
    pub fn build(self) -> Result<IpSecConfig, ConfigError> {
        let config = self.0;
        if config.server.trim().is_empty() {
            return Err(ConfigError::EmptyServer);
        }
        match &config.auth {
            IpSecAuth::SharedSecret(secret) if secret.is_empty() => {
                return Err(ConfigError::EmptySecret);
            }
            IpSecAuth::Certificate(identity) if identity.is_empty() => {
                return Err(ConfigError::EmptyCertificate);
            }
            IpSecAuth::SharedSecret(_) | IpSecAuth::Certificate(_) => {}
        }
        if let Some(xauth) = &config.xauth {
            xauth.validate()?;
        }
        Ok(config)
    }
}

/// The protocol of a [`SystemVpnProfile`].
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum VpnProtocol {
    /// iOS and Android 11+.
    Ikev2(Ikev2Config),
    /// iOS only.
    IpSec(IpSecConfig),
}

/// Routing and network options. Each field names the platforms that
/// honour it; the others ignore it.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one independent OS switch per flag"
)]
pub struct NetworkOptions {
    /// iOS 14+ `includeAllNetworks`: everything goes through the tunnel,
    /// nothing leaks while it is down.
    pub include_all_networks: bool,
    /// iOS 14.2+ `excludeLocalNetworks`; Android 13+
    /// `setLocalRoutesExcluded` (needs [`Self::bypassable`] there).
    pub exclude_local_networks: bool,
    /// iOS `disconnectOnSleep`.
    pub disconnect_on_sleep: bool,
    /// Android `setBypassable`: apps may opt out of the VPN.
    pub bypassable: bool,
    /// Android `setMetered` (the platform default is metered).
    pub metered: bool,
    /// Android 13+ `setRequiresInternetValidation`.
    pub requires_internet_validation: bool,
    /// iOS 14.2+ `enforceRoutes`: the tunnel's routes win over local
    /// interface routes.
    pub enforce_routes: bool,
    /// iOS 16.4+ `excludeCellularServices` (default `true`): with
    /// `include_all_networks`, cellular services (`VoLTE`, MMS, …) bypass
    /// the tunnel.
    pub exclude_cellular_services: bool,
    /// iOS 16.4+ `excludeAPNs` (default `true`): with
    /// `include_all_networks`, push notifications bypass the tunnel.
    pub exclude_apns: bool,
    /// iOS 17.4+ `excludeDeviceCommunication` (default `true`): with
    /// `include_all_networks`, traffic with paired devices (Watch,
    /// `CarPlay`, Xcode) bypasses the tunnel.
    pub exclude_device_communication: bool,
}

impl Default for NetworkOptions {
    /// The platform defaults: Android VPNs are metered; iOS keeps cellular
    /// services, push and device communication out of a full tunnel.
    fn default() -> Self {
        Self {
            include_all_networks: false,
            exclude_local_networks: false,
            disconnect_on_sleep: false,
            bypassable: false,
            metered: true,
            requires_internet_validation: false,
            enforce_routes: false,
            exclude_cellular_services: true,
            exclude_apns: true,
            exclude_device_communication: true,
        }
    }
}

/// The VPN configuration the OS installs and runs: iOS `NEVPNManager`
/// (the app's "personal VPN"), Android's provisioned platform VPN
/// profile. One per app on both platforms; installing again replaces it.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SystemVpnProfile {
    /// Name shown in the system VPN settings (iOS `localizedDescription`;
    /// Android shows the app's name).
    pub name: String,
    pub protocol: VpnProtocol,
    pub network: NetworkOptions,
}

impl SystemVpnProfile {
    /// A profile named `name` running `protocol` with default options.
    #[must_use]
    pub fn new(name: impl Into<String>, protocol: VpnProtocol) -> Self {
        Self {
            name: name.into(),
            protocol,
            network: NetworkOptions::default(),
        }
    }

    /// Replace the network options.
    #[must_use]
    pub const fn network(mut self, network: NetworkOptions) -> Self {
        self.network = network;
        self
    }
}

impl From<Ikev2Config> for VpnProtocol {
    fn from(config: Ikev2Config) -> Self {
        Self::Ikev2(config)
    }
}

impl From<IpSecConfig> for VpnProtocol {
    fn from(config: IpSecConfig) -> Self {
        Self::IpSec(config)
    }
}

/// An invalid profile field, caught before anything reaches the OS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    EmptyServer,
    EmptyRemoteId,
    EmptyLocalId,
    EmptyUsername,
    EmptySecret,
    /// Android takes passwords as text.
    PasswordNotUtf8,
    EmptyCertificate,
    MtuTooSmall {
        mtu: u16,
    },
    /// iOS accepts SA lifetimes of 10 to 1440 minutes.
    LifetimeOutOfRange {
        minutes: u32,
    },
    /// A post-quantum key without an identifier.
    EmptyPpkIdentifier,
    /// The minimum TLS version is above the maximum.
    TlsRange {
        min: TlsVersion,
        max: TlsVersion,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyServer => f.write_str("the server address is empty"),
            Self::EmptyRemoteId => f.write_str("the remote identity is empty"),
            Self::EmptyLocalId => f.write_str("the local identity is empty"),
            Self::EmptyUsername => f.write_str("the user name is empty"),
            Self::EmptySecret => f.write_str("the secret is empty"),
            Self::PasswordNotUtf8 => f.write_str("the password is not UTF-8 text"),
            Self::EmptyCertificate => f.write_str("the certificate or identity is empty"),
            Self::MtuTooSmall { mtu } => write!(f, "MTU {mtu} is below {MIN_MTU}"),
            Self::LifetimeOutOfRange { minutes } => {
                write!(f, "SA lifetime of {minutes} minutes is outside 10..=1440")
            }
            Self::EmptyPpkIdentifier => f.write_str("the post-quantum key identifier is empty"),
            Self::TlsRange { min, max } => {
                write!(
                    f,
                    "minimum TLS version {min:?} is above the maximum {max:?}"
                )
            }
        }
    }
}

impl std::error::Error for ConfigError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn psk() -> Ikev2Auth {
        Ikev2Auth::SharedSecret(Secret::Value(b"k".to_vec()))
    }

    #[test]
    fn valid_ikev2_builds() {
        let config = Ikev2Config::builder("vpn.example.com", "vpn.example.com", psk())
            .local_id("client")
            .mtu(1400)
            .build()
            .unwrap();
        assert_eq!(config.server(), "vpn.example.com");
        assert_eq!(config.local_id(), Some("client"));
    }

    #[test]
    fn ikev2_rejects_bad_fields() {
        let err = |b: Ikev2ConfigBuilder| b.build().unwrap_err();
        assert_eq!(
            err(Ikev2Config::builder(" ", "id", psk())),
            ConfigError::EmptyServer
        );
        assert_eq!(
            err(Ikev2Config::builder("s", "", psk())),
            ConfigError::EmptyRemoteId
        );
        assert_eq!(
            err(Ikev2Config::builder("s", "id", psk()).mtu(1000)),
            ConfigError::MtuTooSmall { mtu: 1000 }
        );
        let empty = Ikev2Auth::SharedSecret(Secret::Value(Vec::new()));
        assert_eq!(
            err(Ikev2Config::builder("s", "id", empty)),
            ConfigError::EmptySecret
        );
        let not_utf8 =
            Ikev2Auth::UsernamePassword(Credentials::new("u", Secret::Value(vec![0xff])));
        assert_eq!(
            err(Ikev2Config::builder("s", "id", not_utf8)),
            ConfigError::PasswordNotUtf8
        );
        let proposal = SecurityAssociation {
            encryption: Encryption::Aes256Gcm,
            integrity: Integrity::Sha256,
            dh_group: DhGroup::Group19,
            lifetime_minutes: 5,
        };
        assert_eq!(
            err(Ikev2Config::builder("s", "id", psk()).ike_proposal(proposal)),
            ConfigError::LifetimeOutOfRange { minutes: 5 }
        );
    }

    #[test]
    fn ipsec_checks_xauth() {
        let auth = IpSecAuth::SharedSecret(Secret::text("group"));
        assert_eq!(
            IpSecConfig::builder("s", auth.clone())
                .xauth(Credentials::new("", Secret::text("p")))
                .build()
                .unwrap_err(),
            ConfigError::EmptyUsername
        );
        assert!(
            IpSecConfig::builder("s", auth)
                .xauth(Credentials::new("u", Secret::text("p")))
                .build()
                .is_ok()
        );
    }

    #[test]
    fn secrets_never_print() {
        let printed = format!("{:?}", Secret::text("hunter2"));
        assert!(!printed.contains("hunter2"));
        let printed = format!(
            "{:?}",
            Identity::Pkcs12(Pkcs12Archive {
                data: vec![1],
                password: "pw".into()
            })
        );
        assert!(!printed.contains("pw"));
    }
}
