import Foundation
import Security
import XCTest
@testable import GitCraft

private final class InMemoryGitHubTokenStore: GitHubTokenStore, @unchecked Sendable {
    private let lock = NSLock()
    private var tokens: [String: String] = [:]
    private var deleteError: Error?

    func setDeleteError(_ error: Error?) {
        lock.lock()
        deleteError = error
        lock.unlock()
    }

    func loadToken(for host: String) throws -> String? {
        lock.lock()
        defer { lock.unlock() }
        return tokens[host.lowercased()]
    }

    func saveToken(_ token: String, for host: String) throws {
        lock.lock()
        defer { lock.unlock() }
        tokens[host.lowercased()] = token
    }

    func deleteToken(for host: String) throws {
        lock.lock()
        defer { lock.unlock() }
        if let deleteError {
            throw deleteError
        }
        tokens.removeValue(forKey: host.lowercased())
    }
}

private final class StubHTTPTransport: @unchecked Sendable {
    private let lock = NSLock()
    private var handlers: [(URLRequest) async throws -> (Data, HTTPURLResponse)]
    private(set) var recordedRequests: [URLRequest] = []

    init(_ handlers: [(URLRequest) async throws -> (Data, HTTPURLResponse)]) {
        self.handlers = handlers
    }

    func fetch(_ request: URLRequest) async throws -> (Data, URLResponse) {
        lock.lock()
        recordedRequests.append(request)
        guard !handlers.isEmpty else {
            lock.unlock()
            fatalError("Unexpected request: \(request.url?.absoluteString ?? "nil")")
        }
        let handler = handlers.removeFirst()
        lock.unlock()
        return try await handler(request)
    }

    static func jsonResponse(
        url: URL = URL(string: "https://github.com")!,
        status: Int = 200,
        headers: [String: String]? = nil,
        body: [String: Any]
    ) -> (Data, HTTPURLResponse) {
        let data = try! JSONSerialization.data(withJSONObject: body)
        let response = HTTPURLResponse(url: url, statusCode: status, httpVersion: nil, headerFields: headers)!
        return (data, response)
    }
}

private final class SleepRecorder: @unchecked Sendable {
    private let lock = NSLock()
    private(set) var intervals: [TimeInterval] = []

    func sleep(_ seconds: TimeInterval) async throws {
        lock.lock()
        intervals.append(seconds)
        lock.unlock()
    }
}

private actor AsyncGate {
    private var continuation: CheckedContinuation<Void, Never>?
    private var released = false

    func wait() async {
        if released { return }
        await withCheckedContinuation { cont in
            continuation = cont
        }
    }

    func signal() {
        released = true
        continuation?.resume()
        continuation = nil
    }
}

final class GitHubRepositoryIDTests: XCTestCase {
    func testParsesSSHAndHTTPSGitHubRemotes() {
        let urls = [
            "git@github.com:goldspanlabs/GitCraft.git",
            "git@github.com:goldspanlabs/GitCraft",
            "https://github.com/goldspanlabs/GitCraft.git",
            "https://github.com/goldspanlabs/GitCraft/",
            "https://user:token@github.com/goldspanlabs/GitCraft.git",
            "ssh://git@github.com/goldspanlabs/GitCraft.git",
            "ssh://git@github.com:22/goldspanlabs/GitCraft.git",
            "ssh://git@ssh.github.com:443/goldspanlabs/GitCraft.git",
            "git@ssh.github.com:goldspanlabs/GitCraft.git",
        ]
        for url in urls {
            let parsed = GitHubRepositoryID(remoteURL: url)
            XCTAssertEqual(parsed, GitHubRepositoryID(host: "github.com", owner: "goldspanlabs", name: "GitCraft"), url)
        }
    }

    func testRejectsNonGitHubAndInvalidURLs() {
        for url in [
            "git@gitlab.com:group/project.git",
            "https://bitbucket.org/team/repo.git",
            "/Users/me/repo.git",
            "https://github.com/only-owner",
            "https://github.com/a/b/c",
            "",
        ] {
            XCTAssertNil(GitHubRepositoryID(remoteURL: url), url)
        }
    }

    func testDetectPrefersOriginThenUpstream() {
        let remotes = [
            RemoteInfo(name: "fork", fetchUrl: "git@github.com:alice/app.git", pushUrl: "git@github.com:alice/app.git"),
            RemoteInfo(name: "upstream", fetchUrl: "git@github.com:org/app.git", pushUrl: "git@github.com:org/app.git"),
            RemoteInfo(name: "origin", fetchUrl: "https://github.com/goldspanlabs/GitCraft.git", pushUrl: "https://github.com/goldspanlabs/GitCraft.git"),
        ]
        XCTAssertEqual(
            GitHubRepositoryID.detect(from: remotes),
            GitHubRepositoryID(owner: "goldspanlabs", name: "GitCraft")
        )

        let withoutOrigin = remotes.filter { $0.name != "origin" }
        XCTAssertEqual(
            GitHubRepositoryID.detect(from: withoutOrigin),
            GitHubRepositoryID(owner: "org", name: "app")
        )
    }
}

