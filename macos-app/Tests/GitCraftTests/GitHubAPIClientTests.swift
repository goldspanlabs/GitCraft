import Foundation
import XCTest
@testable import GitCraft

private func makeStubHTTPResponse(
    url: String = "https://api.github.com/graphql",
    status: Int = 200,
    headers: [String: String]? = nil,
    data: Data
) -> (Data, URLResponse) {
    let response = HTTPURLResponse(
        url: URL(string: url)!,
        statusCode: status,
        httpVersion: nil,
        headerFields: headers
    )!
    return (data, response)
}

private func jsonData(_ object: Any) -> Data {
    try! JSONSerialization.data(withJSONObject: object)
}

private final class SequentialFetchStub: @unchecked Sendable {
    private let lock = NSLock()
    private var handlers: [(URLRequest) throws -> (Data, URLResponse)]

    init(_ handlers: [(URLRequest) throws -> (Data, URLResponse)]) {
        self.handlers = handlers
    }

    func fetch(_ request: URLRequest) async throws -> (Data, URLResponse) {
        lock.lock()
        guard !handlers.isEmpty else {
            lock.unlock()
            fatalError("Unexpected request: \(request.url?.absoluteString ?? "nil")")
        }
        let handler = handlers.removeFirst()
        lock.unlock()
        return try handler(request)
    }
}

final class GitHubAPIClientTests: XCTestCase {
    private let repo = GitHubRepositoryID(owner: "goldspanlabs", name: "GitCraft")

    func testFetchPullRequestsDecodesReviewThreadsAndRequestedReviewers() async throws {
        let payloadData = jsonData([
            "data": [
                "repository": [
                    "pullRequests": [
                        "nodes": [
                            [
                                "id": "PR_kwDO123",
                                "number": 42,
                                "title": "Add GitHub OAuth Device Flow",
                                "body": "Connects GitCraft to GitHub.",
                                "state": "OPEN",
                                "isDraft": false,
                                "url": "https://github.com/goldspanlabs/GitCraft/pull/42",
                                "headRefName": "feat/github-oauth",
                                "baseRefName": "main",
                                "createdAt": "2026-12-01T10:00:00Z",
                                "updatedAt": "2026-12-01T11:30:00Z",
                                "reviewDecision": "CHANGES_REQUESTED",
                                "author": [
                                    "login": "octocat",
                                    "avatarUrl": "https://avatars.githubusercontent.com/u/1?v=4",
                                ],
                                "reviewRequests": [
                                    "nodes": [
                                        [
                                            "requestedReviewer": [
                                                "__typename": "User",
                                                "login": "alice",
                                                "name": "Alice",
                                                "avatarUrl": "https://avatars.githubusercontent.com/u/2?v=4",
                                            ],
                                        ],
                                        [
                                            "requestedReviewer": [
                                                "__typename": "Team",
                                                "slug": "core-reviewers",
                                                "teamName": "Core Reviewers",
                                            ],
                                        ],
                                    ],
                                ],
                                "reviews": [
                                    "nodes": [
                                        [
                                            "id": "PRR_1",
                                            "state": "CHANGES_REQUESTED",
                                            "body": "Left one inline note.",
                                            "submittedAt": "2026-12-01T11:00:00Z",
                                            "url": "https://github.com/goldspanlabs/GitCraft/pull/42#pullrequestreview-1",
                                            "author": ["login": "alice"],
                                        ],
                                    ],
                                ],
                                "reviewThreads": [
                                    "pageInfo": ["hasNextPage": false, "endCursor": NSNull()],
                                    "nodes": [
                                        [
                                            "id": "PRRT_1",
                                            "isResolved": false,
                                            "isOutdated": false,
                                            "path": "macos-app/Sources/GitHub/GitHubOAuthClient.swift",
                                            "line": 88,
                                            "startLine": NSNull(),
                                            "diffSide": "RIGHT",
                                            "comments": [
                                                "pageInfo": ["hasNextPage": false, "endCursor": NSNull()],
                                                "nodes": [
                                                    [
                                                        "id": "PRRC_1",
                                                        "body": "Can we handle slow_down here?",
                                                        "diffHunk": "@@ -85,3 +85,6 @@",
                                                        "createdAt": "2026-12-01T10:59:00Z",
                                                        "updatedAt": "2026-12-01T10:59:00Z",
                                                        "url": "https://github.com/goldspanlabs/GitCraft/pull/42#discussion_r1",
                                                        "author": ["login": "alice"],
                                                    ],
                                                ],
                                            ],
                                        ],
                                    ],
                                ],
                            ],
                        ],
                    ],
                ],
            ],
        ])

        let client = GitHubAPIClient(
            tokenProvider: { _ in "gho_test" },
            fetch: { request in
                XCTAssertEqual(request.url?.absoluteString, "https://api.github.com/graphql")
                XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer gho_test")
                return makeStubHTTPResponse(data: payloadData)
            }
        )

        let prs = try await client.fetchPullRequests(for: repo, headRef: "feat/github-oauth")
        XCTAssertEqual(prs.count, 1)

        let pr = prs[0]
        XCTAssertEqual(pr.number, 42)
        XCTAssertEqual(pr.reviewDecision, .changesRequested)
        XCTAssertEqual(pr.requestedReviewers.count, 2)
        XCTAssertEqual(
            pr.requestedReviewers[0],
            .user(GitHubUser(login: "alice", name: "Alice", avatarURL: URL(string: "https://avatars.githubusercontent.com/u/2?v=4")))
        )
        XCTAssertEqual(
            pr.requestedReviewers[1],
            .team(GitHubTeam(slug: "core-reviewers", name: "Core Reviewers"))
        )
        XCTAssertEqual(pr.reviews.count, 1)
        XCTAssertEqual(pr.unresolvedThreadCount, 1)
        XCTAssertEqual(pr.reviewThreads.first?.id, "PRRT_1")
        XCTAssertEqual(pr.reviewThreads.first?.comments.first?.body, "Can we handle slow_down here?")
    }

