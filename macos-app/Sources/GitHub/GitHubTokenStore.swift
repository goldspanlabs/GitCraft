import Foundation
import Security

/// Persistence boundary for GitHub access tokens so tests can swap in an in-memory store.
protocol GitHubTokenStore: Sendable {
    func loadToken(for host: String) throws -> String?
    func saveToken(_ token: String, for host: String) throws
    func deleteToken(for host: String) throws
}

enum GitHubKeychainError: LocalizedError, Equatable {
    case unexpectedStatus(OSStatus)
    case invalidData

    var errorDescription: String? {
        switch self {
        case .unexpectedStatus(let status):
            if let message = SecCopyErrorMessageString(status, nil) as String? {
                return "Keychain error: \(message) (\(status))."
            }
            return "Keychain error (\(status))."
        case .invalidData:
            return "The saved GitHub token in Keychain could not be read."
        }
    }
}

/// Stores GitHub OAuth / personal access tokens in the user's macOS Keychain, keyed by host.
final class KeychainGitHubTokenStore: GitHubTokenStore, @unchecked Sendable {
    static let defaultService = "com.goldspanlabs.gitcraft.github"

    private let service: String

    init(service: String = defaultService) {
        self.service = service
    }

    func loadToken(for host: String) throws -> String? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: host.lowercased(),
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecItemNotFound {
            return nil
        }
        guard status == errSecSuccess else {
            throw GitHubKeychainError.unexpectedStatus(status)
        }
        guard let data = result as? Data, let token = String(data: data, encoding: .utf8) else {
            throw GitHubKeychainError.invalidData
        }
        return token
    }

    func saveToken(_ token: String, for host: String) throws {
        let account = host.lowercased()
        let encoded = Data(token.utf8)

        let addQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecValueData as String: encoded,
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlock,
        ]
        let addStatus = SecItemAdd(addQuery as CFDictionary, nil)
        if addStatus == errSecSuccess {
            return
        }
        if addStatus == errSecDuplicateItem {
            let matchQuery: [String: Any] = [
                kSecClass as String: kSecClassGenericPassword,
                kSecAttrService as String: service,
                kSecAttrAccount as String: account,
            ]
            let updateAttributes: [String: Any] = [
                kSecValueData as String: encoded,
            ]
            let updateStatus = SecItemUpdate(matchQuery as CFDictionary, updateAttributes as CFDictionary)
            guard updateStatus == errSecSuccess else {
                throw GitHubKeychainError.unexpectedStatus(updateStatus)
            }
            return
        }
        throw GitHubKeychainError.unexpectedStatus(addStatus)
    }

    func deleteToken(for host: String) throws {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: host.lowercased(),
        ]
        let status = SecItemDelete(query as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else {
            throw GitHubKeychainError.unexpectedStatus(status)
        }
    }
}
