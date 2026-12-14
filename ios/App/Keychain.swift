import Foundation
import Security

// Only the app opens the node. The extensions have no keychain access group.
final class Keychain: SecretStoreCallback {
    private func query(_ key: String) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword,
         kSecAttrService as String: "day.killjoy.ios.node",
         kSecAttrAccount as String: key]
    }

    private func check(_ result: OSStatus) throws {
        guard result == errSecSuccess else {
            throw SecretStoreError.Failed(message: "Device keys are unavailable.")
        }
    }

    func get(key: String) throws -> Data? {
        var search = query(key)
        search[kSecReturnData as String] = true
        var result: CFTypeRef?
        let status = SecItemCopyMatching(search as CFDictionary, &result)
        if status == errSecItemNotFound { return nil }
        try check(status)
        guard let data = result as? Data else {
            throw SecretStoreError.Failed(message: "Cannot read a device key.")
        }
        return data
    }

    func set(key: String, value: Data) throws {
        let search = query(key)
        let fields: [String: Any] = [
            kSecValueData as String: value,
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        ]
        let status = SecItemUpdate(search as CFDictionary, fields as CFDictionary)
        if status == errSecItemNotFound {
            try check(SecItemAdd(search.merging(fields) { _, new in new } as CFDictionary, nil))
        } else {
            try check(status)
        }
    }

    func delete(key: String) throws {
        let status = SecItemDelete(query(key) as CFDictionary)
        if status != errSecItemNotFound { try check(status) }
    }
}