    func testFetchPullRequestPaginatesReviewThreadsAndThreadComments() async throws {
        let initialPR = jsonData([
            "data": [
                "repository": [
                    "pullRequest": [
                        "id": "PR_1",
                        "number": 7,
                        "title": "Large PR",
                        "body": "",
                        "state": "OPEN",
                        "isDraft": false,
                        "headRefName": "feat/big",
                        "baseRefName": "main",
                        "reviewRequests": ["nodes": []],
                        "reviews": ["nodes": []],
                        "reviewThreads": [
                            "pageInfo": ["hasNextPage": true, "endCursor": "THREAD_CURSOR_1"],
                            "nodes": [
                                [
                                    "id": "THREAD_1",
                                    "isResolved": false,
                                    "isOutdated": false,
                                    "path": "A.swift",
                                    "line": 10,
                                    "comments": [
                                        "pageInfo": ["hasNextPage": true, "endCursor": "COMMENT_CURSOR_1"],
                                        "nodes": [
                                            ["id": "C1", "body": "First comment"],
                                        ],
                                    ],
                                ],
                            ],
                        ],
                    ],
                ],
            ],
        ])

        let nextThreadsPage = jsonData([
            "data": [
                "node": [
                    "reviewThreads": [
                        "pageInfo": ["hasNextPage": false, "endCursor": NSNull()],
                        "nodes": [
                            [
                                "id": "THREAD_2",
                                "isResolved": true,
                                "isOutdated": false,
                                "path": "B.swift",
                                "line": 20,
                                "comments": [
                                    "pageInfo": ["hasNextPage": false, "endCursor": NSNull()],
                                    "nodes": [
                                        ["id": "C3", "body": "Second thread comment"],
                                    ],
                                ],
                            ],
                        ],
                    ],
                ],
            ],
        ])

        let nextCommentsPage = jsonData([
            "data": [
                "node": [
                    "comments": [
                        "pageInfo": ["hasNextPage": false, "endCursor": NSNull()],
                        "nodes": [
                            ["id": "C2", "body": "Second comment on thread 1"],
                        ],
                    ],
                ],
            ],
        ])

        let stub = SequentialFetchStub([
            { _ in makeStubHTTPResponse(data: initialPR) },
            { request in
                let json = try JSONSerialization.jsonObject(with: request.httpBody ?? Data()) as? [String: Any]
                let variables = json?["variables"] as? [String: Any]
                XCTAssertEqual(variables?["pullRequestId"] as? String, "PR_1")
                XCTAssertEqual(variables?["cursor"] as? String, "THREAD_CURSOR_1")
                return makeStubHTTPResponse(data: nextThreadsPage)
            },
            { request in
                let json = try JSONSerialization.jsonObject(with: request.httpBody ?? Data()) as? [String: Any]
                let variables = json?["variables"] as? [String: Any]
                XCTAssertEqual(variables?["threadId"] as? String, "THREAD_1")
                XCTAssertEqual(variables?["cursor"] as? String, "COMMENT_CURSOR_1")
                return makeStubHTTPResponse(data: nextCommentsPage)
            },
        ])

        let client = GitHubAPIClient(
            tokenProvider: { _ in "gho_test" },
            fetch: { try await stub.fetch($0) }
        )

        let pr = try await client.fetchPullRequest(for: repo, number: 7)
        XCTAssertEqual(pr.reviewThreads.map(\.id), ["THREAD_1", "THREAD_2"])
        XCTAssertEqual(pr.reviewThreads[0].comments.map(\.id), ["C1", "C2"])
        XCTAssertEqual(pr.reviewThreads[1].comments.map(\.id), ["C3"])
        XCTAssertEqual(pr.unresolvedThreadCount, 1)
    }

