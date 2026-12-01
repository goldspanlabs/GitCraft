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
                                                "name": "Core Reviewers",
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
