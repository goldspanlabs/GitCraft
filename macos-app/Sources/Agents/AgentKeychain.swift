import Foundation
import Security

/// Where secret profile values are kept. The real one is the Keychain; tests use memory.
protocol AgentSecretStore {
    /// The saved value, or nil when none is saved. Any other failure (access denied, a locked
    /// Keychain) is thrown, so a key that exists is never mistaken for one that does not.
    func secret(profileID: String, name: String) throws -> String?
    /// Whether a secret is saved, without reading its value. The Agents pane asks this just by
    /// being open, and reading the value could make the Keychain prompt.
    func hasSecret(profileID: String, name: String) -> Bool
    func setSecret(_ value: String?, profileID: String, name: String) throws
    func removeSecrets(profileID: String) throws
}

struct AgentKeychainError: Error, LocalizedError {
    let status: OSStatus
    var errorDescription: String? {
        (SecCopyErrorMessageString(status, nil) as String?) ?? "Keychain error \(status)."
    }
}

/// Generic-password items in the login Keychain, one per profile variable. The core never
/// stores these: the app reads them when a run starts and passes them with that run only.
///
/// The app is not sandboxed or signed with a team identity, so the items are in the file-based
/// login Keychain. It ignores `kSecAttrAccessible`; the items are protected by the Keychain's
/// lock and by each item's list of apps that may read it. An ad-hoc signed build is a new app
/// to that list, so after an update the first read asks the person for permission.
struct AgentKeychain: AgentSecretStore {
    var service = "GitCraft.agent-secrets"

    private func account(_ profileID: String, _ name: String) -> String { "\(profileID)/\(name)" }

    private func query(_ account: String) -> [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
    }

    func secret(profileID: String, name: String) throws -> String? {
        var request = query(account(profileID, name))
        request[kSecReturnData as String] = true
        request[kSecMatchLimit as String] = kSecMatchLimitOne
        var item: CFTypeRef?
        let status = SecItemCopyMatching(request as CFDictionary, &item)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess else { throw AgentKeychainError(status: status) }
        guard let data = item as? Data else { return nil }
        return String(data: data, encoding: .utf8)
    }

    func hasSecret(profileID: String, name: String) -> Bool {
        // Attributes only, no data: this finds the item without reading the secret.
        var request = query(account(profileID, name))
        request[kSecReturnAttributes as String] = true
        request[kSecMatchLimit as String] = kSecMatchLimitOne
        return SecItemCopyMatching(request as CFDictionary, nil) == errSecSuccess
    }

    /// Saving replaces the item rather than updating it. An update keeps the old list of apps
    /// that may read the item, so a key saved again after an app update would still not be
    /// readable without asking.
    func setSecret(_ value: String?, profileID: String, name: String) throws {
        let base = query(account(profileID, name))
        let deleted = SecItemDelete(base as CFDictionary)
        if deleted != errSecSuccess && deleted != errSecItemNotFound { throw AgentKeychainError(status: deleted) }
        guard let value, !value.isEmpty else { return }
        var add = base
        add[kSecValueData as String] = Data(value.utf8)
        let added = SecItemAdd(add as CFDictionary, nil)
        if added != errSecSuccess { throw AgentKeychainError(status: added) }
    }

    func removeSecrets(profileID: String) throws {
        // Account names start with the profile id, so match them all by listing.
        var request: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecReturnAttributes as String: true,
            kSecMatchLimit as String: kSecMatchLimitAll,
        ]
        request[kSecReturnData as String] = false
        var items: CFTypeRef?
        let listed = SecItemCopyMatching(request as CFDictionary, &items)
        if listed == errSecItemNotFound { return }
        guard listed == errSecSuccess else { throw AgentKeychainError(status: listed) }
        guard let rows = items as? [[String: Any]] else { return }
        for row in rows {
            guard let account = row[kSecAttrAccount as String] as? String,
                  account.hasPrefix(profileID + "/")
            else { continue }
            let status = SecItemDelete(query(account) as CFDictionary)
            if status != errSecSuccess && status != errSecItemNotFound { throw AgentKeychainError(status: status) }
        }
    }
}

/// For tests.
final class InMemoryAgentSecretStore: AgentSecretStore {
    private var values: [String: String] = [:]

    func secret(profileID: String, name: String) throws -> String? { values["\(profileID)/\(name)"] }

    func hasSecret(profileID: String, name: String) -> Bool { values["\(profileID)/\(name)"] != nil }

    func setSecret(_ value: String?, profileID: String, name: String) throws {
        let key = "\(profileID)/\(name)"
        if let value, !value.isEmpty { values[key] = value } else { values.removeValue(forKey: key) }
    }

    func removeSecrets(profileID: String) throws {
        values = values.filter { !$0.key.hasPrefix(profileID + "/") }
    }
}