    func testFetchPullRequestsPaginatesPullRequestsAndReviews() async throws {
        let page1PRs = jsonData([
            "data": [
                "repository": [
                    "pullRequests": [
                        "pageInfo": ["hasNextPage": true, "endCursor": "PR_CURSOR_1"],
                        "nodes": [
                            [
                                "id": "PR_1",
                                "number": 1,
                                "title": "First PR",
                                "body": "",
                                "state": "OPEN",
                                "isDraft": false,
                                "headRefName": "feat/one",
                                "baseRefName": "main",
                                "reviewRequests": [
                                    "pageInfo": ["hasNextPage": true, "endCursor": "REQ_CURSOR_1"],
                                    "nodes": [
                                        [
                                            "requestedReviewer": [
                                                "__typename": "User",
                                                "login": "alice",
                                            ],
                                        ],
                                    ],
                                ],
                                "reviews": [
                                    "pageInfo": ["hasNextPage": true, "endCursor": "REVIEW_CURSOR_1"],
                                    "nodes": [
                                        ["id": "REV_1", "state": "COMMENTED", "body": "Initial pass"],
                                    ],
                                ],
                                "reviewThreads": [
                                    "pageInfo": ["hasNextPage": false, "endCursor": NSNull()],
                                    "nodes": [],
                                ],
                            ],
                        ],
                    ],
                ],
            ],
        ])

        let page2PRs = jsonData([
            "data": [
                "repository": [
                    "pullRequests": [
                        "pageInfo": ["hasNextPage": false, "endCursor": NSNull()],
                        "nodes": [
                            [
                                "id": "PR_2",
                                "number": 2,
                                "title": "Second PR",
                                "body": "",
                                "state": "OPEN",
                                "isDraft": false,
                                "headRefName": "feat/two",
                                "baseRefName": "main",
                                "reviewRequests": ["nodes": []],
                                "reviews": [
                                    "pageInfo": ["hasNextPage": false, "endCursor": NSNull()],
                                    "nodes": [],
                                ],
                                "reviewThreads": [
                                    "pageInfo": ["hasNextPage": false, "endCursor": NSNull()],
                                    "nodes": [],
                                ],
                            ],
                        ],
                    ],
                ],
            ],
        ])

        let nextReviewRequestsPage = jsonData([
            "data": [
                "node": [
                    "reviewRequests": [
                        "pageInfo": ["hasNextPage": false, "endCursor": NSNull()],
                        "nodes": [
                            [
                                "requestedReviewer": [
                                    "__typename": "Team",
                                    "slug": "platform",
                                    "teamName": "Platform",
                                ],
                            ],
                        ],
                    ],
                ],
            ],
        ])

        let nextReviewsPage = jsonData([
            "data": [
                "node": [
                    "reviews": [
                        "pageInfo": ["hasNextPage": false, "endCursor": NSNull()],
                        "nodes": [
                            ["id": "REV_2", "state": "APPROVED", "body": "Looks good!"],
                        ],
                    ],
                ],
            ],
        ])

        let stub = SequentialFetchStub([
            { request in
                let json = try JSONSerialization.jsonObject(with: request.httpBody ?? Data()) as? [String: Any]
                let variables = json?["variables"] as? [String: Any]
                XCTAssertNil(variables?["after"])
                return makeStubHTTPResponse(data: page1PRs)
            },
            { request in
                let json = try JSONSerialization.jsonObject(with: request.httpBody ?? Data()) as? [String: Any]
                let variables = json?["variables"] as? [String: Any]
                XCTAssertEqual(variables?["after"] as? String, "PR_CURSOR_1")
                return makeStubHTTPResponse(data: page2PRs)
            },
            { request in
                let json = try JSONSerialization.jsonObject(with: request.httpBody ?? Data()) as? [String: Any]
                let variables = json?["variables"] as? [String: Any]
                XCTAssertEqual(variables?["pullRequestId"] as? String, "PR_1")
                XCTAssertEqual(variables?["cursor"] as? String, "REQ_CURSOR_1")
                return makeStubHTTPResponse(data: nextReviewRequestsPage)
            },
            { request in
                let json = try JSONSerialization.jsonObject(with: request.httpBody ?? Data()) as? [String: Any]
                let variables = json?["variables"] as? [String: Any]
                XCTAssertEqual(variables?["pullRequestId"] as? String, "PR_1")
                XCTAssertEqual(variables?["cursor"] as? String, "REVIEW_CURSOR_1")
                return makeStubHTTPResponse(data: nextReviewsPage)
            },
        ])

        let client = GitHubAPIClient(
            tokenProvider: { _ in "gho_test" },
            fetch: { try await stub.fetch($0) }
        )

        let prs = try await client.fetchPullRequests(for: repo)
        XCTAssertEqual(prs.map(\.number), [1, 2])
        XCTAssertEqual(
            prs[0].requestedReviewers,
            [
                .user(GitHubUser(login: "alice")),
                .team(GitHubTeam(slug: "platform", name: "Platform")),
            ]
        )
        XCTAssertEqual(prs[0].reviews.map(\.id), ["REV_1", "REV_2"])
        XCTAssertEqual(prs[0].reviews.last?.state, .approved)
    }

