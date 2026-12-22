import Foundation
import IstmoRuntime
import Security

/// Reference backend for `istmo.secure_storage` on top of the keychain.
///
/// Each value is a generic-password item: service
/// `dev.istmo.secure_storage.<namespace>`, account `<key>`, accessible
/// `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly` (readable in the
/// background once the device was unlocked after a restart, never
/// synchronised to iCloud nor restored onto another device). Before that
/// first unlock the keychain answers `errSecInteractionNotAllowed`, which
/// becomes `SecureStorageError.locked`. No call shows UI.
///
/// Items belong to the app's default keychain access group, so another
/// app sees them only through a shared group the app sets up itself.
public final class SecureStorageBackendImpl: SecureStorageBackend {
    /// Mirrors `istmo_secure_storage::MAX_NAME_LEN`.
    public static let maxNameLength = 64
    /// Mirrors `istmo_secure_storage::MAX_VALUE_BYTES`.
    public static let maxValueBytes = 16 * 1024

    private static let servicePrefix = "dev.istmo.secure_storage."
    private static let probeService = "dev.istmo.secure_storage-probe"

    public init() {}

    /// Mirrors `istmo_secure_storage::is_valid_name`.
    public static func isValidName(_ name: String) -> Bool {
        let bytes = Array(name.utf8)
        guard !bytes.isEmpty, bytes.count <= maxNameLength, bytes.first != UInt8(ascii: ".") else {
            return false
        }
        return bytes.allSatisfy { byte in
            (byte >= UInt8(ascii: "a") && byte <= UInt8(ascii: "z"))
                || (byte >= UInt8(ascii: "A") && byte <= UInt8(ascii: "Z"))
                || (byte >= UInt8(ascii: "0") && byte <= UInt8(ascii: "9"))
                || byte == UInt8(ascii: ".") || byte == UInt8(ascii: "_") || byte == UInt8(ascii: "-")
        }
    }

    public func availability() async throws -> SecureStorage.StorageAvailability {
        var query = Self.query(service: Self.probeService)
        query[kSecReturnData as String] = true
        var result: CFTypeRef?
        switch SecItemCopyMatching(query as CFDictionary, &result) {
        case errSecSuccess, errSecItemNotFound:
            return .available
        case errSecInteractionNotAllowed:
            return .locked
        case let status:
            return .unavailable("keychain OSStatus \(status)")
        }
    }

    public func get(
        namespace: SecureStorage.Namespace, key: SecureStorage.SecretKey
    ) async throws -> SecureStorage.SecretValue? {
        var query = try Self.item(namespace, key)
        query[kSecReturnData as String] = true
        var result: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecItemNotFound {
            return nil
        }
        try Self.check(status)
        guard let data = result as? Data else {
            throw SecureStorage.SecureStorageError.backend("keychain returned no data")
        }
        return SecureStorage.SecretValue(bytes: data)
    }

    public func set(
        namespace: SecureStorage.Namespace, key: SecureStorage.SecretKey,
        value: SecureStorage.SecretValue
    ) async throws {
        let query = try Self.item(namespace, key)
        guard value.bytes.count <= Self.maxValueBytes else {
            throw SecureStorage.SecureStorageError.valueTooLarge
        }
        let changes: [String: Any] = [kSecValueData as String: value.bytes]
        var status = SecItemUpdate(query as CFDictionary, changes as CFDictionary)
        if status == errSecItemNotFound {
            var attributes = query
            attributes[kSecValueData as String] = value.bytes
            attributes[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
            status = SecItemAdd(attributes as CFDictionary, nil)
            if status == errSecDuplicateItem {
                // Added by another task between the update and the add.
                status = SecItemUpdate(query as CFDictionary, changes as CFDictionary)
            }
        }
        try Self.check(status)
    }

    public func delete(namespace: SecureStorage.Namespace, key: SecureStorage.SecretKey) async throws {
        try Self.remove(Self.item(namespace, key))
    }

    public func clear(namespace: SecureStorage.Namespace) async throws {
        try Self.remove(Self.query(service: Self.service(namespace)))
    }

    private static func service(_ namespace: SecureStorage.Namespace) throws -> String {
        guard isValidName(namespace.value) else {
            throw SecureStorage.SecureStorageError.invalidNamespace
        }
        return servicePrefix + namespace.value
    }

    private static func query(service: String) -> [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
        ]
    }

    private static func item(
        _ namespace: SecureStorage.Namespace, _ key: SecureStorage.SecretKey
    ) throws -> [String: Any] {
        var query = query(service: try service(namespace))
        guard isValidName(key.value) else {
            throw SecureStorage.SecureStorageError.invalidKey
        }
        query[kSecAttrAccount as String] = key.value
        return query
    }

    /// Delete every matching item; nothing to delete is success.
    private static func remove(_ query: [String: Any]) throws {
        let status = SecItemDelete(query as CFDictionary)
        if status != errSecItemNotFound {
            try check(status)
        }
    }

    private static func check(_ status: OSStatus) throws {
        switch status {
        case errSecSuccess:
            return
        case errSecInteractionNotAllowed:
            throw SecureStorage.SecureStorageError.locked
        case errSecMissingEntitlement:
            throw SecureStorage.SecureStorageError.unavailable("keychain entitlement missing")
        default:
            throw SecureStorage.SecureStorageError.backend("keychain OSStatus \(status)")
        }
    }
}
