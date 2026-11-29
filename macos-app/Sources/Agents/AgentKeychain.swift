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
    /// How an item is added. Replaced by tests, to make a save fail.
    var addItem: (CFDictionary) -> OSStatus = { SecItemAdd($0, nil) }
    /// How an item's attributes are changed. Replaced by tests in the same way.
    var updateItem: (CFDictionary, CFDictionary) -> OSStatus = { SecItemUpdate($0, $1) }

    private func account(_ profileID: String, _ name: String) -> String { "\(profileID)/\(name)" }

    /// Where a new value waits while it replaces an old one: the same account under a service
    /// of its own. A variable's name is only ever part of the account, so no name typed in a
    /// profile can reach another variable's pending item.
    private var pendingService: String { service + ".pending" }

    private func query(_ account: String, in service: String) -> [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
    }

    func secret(profileID: String, name: String) throws -> String? {
        let account = account(profileID, name)
        return try read(account, in: service) ?? read(account, in: pendingService)
    }

    private func read(_ account: String, in service: String) throws -> String? {
        var request = query(account, in: service)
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
        let account = account(profileID, name)
        return exists(account, in: service) || exists(account, in: pendingService)
    }

    private func exists(_ account: String, in service: String) -> Bool {
        // Attributes only, no data: this finds the item without reading the secret.
        var request = query(account, in: service)
        request[kSecReturnAttributes as String] = true
        request[kSecMatchLimit as String] = kSecMatchLimitOne
        return SecItemCopyMatching(request as CFDictionary, nil) == errSecSuccess
    }

    /// Saving replaces the item rather than updating its value. An update keeps the old list of
    /// apps that may read the item, so a key saved again after an app update would still not be
    /// readable without asking.
    ///
    /// The new item is added under the pending service before the old one is deleted, so a save
    /// that fails leaves the old value, and there is no moment with neither.
    func setSecret(_ value: String?, profileID: String, name: String) throws {
        let account = account(profileID, name)
        guard let value, !value.isEmpty else {
            try delete(account, in: pendingService)
            try delete(account, in: service)
            return
        }
        // A pending item beside the real one was left by a save that did not finish. On its
        // own it is the saved value, and is moved into place before it is replaced.
        if exists(account, in: pendingService) {
            if exists(account, in: service) {
                try delete(account, in: pendingService)
            } else {
                try moveIntoPlace(account)
            }
        }
        var add = query(account, in: pendingService)
        add[kSecValueData as String] = Data(value.utf8)
        let added = addItem(add as CFDictionary)
        if added != errSecSuccess { throw AgentKeychainError(status: added) }
        do {
            try delete(account, in: service)
        } catch {
            try? delete(account, in: pendingService)
            throw error
        }
        // If this fails the new value stays pending, where it is still read.
        try? moveIntoPlace(account)
    }

    private func delete(_ account: String, in service: String) throws {
        let status = SecItemDelete(query(account, in: service) as CFDictionary)
        if status != errSecSuccess && status != errSecItemNotFound { throw AgentKeychainError(status: status) }
    }

    private func moveIntoPlace(_ account: String) throws {
        let change = [kSecAttrService as String: service]
        let status = updateItem(query(account, in: pendingService) as CFDictionary, change as CFDictionary)
        if status != errSecSuccess { throw AgentKeychainError(status: status) }
    }

    func removeSecrets(profileID: String) throws {
        try removeSecrets(profileID: profileID, in: pendingService)
        try removeSecrets(profileID: profileID, in: service)
    }

    private func removeSecrets(profileID: String, in service: String) throws {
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
            try delete(account, in: service)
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