    func testFetchReviewCandidatesFollowsLinkNextPagination() async throws {
        let page1Data = jsonData([
            ["login": "alice", "avatar_url": "https://avatars.githubusercontent.com/u/1?v=4"],
            ["login": "bob"],
        ])
        let page2Data = jsonData([
            ["login": "bob"],
            ["login": "charlie"],
        ])

        let page2URL = "https://api.github.com/repos/goldspanlabs/GitCraft/collaborators?per_page=100&page=2"
        let stub = SequentialFetchStub([
            { request in
                XCTAssertEqual(
                    request.url?.absoluteString,
                    "https://api.github.com/repos/goldspanlabs/GitCraft/collaborators?per_page=100"
                )
                return makeStubHTTPResponse(
                    url: request.url!.absoluteString,
                    headers: ["Link": "<\(page2URL)>; rel=\"next\", <https://api.github.com/repos/goldspanlabs/GitCraft/collaborators?per_page=100&page=2>; rel=\"last\""],
                    data: page1Data
                )
            },
            { request in
                XCTAssertEqual(request.url?.absoluteString, page2URL)
                return makeStubHTTPResponse(url: page2URL, data: page2Data)
            },
        ])

        let client = GitHubAPIClient(
            tokenProvider: { _ in "gho_test" },
            fetch: { try await stub.fetch($0) }
        )

        let candidates = try await client.fetchReviewCandidates(for: repo)
        XCTAssertEqual(candidates.map(\.login), ["alice", "bob", "charlie"])
    }

