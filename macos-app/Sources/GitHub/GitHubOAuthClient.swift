import Foundation

enum GitHubAuthError: LocalizedError, Equatable {
    case missingClientID
    case invalidToken
    case codeExpired
    case accessDenied
    case oauthError(code: String, description: String?)
    case httpError(status: Int)
    case invalidResponse

    var errorDescription: String? {
        switch self {
        case .missingClientID:
            return "GitHub OAuth is not configured (missing GitHubOAuthClientID)."
        case .invalidToken:
            return "GitHub rejected the token. Check that it is valid and has not been revoked."
        case .codeExpired:
            return "The GitHub verification code expired. Start sign-in again to get a new code."
        case .accessDenied:
            return "GitHub sign-in was cancelled in the browser."
        case .oauthError(let code, let description):
            if let description, !description.isEmpty {
                return description
            }
            return "GitHub sign-in failed (\(code))."
        case .httpError(let status):
            return "GitHub answered with HTTP status \(status)."
        case .invalidResponse:
            return "GitHub returned an unexpected response."
        }
    }
}

/// Low-level client for GitHub's OAuth Device Authorization Flow (RFC 8628) and `/user` lookup.
/// No client secret is required, matching the OAuth App flow used by native Git clients.
final class GitHubOAuthClient: Sendable {
    typealias Fetch = @Sendable (URLRequest) async throws -> (Data, URLResponse)
    typealias Sleep = @Sendable (TimeInterval) async throws -> Void

    /// Scopes matching standard desktop GitHub clients (Tower/Fork):
    /// - `repo`: read/write pull requests and review comments on public and private repos (including orgs)
    /// - `read:user`: read the signed-in profile (`/user`)
    /// - `read:org`: read organization teams when requesting team reviewers
    static let defaultScopes = ["repo", "read:user", "read:org"]

    private static let deviceCodeURL = URL(string: "https://github.com/login/device/code")!
    private static let accessTokenURL = URL(string: "https://github.com/login/oauth/access_token")!
    private static let userURL = URL(string: "https://api.github.com/user")!
    private static let deviceGrantType = "urn:ietf:params:oauth:grant-type:device_code"

    private let fetch: Fetch
    private let sleep: Sleep
    private let now: @Sendable () -> Date

    init(
        fetch: @escaping Fetch = { try await URLSession.shared.data(for: $0) },
        sleep: @escaping Sleep = { seconds in
            try await Task.sleep(nanoseconds: UInt64(max(0, seconds) * 1_000_000_000))
        },
        now: @escaping @Sendable () -> Date = Date.init
    ) {
        self.fetch = fetch
        self.sleep = sleep
        self.now = now
    }

    /// Step 1 of Device Flow: request a short user code and verification URL.
    func requestDeviceCode(
        clientID: String,
        scopes: [String] = defaultScopes
    ) async throws -> GitHubDeviceCode {
        let trimmedID = clientID.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedID.isEmpty else { throw GitHubAuthError.missingClientID }

        let request = formRequest(
            url: Self.deviceCodeURL,
            fields: [
                ("client_id", trimmedID),
                ("scope", scopes.joined(separator: " ")),
            ]
        )
        let (data, response) = try await fetch(request)
        try validateHTTPStatus(response)

        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase

        if let errorResponse = try? decoder.decode(OAuthErrorResponse.self, from: data),
           let code = errorResponse.error, !code.isEmpty
        {
            throw GitHubAuthError.oauthError(code: code, description: errorResponse.errorDescription)
        }

        let payload = try decoder.decode(DeviceCodeResponse.self, from: data)
        guard let verificationURI = URL(string: payload.verificationUri),
              verificationURI.scheme == "https"
        else {
            throw GitHubAuthError.invalidResponse
        }

        return GitHubDeviceCode(
            deviceCode: payload.deviceCode,
            userCode: payload.userCode,
            verificationURI: verificationURI,
            expiresIn: payload.expiresIn,
            interval: max(1, payload.interval)
        )
    }

