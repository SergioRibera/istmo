import Foundation
import IstmoRuntime
import NetworkExtension
import Security

/// Reference iOS backend for `istmo.vpn.system`: the app's personal VPN
/// (`NEVPNManager.shared()`) running the OS's own IKEv2 or IKEv1 client.
///
/// Needs the *Personal VPN* capability
/// (`com.apple.developer.networking.vpn.api` = `allow-vpn`), which the
/// plugin's `App.entitlements.fragment` adds. Saving the profile the first
/// time shows the system "Add VPN Configurations" prompt.
public final class SystemVpnBackendImpl: SystemVpnBackend, Sendable {

    public init() {}

    private var manager: NEVPNManager { NEVPNManager.shared() }

    public func capabilities() async throws -> SystemVpn.SystemVpnCapabilities {
        var disconnectCause = false
        if #available(iOS 16.0, macOS 13.0, *) { disconnectCause = true }
        var excludeLocalNetworks = false
        if #available(iOS 14.2, macOS 10.15, *) { excludeLocalNetworks = true }
        var postQuantumKey = false
        if #available(iOS 18.0, macOS 15.0, *) { postQuantumKey = true }
        return SystemVpn.SystemVpnCapabilities(
            ikev2: true, ipsec: true, onDemand: true, state: true,
            disconnectCause: disconnectCause, excludeLocalNetworks: excludeLocalNetworks,
            ikeSessionOptions: true, postQuantumKey: postQuantumKey
        )
    }

    public func install(profile: SystemVpn.SystemVpnProfile) async throws -> SystemVpn.SystemVpnConsent {
        let manager = try await loaded()
        let proto: NEVPNProtocol
        switch profile.protocol {
        case .ikev2(let config): proto = try Self.ikev2(config)
        case .ipSec(let config): proto = try Self.ipsec(config)
        }
        try Self.apply(profile.network, to: proto)
        manager.protocolConfiguration = proto
        manager.localizedDescription = profile.name
        manager.isEnabled = true
        do {
            try await manager.saveToPreferences()
        } catch {
            if Self.isPermissionDenied(error) { return .denied }
            throw Self.platformError(error)
        }
        // A saved configuration must be loaded again before it connects.
        _ = try await loaded()
        return .granted
    }

    public func start() async throws -> String? {
        let manager = try await loaded()
        guard manager.protocolConfiguration != nil else { throw SystemVpn.SystemVpnError.notInstalled }
        if !manager.isEnabled {
            // Another VPN configuration became the active one.
            manager.isEnabled = true
            do {
                try await manager.saveToPreferences()
                try await manager.loadFromPreferences()
            } catch {
                throw Self.platformError(error)
            }
        }
        do {
            try manager.connection.startVPNTunnel()
        } catch {
            throw Self.platformError(error)
        }
        return nil
    }

    public func stop() async throws {
        let manager = try await loaded()
        manager.connection.stopVPNTunnel()
    }

    public func remove() async throws {
        let manager = try await loaded()
        if manager.protocolConfiguration != nil {
            do {
                try await manager.removeFromPreferences()
            } catch {
                throw Self.platformError(error)
            }
        }
        SystemVpnKeychain.deleteAll()
    }

