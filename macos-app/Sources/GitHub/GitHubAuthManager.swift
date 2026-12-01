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
    @Published private(set) var signOutError: String?

    private let oauthClient: GitHubOAuthClient
    private let tokenStore: GitHubTokenStore
    private let defaults: UserDefaults
    private let resolvedClientID: String?
    private var signInTask: Task<Void, Never>?
    /// Monotonic counter incremented on every auth lifecycle transition so stale async
    /// restore/sign-in tasks cannot overwrite a newer attempt or clear a newer task handle.
    private var sessionGeneration: UInt64 = 0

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
        let generation = advanceGeneration()
        guard let token = try? tokenStore.loadToken(for: host), !token.isEmpty else {
            guard generation == sessionGeneration else { return }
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
            guard generation == sessionGeneration else { return }
            saveCachedAccount(freshAccount)
            state = .signedIn(freshAccount)
        } catch GitHubAuthError.invalidToken {
            guard generation == sessionGeneration else { return }
            try? tokenStore.deleteToken(for: host)
            clearCachedAccount()
            state = .signedOut
        } catch {
            // Keep the cached signed-in state when offline or temporarily unreachable.
        }
    }

    /// Starts the GitHub OAuth Device Flow (same org-compatible OAuth App flow as Tower/Fork).
    func startDeviceFlow(scopes: [String] = GitHubOAuthClient.defaultScopes) {
        signOutError = nil
        signInTask?.cancel()
        signInTask = nil
        let generation = advanceGeneration()

        guard let clientID = resolvedClientID, !clientID.isEmpty else {
            state = .failed(GitHubAuthError.missingClientID.localizedDescription)
            return
        }

        state = .requestingCode
        signInTask = Task { [weak self] in
            await self?.runDeviceFlow(clientID: clientID, scopes: scopes, generation: generation)
        }
    }

    /// Cancels an in-progress Device Flow sign-in.
    func cancelSignIn() {
        signOutError = nil
        _ = advanceGeneration()
        signInTask?.cancel()
        signInTask = nil
        if !isSignedIn {
            state = .signedOut
        }
    }

    /// Signs in using a Personal Access Token (Classic or Fine-Grained) as a fallback for
    /// local development or orgs with strict OAuth policies.
    func signInWithPersonalAccessToken(_ rawToken: String, host: String = defaultHost) async {
        signOutError = nil
        signInTask?.cancel()
        signInTask = nil
        let generation = advanceGeneration()

        let token = rawToken.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !token.isEmpty else {
            state = .failed("Enter a GitHub personal access token.")
            return
        }

        state = .verifyingToken
        do {
            let verifiedAccount = try await oauthClient.fetchAuthenticatedUser(token: token, host: host)
            guard generation == sessionGeneration else { return }
            try tokenStore.saveToken(token, for: host)
            saveCachedAccount(verifiedAccount)
            state = .signedIn(verifiedAccount)
        } catch is CancellationError {
            guard generation == sessionGeneration else { return }
            state = .signedOut
        } catch {
            guard generation == sessionGeneration else { return }
            state = .failed(error.localizedDescription)
        }
    }

    /// Removes the stored token from Keychain and clears the signed-in account.
    /// If Keychain deletion fails, surfaces the error and preserves the signed-in state
    /// so the UI accurately reflects that the credential is still stored.
    func signOut(host: String = defaultHost) {
        signOutError = nil
        _ = advanceGeneration()
        signInTask?.cancel()
        signInTask = nil

        do {
            try tokenStore.deleteToken(for: host)
        } catch {
            signOutError = error.localizedDescription
            return
        }

        clearCachedAccount()
        state = .signedOut
    }

    // MARK: - Private helpers

    @discardableResult
    private func advanceGeneration() -> UInt64 {
        sessionGeneration &+= 1
        return sessionGeneration
    }

    private func runDeviceFlow(clientID: String, scopes: [String], generation: UInt64) async {
        defer {
            if generation == sessionGeneration {
                signInTask = nil
            }
        }
        do {
            let code = try await oauthClient.requestDeviceCode(clientID: clientID, scopes: scopes)
            try Task.checkCancellation()
            guard generation == sessionGeneration else { return }
            state = .awaitingAuthorization(code)

            let token = try await oauthClient.pollForAccessToken(clientID: clientID, deviceCode: code)
            try Task.checkCancellation()
            guard generation == sessionGeneration else { return }
            state = .verifyingToken

            let account = try await oauthClient.fetchAuthenticatedUser(
                token: token.accessToken,
                host: Self.defaultHost
            )
            try Task.checkCancellation()
            guard generation == sessionGeneration else { return }
            try tokenStore.saveToken(token.accessToken, for: Self.defaultHost)
            saveCachedAccount(account)
            state = .signedIn(account)
        } catch is CancellationError {
            guard generation == sessionGeneration else { return }
            if !isSignedIn {
                state = .signedOut
            }
        } catch {
            guard generation == sessionGeneration else { return }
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
