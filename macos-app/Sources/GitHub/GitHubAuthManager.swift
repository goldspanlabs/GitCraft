import Foundation

/// Coordinates GitHub authentication (OAuth Device Flow + Personal Access Token fallback),
/// Keychain storage, and cached account state for the app.
@MainActor
final class GitHubAuthManager: ObservableObject {
    enum State: Equatable {
        case signedOut
        case requestingCode
        case awaitingAuthorization(GitHubDeviceCode)
        case verifyingToken
        case signedIn(GitHubAccount)
        case failed(String)
    }

    static let defaultHost = "github.com"
    static let defaultClientID = "Ov23lipKnnPaaq74z33k"
    static let clientIDEnvironmentKey = "GITCRAFT_GITHUB_CLIENT_ID"
    static let clientIDInfoPlistKey = "GitHubOAuthClientID"
    private static let cachedAccountKey = "githubCachedAccount"

    static let shared = GitHubAuthManager()

    @Published private(set) var state: State = .signedOut

    private let oauthClient: GitHubOAuthClient
    private let tokenStore: GitHubTokenStore
    private let defaults: UserDefaults
    private let resolvedClientID: String?
    private var signInTask: Task<Void, Never>?

    init(
        clientID: String? = nil,
        oauthClient: GitHubOAuthClient = GitHubOAuthClient(),
        tokenStore: GitHubTokenStore = KeychainGitHubTokenStore(),
        defaults: UserDefaults = .standard
    ) {
        self.oauthClient = oauthClient
        self.tokenStore = tokenStore
        self.defaults = defaults
        self.resolvedClientID = Self.resolveClientID(explicit: clientID)

        if let cached = loadCachedAccount(), (try? tokenStore.loadToken(for: cached.host)) != nil {
            self.state = .signedIn(cached)
        }
    }

    /// True when a GitHub OAuth App client ID is available for Device Flow sign-in.
    var isOAuthConfigured: Bool {
        guard let id = resolvedClientID else { return false }
        return !id.isEmpty
    }

    var account: GitHubAccount? {
        if case .signedIn(let account) = state {
            return account
        }
        return nil
    }

    var isSignedIn: Bool {
        account != nil
    }

    /// Returns the stored token for `host`, or `nil` if not signed in.
    nonisolated func currentToken(for host: String = defaultHost) -> String? {
        try? tokenStore.loadToken(for: host)
    }

    /// Loads any persisted token from Keychain and refreshes account info from GitHub.
    /// If GitHub returns 401, clears the stale session; transient network errors preserve
    /// the cached account so offline launches stay signed in.
    func restoreSession(host: String = defaultHost) async {
        guard let token = try? tokenStore.loadToken(for: host), !token.isEmpty else {
            clearCachedAccount()
            if case .signedIn = state {
                state = .signedOut
            }
            return
        }

        if let cached = loadCachedAccount(), cached.host == host.lowercased() {
            state = .signedIn(cached)
        }

        do {
            let freshAccount = try await oauthClient.fetchAuthenticatedUser(token: token, host: host)
            saveCachedAccount(freshAccount)
            state = .signedIn(freshAccount)
        } catch GitHubAuthError.invalidToken {
            try? tokenStore.deleteToken(for: host)
            clearCachedAccount()
            state = .signedOut
        } catch {
            // Keep the cached signed-in state when offline or temporarily unreachable.
        }
    }

    /// Starts the GitHub OAuth Device Flow (same org-compatible OAuth App flow as Tower/Fork).
    func startDeviceFlow(scopes: [String] = GitHubOAuthClient.defaultScopes) {
        signInTask?.cancel()
        guard let clientID = resolvedClientID, !clientID.isEmpty else {
            state = .failed(GitHubAuthError.missingClientID.localizedDescription)
            return
        }

        state = .requestingCode
        signInTask = Task { [weak self] in
            await self?.runDeviceFlow(clientID: clientID, scopes: scopes)
        }
    }

    /// Cancels an in-progress Device Flow sign-in.
    func cancelSignIn() {
        signInTask?.cancel()
        signInTask = nil
        if !isSignedIn {
            state = .signedOut
        }
    }

    /// Signs in using a Personal Access Token (Classic or Fine-Grained) as a fallback for
    /// local development or orgs with strict OAuth policies.
    func signInWithPersonalAccessToken(_ rawToken: String, host: String = defaultHost) async {
        signInTask?.cancel()
        signInTask = nil

        let token = rawToken.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !token.isEmpty else {
            state = .failed("Enter a GitHub personal access token.")
            return
        }

        state = .verifyingToken
        do {
            let verifiedAccount = try await oauthClient.fetchAuthenticatedUser(token: token, host: host)
            try tokenStore.saveToken(token, for: host)
            saveCachedAccount(verifiedAccount)
            state = .signedIn(verifiedAccount)
        } catch is CancellationError {
            state = .signedOut
        } catch {
            state = .failed(error.localizedDescription)
        }
    }

    /// Removes the stored token from Keychain and clears the signed-in account.
    func signOut(host: String = defaultHost) {
        signInTask?.cancel()
        signInTask = nil
        try? tokenStore.deleteToken(for: host)
        clearCachedAccount()
        state = .signedOut
    }

    // MARK: - Private helpers

    private func runDeviceFlow(clientID: String, scopes: [String]) async {
        defer { signInTask = nil }
        do {
            let code = try await oauthClient.requestDeviceCode(clientID: clientID, scopes: scopes)
            try Task.checkCancellation()
            state = .awaitingAuthorization(code)

            let token = try await oauthClient.pollForAccessToken(clientID: clientID, deviceCode: code)
            try Task.checkCancellation()
            state = .verifyingToken

            let account = try await oauthClient.fetchAuthenticatedUser(
                token: token.accessToken,
                host: Self.defaultHost
            )
            try Task.checkCancellation()
            try tokenStore.saveToken(token.accessToken, for: Self.defaultHost)
            saveCachedAccount(account)
            state = .signedIn(account)
        } catch is CancellationError {
            if !isSignedIn {
                state = .signedOut
            }
        } catch {
            state = .failed(error.localizedDescription)
        }
    }

    private func loadCachedAccount() -> GitHubAccount? {
        defaults.data(forKey: Self.cachedAccountKey)
            .flatMap { try? JSONDecoder().decode(GitHubAccount.self, from: $0) }
    }

    private func saveCachedAccount(_ account: GitHubAccount) {
        if let encoded = try? JSONEncoder().encode(account) {
            defaults.set(encoded, forKey: Self.cachedAccountKey)
        }
    }

    private func clearCachedAccount() {
        defaults.removeObject(forKey: Self.cachedAccountKey)
    }

    private static func resolveClientID(explicit: String?) -> String? {
        let candidates: [String?] = [
            explicit,
            ProcessInfo.processInfo.environment[clientIDEnvironmentKey],
            Bundle.main.object(forInfoDictionaryKey: clientIDInfoPlistKey) as? String,
            defaultClientID,
        ]
        for candidate in candidates {
            if let trimmed = candidate?.trimmingCharacters(in: .whitespacesAndNewlines), !trimmed.isEmpty {
                return trimmed
            }
        }
        return nil
    }
}