    public func state() async throws -> SystemVpn.SystemVpnState {
        let manager = try await loaded()
        guard manager.protocolConfiguration != nil else {
            return SystemVpn.SystemVpnState(status: .notInstalled, session: nil, alwaysOn: nil, lockdown: nil, cause: nil)
        }
        let status = Self.status(manager.connection.status)
        var cause: SystemVpn.SystemVpnDisconnectCause?
        if status == .disconnected, #available(iOS 16.0, macOS 13.0, *) {
            do {
                try await manager.connection.fetchLastDisconnectError()
            } catch {
                cause = Self.cause(error)
            }
        }
        return SystemVpn.SystemVpnState(status: status, session: nil, alwaysOn: nil, lockdown: nil, cause: cause)
    }

    public func states() -> AsyncThrowingStream<SystemVpn.SystemVpnState, Error> {
        AsyncThrowingStream { continuation in
            let publish: @Sendable () -> Void = { [weak self] in
                Task {
                    guard let self, let state = try? await self.state() else { return }
                    continuation.yield(state)
                }
            }
            let center = NotificationCenter.default
            // The tokens only go back to `removeObserver`, which any thread
            // may call.
            nonisolated(unsafe) let status = center.addObserver(
                forName: .NEVPNStatusDidChange, object: nil, queue: nil
            ) { _ in publish() }
            nonisolated(unsafe) let config = center.addObserver(
                forName: .NEVPNConfigurationChange, object: nil, queue: nil
            ) { _ in publish() }
            publish()
            continuation.onTermination = { _ in
                NotificationCenter.default.removeObserver(status)
                NotificationCenter.default.removeObserver(config)
            }
        }
    }

    public func set_on_demand(on_demand: SystemVpn.OnDemand) async throws {
        let manager = try await loaded()
        guard manager.protocolConfiguration != nil else { throw SystemVpn.SystemVpnError.notInstalled }
        manager.onDemandRules = try on_demand.rules.map(Self.rule)
        manager.isOnDemandEnabled = on_demand.enabled
        do {
            try await manager.saveToPreferences()
            try await manager.loadFromPreferences()
        } catch {
            throw Self.platformError(error)
        }
    }

    // MARK: - Manager

    private func loaded() async throws -> NEVPNManager {
        let manager = self.manager
        do {
            try await manager.loadFromPreferences()
        } catch {
            throw Self.platformError(error)
        }
        return manager
    }

    // MARK: - Protocols

    static func ikev2(_ config: SystemVpn.Ikev2Config) throws -> NEVPNProtocolIKEv2 {
        let proto = NEVPNProtocolIKEv2()
        proto.serverAddress = config.server
        proto.remoteIdentifier = config.remoteId
        proto.localIdentifier = config.localId
        if config.serverRootCa != nil {
            throw SystemVpn.SystemVpnError.unsupported(
                "a per-profile server root CA; install it on the device with a configuration profile"
            )
        }
        proto.serverCertificateIssuerCommonName = config.serverCertificateIssuer
        proto.serverCertificateCommonName = config.serverCertificateName
        switch config.auth {
        case .sharedSecret(let secret):
            proto.authenticationMethod = .sharedSecret
            proto.sharedSecretReference = try SystemVpnKeychain.reference(secret, account: "ikev2.shared-secret")
        case .usernamePassword(let credentials):
            // EAP: the server proves itself with its certificate.
            proto.authenticationMethod = .none
            proto.useExtendedAuthentication = true
            proto.username = credentials.username
            proto.passwordReference = try SystemVpnKeychain.reference(credentials.password, account: "ikev2.password")
        case .certificate(let identity):
            proto.authenticationMethod = .certificate
            try Self.apply(identity, to: proto)
        }
        if let ike = config.ikeProposal { Self.apply(ike, to: proto.ikeSecurityAssociationParameters) }
        if let child = config.childProposal { Self.apply(child, to: proto.childSecurityAssociationParameters) }
        switch config.deadPeerDetection {
        case .none: proto.deadPeerDetectionRate = .none
        case .low: proto.deadPeerDetectionRate = .low
        case .medium: proto.deadPeerDetectionRate = .medium
        case .high: proto.deadPeerDetectionRate = .high
        }
        proto.enablePFS = config.enablePfs
        proto.disableMOBIKE = config.disableMobike
        proto.enableRevocationCheck = config.revocationCheck
        proto.strictRevocationCheck = config.strictRevocationCheck
        proto.disableRedirect = config.disableRedirect
        proto.useConfigurationAttributeInternalIPSubnet = config.useInternalIpSubnet
        if let certificateType = config.certificateType {
            proto.certificateType = try Self.certificateType(certificateType)
        }
        if let min = config.minTls { proto.minimumTLSVersion = Self.tlsVersion(min) }
        if let max = config.maxTls { proto.maximumTLSVersion = Self.tlsVersion(max) }
        if config.enableFallback {
            #if os(iOS)
            if #available(iOS 13.0, *) {
                proto.enableFallback = true
            } else {
                throw SystemVpn.SystemVpnError.unsupported("enableFallback needs iOS 13")
            }
            #else
            throw SystemVpn.SystemVpnError.unsupported("enableFallback is iOS only")
            #endif
        }
        if let ppk = config.ppk {
            guard #available(iOS 18.0, macOS 15.0, *) else {
                throw SystemVpn.SystemVpnError.unsupported("a post-quantum pre-shared key needs iOS 18")
            }
            let reference = try SystemVpnKeychain.reference(ppk.key, account: "ikev2.ppk")
            let configuration = NEVPNIKEv2PPKConfiguration(identifier: ppk.identifier, keychainReference: reference)
            configuration.isMandatory = ppk.mandatory
            proto.ppkConfiguration = configuration
        }
        if let mtu = config.mtu {
            guard #available(iOS 14.0, macOS 11.0, *) else {
                throw SystemVpn.SystemVpnError.unsupported("a tunnel MTU needs iOS 14")
            }
            proto.mtu = Int(mtu)
        }
        return proto
    }

    static func certificateType(_ type: SystemVpn.CertificateType) throws -> NEVPNIKEv2CertificateType {
        switch type {
        case .rsa: return .RSA
        case .ecdsa256: return .ECDSA256
        case .ecdsa384: return .ECDSA384
        case .ecdsa521: return .ECDSA521
        case .ed25519:
            guard #available(iOS 13.0, macOS 10.15, *) else {
                throw SystemVpn.SystemVpnError.unsupported("Ed25519 certificates need iOS 13")
            }
            return .ed25519
        case .rsaPss:
            guard #available(iOS 17.0, macOS 14.0, *) else {
                throw SystemVpn.SystemVpnError.unsupported("RSA-PSS certificates need iOS 17")
            }
            return .RSAPSS
        }
    }

    static func tlsVersion(_ version: SystemVpn.TlsVersion) -> NEVPNIKEv2TLSVersion {
        switch version {
        case .tls10: return .version1_0
        case .tls11: return .version1_1
        case .tls12: return .version1_2
        }
    }

    static func ipsec(_ config: SystemVpn.IpSecConfig) throws -> NEVPNProtocolIPSec {
        let proto = NEVPNProtocolIPSec()
        proto.serverAddress = config.server
        proto.localIdentifier = config.localId
        proto.remoteIdentifier = config.remoteId
        switch config.auth {
        case .sharedSecret(let secret):
            proto.authenticationMethod = .sharedSecret
            proto.sharedSecretReference = try SystemVpnKeychain.reference(secret, account: "ipsec.shared-secret")
        case .certificate(let identity):
            proto.authenticationMethod = .certificate
            try Self.apply(identity, to: proto)
        }
        if let xauth = config.xauth {
            proto.useExtendedAuthentication = true
            proto.username = xauth.username
            proto.passwordReference = try SystemVpnKeychain.reference(xauth.password, account: "ipsec.password")
        }
        return proto
    }

    static func apply(_ identity: SystemVpn.Identity, to proto: NEVPNProtocol) throws {
        switch identity {
        case .pkcs12(let archive):
            proto.identityData = archive.data
            proto.identityDataPassword = archive.password
        case .keychainRef(let reference):
            proto.identityReference = reference
        case .androidKeyChain:
            throw SystemVpn.SystemVpnError.unsupported("Android KeyChain aliases; use a PKCS#12 or a keychain reference")
        }
    }

    /// Each switch is set where the OS has it; a value other than the OS
    /// default on an older OS answers `unsupported`.
    static func apply(_ network: SystemVpn.NetworkOptions, to proto: NEVPNProtocol) throws {
        proto.disconnectOnSleep = network.disconnectOnSleep
        proto.includeAllNetworks = network.includeAllNetworks
        if #available(iOS 14.2, macOS 10.15, *) {
            proto.excludeLocalNetworks = network.excludeLocalNetworks
        } else if network.excludeLocalNetworks {
            throw SystemVpn.SystemVpnError.unsupported("excludeLocalNetworks needs iOS 14.2")
        }
        if #available(iOS 14.2, macOS 11.0, *) {
            proto.enforceRoutes = network.enforceRoutes
        } else if network.enforceRoutes {
            throw SystemVpn.SystemVpnError.unsupported("enforceRoutes needs iOS 14.2")
        }
        if #available(iOS 16.4, macOS 13.3, *) {
            proto.excludeCellularServices = network.excludeCellularServices
            proto.excludeAPNs = network.excludeApns
        } else if !network.excludeCellularServices || !network.excludeApns {
            throw SystemVpn.SystemVpnError.unsupported(
                "routing cellular services or push notifications through the VPN needs iOS 16.4"
            )
        }
        if #available(iOS 17.4, macOS 14.4, *) {
            proto.excludeDeviceCommunication = network.excludeDeviceCommunication
        } else if !network.excludeDeviceCommunication {
            throw SystemVpn.SystemVpnError.unsupported(
                "routing device communication through the VPN needs iOS 17.4"
            )
        }
    }

    static func apply(
        _ proposal: SystemVpn.SecurityAssociation,
        to params: NEVPNIKEv2SecurityAssociationParameters
    ) {
        switch proposal.encryption {
        case .aes128Cbc: params.encryptionAlgorithm = .algorithmAES128
        case .aes256Cbc: params.encryptionAlgorithm = .algorithmAES256
        case .aes128Gcm: params.encryptionAlgorithm = .algorithmAES128GCM
        case .aes256Gcm: params.encryptionAlgorithm = .algorithmAES256GCM
        case .chaCha20Poly1305: params.encryptionAlgorithm = .algorithmChaCha20Poly1305
        }
        switch proposal.integrity {
        case .sha256: params.integrityAlgorithm = .SHA256
        case .sha384: params.integrityAlgorithm = .SHA384
        case .sha512: params.integrityAlgorithm = .SHA512
        }
        switch proposal.dhGroup {
        case .group14: params.diffieHellmanGroup = .group14
        case .group19: params.diffieHellmanGroup = .group19
        case .group20: params.diffieHellmanGroup = .group20
        case .group21: params.diffieHellmanGroup = .group21
        case .group31: params.diffieHellmanGroup = .group31
        }
        params.lifetimeMinutes = Int32(proposal.lifetimeMinutes)
    }

    // MARK: - Status

    static func status(_ status: NEVPNStatus) -> SystemVpn.SystemVpnStatus {
        switch status {
        case .invalid: return .notInstalled
        case .disconnected: return .disconnected
        case .connecting: return .connecting
        case .connected: return .connected
        case .reasserting: return .reasserting
        case .disconnecting: return .disconnecting
        @unknown default: return .unknown
        }
    }

    /// `fetchLastDisconnectError` reports `NEVPNConnectionErrorDomain` codes.
    @available(iOS 16.0, macOS 13.0, *)
    static func cause(_ error: Error) -> SystemVpn.SystemVpnDisconnectCause {
        let error = error as NSError
        guard error.domain == NEVPNConnectionErrorDomain,
              let code = NEVPNConnectionError(rawValue: error.code)
        else {
            return .failed(SystemVpn.Failure(kind: .other(error.localizedDescription), recoverable: false))
        }
        let kind: SystemVpn.FailureKind
        switch code {
        case .authenticationFailed: kind = .authenticationFailed
        case .clientCertificateInvalid, .clientCertificateNotYetValid, .clientCertificateExpired,
             .serverCertificateInvalid, .serverCertificateNotYetValid, .serverCertificateExpired:
            kind = .certificateInvalid
        case .serverAddressResolutionFailed: kind = .unknownHost
        case .serverNotResponding, .serverDead: kind = .timeout
        case .noNetworkAvailable, .unrecoverableNetworkChange: kind = .networkLost
        default: kind = .other(error.localizedDescription)
        }
        return .failed(SystemVpn.Failure(kind: kind, recoverable: false))
    }

    static func rule(_ rule: SystemVpn.OnDemandRule) throws -> NEOnDemandRule {
        let made: NEOnDemandRule
        switch rule.action {
        case .connect: made = NEOnDemandRuleConnect()
        case .disconnect: made = NEOnDemandRuleDisconnect()
        case .ignore: made = NEOnDemandRuleIgnore()
        case .evaluateConnection(let rules):
            let evaluate = NEOnDemandRuleEvaluateConnection()
            evaluate.connectionRules = try rules.map(Self.connectionRule)
            made = evaluate
        }
        switch rule.interface {
        case .any: made.interfaceTypeMatch = .any
        case .wifi: made.interfaceTypeMatch = .wiFi
        case .cellular:
            #if os(iOS)
            made.interfaceTypeMatch = .cellular
            #else
            throw SystemVpn.SystemVpnError.unsupported("cellular on-demand rules are iOS only")
            #endif
        case .ethernet:
            #if os(macOS)
            made.interfaceTypeMatch = .ethernet
            #else
            throw SystemVpn.SystemVpnError.unsupported("Ethernet on-demand rules are macOS only")
            #endif
        }
        made.ssidMatch = rule.ssids.isEmpty ? nil : rule.ssids
        made.dnsSearchDomainMatch = rule.dnsDomains.isEmpty ? nil : rule.dnsDomains
        made.dnsServerAddressMatch = rule.dnsServers.isEmpty ? nil : rule.dnsServers
        made.probeURL = try rule.probeUrl.map(Self.ruleUrl)
        return made
    }

    static func connectionRule(_ rule: SystemVpn.EvaluateConnectionRule) throws -> NEEvaluateConnectionRule {
        let action: NEEvaluateConnectionRuleAction
        switch rule.action {
        case .connectIfNeeded: action = .connectIfNeeded
        case .neverConnect: action = .neverConnect
        }
        let made = NEEvaluateConnectionRule(matchDomains: rule.domains, andAction: action)
        made.useDNSServers = rule.dnsServers.isEmpty ? nil : rule.dnsServers
        made.probeURL = try rule.probeUrl.map(Self.ruleUrl)
        return made
    }

    private static func ruleUrl(_ text: String) throws -> URL {
        guard let url = URL(string: text) else {
            throw SystemVpn.SystemVpnError.invalidProfile("not a URL: \(text)")
        }
        return url
    }

    /// The person declined the "Add VPN Configurations" prompt.
    static func isPermissionDenied(_ error: Error) -> Bool {
        let error = error as NSError
        return error.domain == NEVPNErrorDomain
            && error.code == NEVPNError.Code.configurationReadWriteFailed.rawValue
    }

    static func platformError(_ error: Error) -> SystemVpn.SystemVpnError {
        let nsError = error as NSError
        if nsError.domain == NEVPNErrorDomain, nsError.code == NEVPNError.Code.configurationInvalid.rawValue {
            return .invalidProfile(error.localizedDescription)
        }
        return .platform(error.localizedDescription)
    }
}

/// The secrets `NEVPNProtocol` takes only as persistent keychain
/// references: one generic password item per role, replaced on every
/// install and deleted with the profile.
enum SystemVpnKeychain {
    static let service = "istmo.vpn.system"

    static func reference(_ secret: SystemVpn.Secret, account: String) throws -> Data {
        switch secret {
        case .keychainRef(let reference):
            return reference
        case .value(let value):
            return try store(value, account: account)
        }
    }

    static func store(_ value: Data, account: String) throws -> Data {
        let identity: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        _ = SecItemDelete(identity as CFDictionary)
        var attributes = identity
        attributes[kSecValueData as String] = value
        // The VPN agent reads it while the device is locked (on-demand).
        attributes[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        attributes[kSecReturnPersistentRef as String] = true
        var result: CFTypeRef?
        let status = SecItemAdd(attributes as CFDictionary, &result)
        guard status == errSecSuccess, let reference = result as? Data else {
            throw SystemVpn.SystemVpnError.platform("keychain item not stored (OSStatus \(status))")
        }
        return reference
    }

    static func deleteAll() {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
        ]
        _ = SecItemDelete(query as CFDictionary)
    }
}
