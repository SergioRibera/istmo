// Stand-in for the keychain item API plugin natives use (`SecItemAdd`,
// `SecItemCopyMatching`, `SecItemDelete` and their attribute keys). The
// keys are `CFString` on Apple platforms, where code writes
// `kSecClass as String`; `String` here keeps that cast valid.

import Foundation

public typealias OSStatus = Int32

public let errSecSuccess: OSStatus = 0
public let errSecItemNotFound: OSStatus = -25300
public let errSecDuplicateItem: OSStatus = -25299

public let kSecClass: String = "class"
public let kSecClassGenericPassword: String = "genp"
public let kSecAttrService: String = "svce"
public let kSecAttrAccount: String = "acct"
public let kSecAttrAccessible: String = "pdmn"
public let kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly: String = "cku"
public let kSecValueData: String = "v_Data"
public let kSecReturnPersistentRef: String = "r_PersistentRef"
public let kSecMatchLimit: String = "m_Limit"
public let kSecMatchLimitOne: String = "m_LimitOne"

public func SecItemAdd(_ attributes: CFDictionary, _ result: UnsafeMutablePointer<CFTypeRef?>?) -> OSStatus {
    errSecSuccess
}

public func SecItemCopyMatching(_ query: CFDictionary, _ result: UnsafeMutablePointer<CFTypeRef?>?) -> OSStatus {
    errSecItemNotFound
}

public func SecItemDelete(_ query: CFDictionary) -> OSStatus {
    errSecSuccess
}