    /// Step 2 of Device Flow: poll GitHub's token endpoint until the user approves, denies,
    /// or the code expires.
    func pollForAccessToken(
        clientID: String,
        deviceCode: GitHubDeviceCode
    ) async throws -> GitHubOAuthToken {
        let trimmedID = clientID.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedID.isEmpty else { throw GitHubAuthError.missingClientID }

        var interval = TimeInterval(max(1, deviceCode.interval))
        let deadline = now().addingTimeInterval(TimeInterval(deviceCode.expiresIn))

        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase

        while true {
            try Task.checkCancellation()
            try await sleep(interval)
            try Task.checkCancellation()

            if now() >= deadline {
                throw GitHubAuthError.codeExpired
            }

            let request = formRequest(
                url: Self.accessTokenURL,
                fields: [
                    ("client_id", trimmedID),
                    ("device_code", deviceCode.deviceCode),
                    ("grant_type", Self.deviceGrantType),
                ]
            )
            let (data, response) = try await fetch(request)
            try validateHTTPStatus(response)

            let payload = try decoder.decode(TokenPollResponse.self, from: data)
            if let token = payload.accessToken, !token.isEmpty {
                return GitHubOAuthToken(
                    accessToken: token,
                    tokenType: payload.tokenType ?? "bearer",
                    scope: payload.scope ?? ""
                )
            }

            switch payload.error {
            case "authorization_pending":
                continue
            case "slow_down":
                if let serverInterval = payload.interval, serverInterval > 0 {
                    interval = TimeInterval(serverInterval)
                } else {
                    interval += 5
                }
                continue
            case "expired_token":
                throw GitHubAuthError.codeExpired
            case "access_denied":
                throw GitHubAuthError.accessDenied
            case .some(let code):
                throw GitHubAuthError.oauthError(code: code, description: payload.errorDescription)
            case .none:
                throw GitHubAuthError.invalidResponse
            }
        }
    }

    /// Fetches the authenticated user's profile to verify a token and display account info.
    func fetchAuthenticatedUser(token: String, host: String = "github.com") async throws -> GitHubAccount {
        let normalizedHost = host.lowercased()
        let url = try Self.userEndpointURL(for: normalizedHost)
        var request = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 15)
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        request.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept")
        request.setValue("2022-11-28", forHTTPHeaderField: "X-GitHub-Api-Version")
        request.setValue(Self.userAgent, forHTTPHeaderField: "User-Agent")

        let (data, response) = try await fetch(request)
        if let status = (response as? HTTPURLResponse)?.statusCode {
            if status == 401 {
                throw GitHubAuthError.invalidToken
            }
            if status != 200 {
                throw GitHubAuthError.httpError(status: status)
            }
        }

        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let user = try decoder.decode(AuthenticatedUserResponse.self, from: data)
        let avatarURL = user.avatarUrl.flatMap(URL.init(string:)).flatMap { $0.scheme == "https" ? $0 : nil }
        return GitHubAccount(
            login: user.login,
            name: user.name,
            avatarURL: avatarURL,
            host: normalizedHost
        )
    }

    private static func userEndpointURL(for normalizedHost: String) throws -> URL {
        if normalizedHost == "github.com" || normalizedHost.hasSuffix(".github.com") {
            return userURL
        }
        var components = URLComponents()
        components.scheme = "https"
        components.host = normalizedHost
        components.path = "/api/v3/user"
        guard let url = components.url else {
            throw GitHubAuthError.invalidResponse
        }
        return url
    }

    // MARK: - Private helpers

    static var userAgent: String {
        let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "dev"
        return "GitCraft/\(version)"
    }

    private func formRequest(url: URL, fields: [(String, String)]) -> URLRequest {
        var request = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 15)
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        request.setValue("application/x-www-form-urlencoded", forHTTPHeaderField: "Content-Type")
        request.setValue(Self.userAgent, forHTTPHeaderField: "User-Agent")

        var components = URLComponents()
        components.queryItems = fields.map { URLQueryItem(name: $0.0, value: $0.1) }
        request.httpBody = Data((components.percentEncodedQuery ?? "").utf8)
        return request
    }

    private func validateHTTPStatus(_ response: URLResponse) throws {
        if let status = (response as? HTTPURLResponse)?.statusCode, !(200..<300).contains(status) {
            throw GitHubAuthError.httpError(status: status)
        }
    }

    private struct DeviceCodeResponse: Decodable {
        let deviceCode: String
        let userCode: String
        let verificationUri: String
        let expiresIn: Int
        let interval: Int
    }

    private struct TokenPollResponse: Decodable {
        let accessToken: String?
        let tokenType: String?
        let scope: String?
        let error: String?
        let errorDescription: String?
        let interval: Int?
    }

    private struct OAuthErrorResponse: Decodable {
        let error: String?
        let errorDescription: String?
    }

    private struct AuthenticatedUserResponse: Decodable {
        let login: String
        let name: String?
        let avatarUrl: String?
    }
}