    func testReplyToReviewThreadSendsMutationAndDecodesComment() async throws {
        let payloadData = jsonData([
            "data": [
                "addPullRequestReviewThreadReply": [
                    "comment": [
                        "id": "PRRC_2",
                        "body": "Done — added slow_down interval handling.",
                        "createdAt": "2026-12-01T12:00:00Z",
                        "updatedAt": "2026-12-01T12:00:00Z",
                        "url": "https://github.com/goldspanlabs/GitCraft/pull/42#discussion_r2",
                        "author": ["login": "octocat"],
                    ],
                ],
            ],
        ])

        let client = GitHubAPIClient(
            tokenProvider: { _ in "gho_test" },
            fetch: { request in
                let json = try JSONSerialization.jsonObject(with: request.httpBody ?? Data()) as? [String: Any]
                let variables = json?["variables"] as? [String: Any]
                XCTAssertEqual(variables?["threadId"] as? String, "PRRT_1")
                XCTAssertEqual(variables?["body"] as? String, "Done — added slow_down interval handling.")
                return makeStubHTTPResponse(data: payloadData)
            }
        )

        let reply = try await client.replyToReviewThread(
            threadID: "PRRT_1",
            body: "Done — added slow_down interval handling."
        )
        XCTAssertEqual(reply.id, "PRRC_2")
        XCTAssertEqual(reply.author?.login, "octocat")
    }

    func testRequestReviewersUsesRESTEndpointWithExpectedPayload() async throws {
        let emptyData = jsonData([:])
        let client = GitHubAPIClient(
            tokenProvider: { _ in "gho_test" },
            fetch: { request in
                XCTAssertEqual(request.httpMethod, "POST")
                XCTAssertEqual(
                    request.url?.absoluteString,
                    "https://api.github.com/repos/goldspanlabs/GitCraft/pulls/42/requested_reviewers"
                )
                let body = try JSONSerialization.jsonObject(with: request.httpBody ?? Data()) as? [String: Any]
                XCTAssertEqual(body?["reviewers"] as? [String], ["alice", "bob"])
                XCTAssertEqual(body?["team_reviewers"] as? [String], ["core"])
                return makeStubHTTPResponse(url: request.url!.absoluteString, status: 201, data: emptyData)
            }
        )

        try await client.requestReviewers(for: repo, pullNumber: 42, users: ["alice", "bob"], teams: ["core"])
    }

    func testSSOHeaderSurfacesSSOAuthorizationError() async {
        let ssoURL = "https://github.com/orgs/acme/sso?authorization_request=abc"
        let errorData = jsonData(["message": "Resource protected by organization SAML enforcement."])
        let client = GitHubAPIClient(
            tokenProvider: { _ in "gho_test" },
            fetch: { _ in
                makeStubHTTPResponse(
                    status: 403,
                    headers: ["X-GitHub-SSO": "required; url=\(ssoURL)"],
                    data: errorData
                )
            }
        )

        do {
            _ = try await client.fetchPullRequests(for: repo)
            XCTFail("Expected ssoAuthorizationRequired")
        } catch let error as GitHubAPIError {
            XCTAssertEqual(error, .ssoAuthorizationRequired(url: URL(string: ssoURL)))
        } catch {
            XCTFail("Unexpected error: \(error)")
        }
    }

    func testMissingTokenThrowsNotAuthenticated() async {
        let client = GitHubAPIClient(
            tokenProvider: { _ in nil },
            fetch: { _ in
                XCTFail("Should not make a network call without a token")
                return (Data(), URLResponse())
            }
        )

        do {
            _ = try await client.fetchPullRequests(for: repo)
            XCTFail("Expected notAuthenticated")
        } catch let error as GitHubAPIError {
            XCTAssertEqual(error, .notAuthenticated)
        } catch {
            XCTFail("Unexpected error: \(error)")
        }
    }
}