final class GitHubOAuthClientTests: XCTestCase {
    func testDeviceFlowHandlesPendingSlowDownAndSuccess() async throws {
        let sleeper = SleepRecorder()
        let transport = StubHTTPTransport([
            { request in
                XCTAssertEqual(request.url?.absoluteString, "https://github.com/login/device/code")
                let body = String(data: request.httpBody ?? Data(), encoding: .utf8) ?? ""
                XCTAssertTrue(body.contains("client_id=Iv1.testclient"))
                XCTAssertTrue(body.contains("scope=repo"))
                return StubHTTPTransport.jsonResponse(body: [
                    "device_code": "dev-123",
                    "user_code": "ABCD-1234",
                    "verification_uri": "https://github.com/login/device",
                    "expires_in": 900,
                    "interval": 5,
                ])
            },
            { _ in
                StubHTTPTransport.jsonResponse(body: ["error": "authorization_pending"])
            },
            { _ in
                StubHTTPTransport.jsonResponse(body: ["error": "slow_down", "interval": 10])
            },
            { _ in
                StubHTTPTransport.jsonResponse(body: [
                    "access_token": "gho_testtoken123",
                    "token_type": "bearer",
                    "scope": "read:org,read:user,repo",
                ])
            },
        ])

        let client = GitHubOAuthClient(
            fetch: { try await transport.fetch($0) },
            sleep: { try await sleeper.sleep($0) }
        )

        let code = try await client.requestDeviceCode(clientID: "Iv1.testclient")
        XCTAssertEqual(code.userCode, "ABCD-1234")
        XCTAssertEqual(code.verificationURI.absoluteString, "https://github.com/login/device")

        let token = try await client.pollForAccessToken(clientID: "Iv1.testclient", deviceCode: code)
        XCTAssertEqual(token.accessToken, "gho_testtoken123")
        XCTAssertEqual(sleeper.intervals, [5, 5, 10])
    }

    func testDeviceFlowThrowsAccessDenied() async {
        let sleeper = SleepRecorder()
        let transport = StubHTTPTransport([
            { _ in StubHTTPTransport.jsonResponse(body: ["error": "access_denied"]) },
        ])
        let client = GitHubOAuthClient(
            fetch: { try await transport.fetch($0) },
            sleep: { try await sleeper.sleep($0) }
        )
        let code = GitHubDeviceCode(
            deviceCode: "dev-123",
            userCode: "WXYZ-9999",
            verificationURI: URL(string: "https://github.com/login/device")!,
            expiresIn: 900,
            interval: 5
        )
        do {
            _ = try await client.pollForAccessToken(clientID: "Iv1.testclient", deviceCode: code)
            XCTFail("Expected accessDenied")
        } catch let error as GitHubAuthError {
            XCTAssertEqual(error, .accessDenied)
        } catch {
            XCTFail("Unexpected error: \(error)")
        }
    }

    func testDeviceFlowThrowsCodeExpired() async {
        let sleeper = SleepRecorder()
        let transport = StubHTTPTransport([
            { _ in StubHTTPTransport.jsonResponse(body: ["error": "expired_token"]) },
        ])
        let client = GitHubOAuthClient(
            fetch: { try await transport.fetch($0) },
            sleep: { try await sleeper.sleep($0) }
        )
        let code = GitHubDeviceCode(
            deviceCode: "dev-123",
            userCode: "WXYZ-9999",
            verificationURI: URL(string: "https://github.com/login/device")!,
            expiresIn: 900,
            interval: 5
        )
        do {
            _ = try await client.pollForAccessToken(clientID: "Iv1.testclient", deviceCode: code)
            XCTFail("Expected codeExpired")
        } catch let error as GitHubAuthError {
            XCTAssertEqual(error, .codeExpired)
        } catch {
            XCTFail("Unexpected error: \(error)")
        }
    }

    func testFetchAuthenticatedUserUsesEnterpriseHostURL() async throws {
        let transport = StubHTTPTransport([
            { request in
                XCTAssertEqual(request.url?.absoluteString, "https://github.corp.example/api/v3/user")
                XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer ghp_enterprise")
                return StubHTTPTransport.jsonResponse(body: [
                    "login": "corpuser",
                    "name": "Corp User",
                ])
            },
        ])
        let client = GitHubOAuthClient(fetch: { try await transport.fetch($0) })
        let account = try await client.fetchAuthenticatedUser(token: "ghp_enterprise", host: "github.corp.example")
        XCTAssertEqual(account.login, "corpuser")
        XCTAssertEqual(account.host, "github.corp.example")
    }
}

