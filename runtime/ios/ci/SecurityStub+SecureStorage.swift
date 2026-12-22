// Keychain surface `istmo-secure-storage` uses beyond SecurityStub.swift.

import Foundation

public let errSecInteractionNotAllowed: OSStatus = -25308
public let errSecMissingEntitlement: OSStatus = -34018

public let kSecReturnData: String = "r_Data"

public func SecItemUpdate(_ query: CFDictionary, _ attributesToUpdate: CFDictionary) -> OSStatus {
    errSecSuccess
}
