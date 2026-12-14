// NetworkExtension surface of the personal VPN (`NEVPNManager.shared()`
// with the OS's IKEv2 / IKEv1 clients), used by the system-vpn backend.

import Foundation

public extension NEVPNManager {
    static func shared() -> NEVPNManager { NEVPNManager() }
}

public extension NEVPNConnection {
    func startVPNTunnel() throws {}
}

public extension Notification.Name {
    static let NEVPNConfigurationChange = Notification.Name("NEVPNConfigurationChangeNotification")
}

public let NEVPNConnectionErrorDomain: String = "NEVPNConnectionErrorDomain"

public enum NEVPNConnectionError: Int, Sendable {
    case overslept = 1, noNetworkAvailable, unrecoverableNetworkChange, configurationFailed
    case serverAddressResolutionFailed, serverNotResponding, serverDead, authenticationFailed
    case clientCertificateInvalid, clientCertificateNotYetValid, clientCertificateExpired
    case pluginFailed, configurationNotFound, pluginDisabled, negotiationFailed, serverDisconnected
    case serverCertificateInvalid, serverCertificateNotYetValid, serverCertificateExpired
}

/// The base protocol's identity properties, as computed properties: the
/// shared stub declares the class itself.
public extension NEVPNProtocol {
    var identityData: Data? { get { nil } set {} }
    var identityDataPassword: String? { get { nil } set {} }
}

public enum NEVPNIKEAuthenticationMethod: Int, Sendable {
    case none = 0, certificate, sharedSecret
}

open class NEVPNProtocolIPSec: NEVPNProtocol {
    open var authenticationMethod: NEVPNIKEAuthenticationMethod = .none
    open var useExtendedAuthentication: Bool = false
    open var sharedSecretReference: Data?
    open var localIdentifier: String?
    open var remoteIdentifier: String?
}

public enum NEVPNIKEv2EncryptionAlgorithm: Int, Sendable {
    case algorithmDES = 1, algorithm3DES, algorithmAES128, algorithmAES256
    case algorithmAES128GCM, algorithmAES256GCM, algorithmChaCha20Poly1305
}

public enum NEVPNIKEv2IntegrityAlgorithm: Int, Sendable {
    case SHA96 = 1, SHA160, SHA256, SHA384, SHA512
}

public enum NEVPNIKEv2DiffieHellmanGroup: Int, Sendable {
    case groupInvalid = 0, group1, group2, group5
    case group14 = 14, group15, group16, group17, group18, group19, group20, group21
    case group31 = 31, group32
}

public enum NEVPNIKEv2DeadPeerDetectionRate: Int, Sendable {
    case none = 0, low, medium, high
}

open class NEVPNIKEv2SecurityAssociationParameters: NSObject {
    open var encryptionAlgorithm: NEVPNIKEv2EncryptionAlgorithm = .algorithmAES256
    open var integrityAlgorithm: NEVPNIKEv2IntegrityAlgorithm = .SHA256
    open var diffieHellmanGroup: NEVPNIKEv2DiffieHellmanGroup = .group14
    open var lifetimeMinutes: Int32 = 1440
}

public enum NEVPNIKEv2CertificateType: Int, Sendable {
    case RSA = 1, ECDSA256, ECDSA384, ECDSA521
    @available(iOS 13.0, macOS 10.15, *)
    case ed25519
    @available(iOS 17.0, macOS 14.0, *)
    case RSAPSS
}

public enum NEVPNIKEv2TLSVersion: Int, Sendable {
    case versionDefault = 0, version1_0, version1_1, version1_2
}

@available(iOS 18.0, macOS 15.0, *)
open class NEVPNIKEv2PPKConfiguration: NSObject {
    public init(identifier: String, keychainReference: Data) {
        self.identifier = identifier
        self.keychainReference = keychainReference
    }
    public let identifier: String
    public let keychainReference: Data
    open var isMandatory: Bool = true
}

open class NEVPNProtocolIKEv2: NEVPNProtocolIPSec {
    open var ikeSecurityAssociationParameters: NEVPNIKEv2SecurityAssociationParameters {
        NEVPNIKEv2SecurityAssociationParameters()
    }
    open var childSecurityAssociationParameters: NEVPNIKEv2SecurityAssociationParameters {
        NEVPNIKEv2SecurityAssociationParameters()
    }
    open var deadPeerDetectionRate: NEVPNIKEv2DeadPeerDetectionRate = .medium
    open var serverCertificateIssuerCommonName: String?
    open var serverCertificateCommonName: String?
    open var disableMOBIKE: Bool = false
    open var enablePFS: Bool = false
    open var enableRevocationCheck: Bool = false
    open var strictRevocationCheck: Bool = false
    open var disableRedirect: Bool = false
    open var useConfigurationAttributeInternalIPSubnet: Bool = false
    open var certificateType: NEVPNIKEv2CertificateType = .RSA
    open var minimumTLSVersion: NEVPNIKEv2TLSVersion = .versionDefault
    open var maximumTLSVersion: NEVPNIKEv2TLSVersion = .versionDefault
    @available(iOS 13.0, *)
    @available(macOS, unavailable)
    open var enableFallback: Bool { get { false } set {} }
    @available(iOS 18.0, macOS 15.0, *)
    open var ppkConfiguration: NEVPNIKEv2PPKConfiguration? { get { nil } set {} }
    @available(iOS 14.0, macOS 11.0, *)
    open var mtu: Int { get { 0 } set {} }
}