@MainActor
final class GitHubAuthManagerTests: XCTestCase {
    private var suiteName: String!
    private var defaults: UserDefaults!

    override func setUp() async throws {
        suiteName = "GitHubAuthManagerTests.\(UUID().uuidString)"
        defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
    }

    override func tearDown() async throws {
        defaults.removePersistentDomain(forName: suiteName)
        defaults = nil
        suiteName = nil
    }

    func testPATSignInSavesTokenAndSignOutClearsIt() async throws {
        let store = InMemoryGitHubTokenStore()
        let transport = StubHTTPTransport([
            { request in
                XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer ghp_valid")
                return StubHTTPTransport.jsonResponse(body: [
                    "login": "octocat",
                    "name": "The Octocat",
                    "avatar_url": "https://avatars.githubusercontent.com/u/1?v=4",
                ])
            },
        ])
        let client = GitHubOAuthClient(fetch: { try await transport.fetch($0) })
        let manager = GitHubAuthManager(
            clientID: "Iv1.testclient",
            oauthClient: client,
            tokenStore: store,
            defaults: defaults
        )

        await manager.signInWithPersonalAccessToken("ghp_valid")
        XCTAssertEqual(manager.account?.login, "octocat")
        XCTAssertEqual(try store.loadToken(for: "github.com"), "ghp_valid")

        manager.signOut()
        XCTAssertEqual(manager.state, .signedOut)
        XCTAssertNil(manager.signOutError)
        XCTAssertNil(try store.loadToken(for: "github.com"))
    }

    func testSignOutSurfacesKeychainErrorAndPreservesSignedInState() async throws {
        let store = InMemoryGitHubTokenStore()
        let transport = StubHTTPTransport([
            { _ in
                StubHTTPTransport.jsonResponse(body: ["login": "octocat"])
            },
        ])
        let client = GitHubOAuthClient(fetch: { try await transport.fetch($0) })
        let manager = GitHubAuthManager(
            clientID: "Iv1.testclient",
            oauthClient: client,
            tokenStore: store,
            defaults: defaults
        )

        await manager.signInWithPersonalAccessToken("ghp_valid")
        store.setDeleteError(GitHubKeychainError.unexpectedStatus(errSecAuthFailed))

        manager.signOut()
        XCTAssertEqual(manager.account?.login, "octocat")
        XCTAssertNotNil(manager.signOutError)
        XCTAssertEqual(try store.loadToken(for: "github.com"), "ghp_valid")
    }

    func testRestoreSessionClearsRevokedTokenOn401() async throws {
        let store = InMemoryGitHubTokenStore()
        try store.saveToken("gho_revoked", for: "github.com")

        let transport = StubHTTPTransport([
            { _ in StubHTTPTransport.jsonResponse(status: 401, body: ["message": "Bad credentials"]) },
        ])
        let client = GitHubOAuthClient(fetch: { try await transport.fetch($0) })
        let manager = GitHubAuthManager(
            clientID: "Iv1.testclient",
            oauthClient: client,
            tokenStore: store,
            defaults: defaults
        )

        await manager.restoreSession()
        XCTAssertEqual(manager.state, .signedOut)
        XCTAssertNil(try store.loadToken(for: "github.com"))
    }

    func testStaleRestoreSessionDoesNotOverwriteSignOut() async throws {
        let store = InMemoryGitHubTokenStore()
        try store.saveToken("gho_old", for: "github.com")

        let startedGate = AsyncGate()
        let releaseGate = AsyncGate()

        let transport = StubHTTPTransport([
            { _ in
                await startedGate.signal()
                await releaseGate.wait()
                return StubHTTPTransport.jsonResponse(body: ["login": "olduser"])
            },
        ])
        let client = GitHubOAuthClient(fetch: { try await transport.fetch($0) })
        let manager = GitHubAuthManager(
            clientID: "Iv1.testclient",
            oauthClient: client,
            tokenStore: store,
            defaults: defaults
        )

        let restoreTask = Task { await manager.restoreSession() }
        await startedGate.wait()

        manager.signOut()
        XCTAssertEqual(manager.state, .signedOut)

        await releaseGate.signal()
        await restoreTask.value

        XCTAssertEqual(manager.state, .signedOut)
        XCTAssertNil(try store.loadToken(for: "github.com"))
    }
}
