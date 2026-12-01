import Foundation

/// A signed-in GitHub account.
struct GitHubAccount: Codable, Equatable, Sendable {
    let login: String
    let name: String?
    let avatarURL: URL?
    let host: String

    var displayName: String {
        if let name, !name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return name
        }
        return login
    }
}

/// Device code returned by GitHub's OAuth Device Flow (`POST /login/device/code`).
struct GitHubDeviceCode: Equatable, Sendable {
    let deviceCode: String
    let userCode: String
    let verificationURI: URL
    let expiresIn: Int
    let interval: Int
}

/// Access token returned by GitHub's OAuth token endpoint.
struct GitHubOAuthToken: Equatable, Sendable {
    let accessToken: String
    let tokenType: String
    let scope: String
}

/// A GitHub user referenced by a pull request, review, comment, or collaborator list.
struct GitHubUser: Codable, Equatable, Hashable, Identifiable, Sendable {
    var id: String { login }
    let login: String
    let name: String?
    let avatarURL: URL?

    init(login: String, name: String? = nil, avatarURL: URL? = nil) {
        self.login = login
        self.name = name
        self.avatarURL = avatarURL
    }
}

/// A GitHub organization team that can be requested as a reviewer.
struct GitHubTeam: Codable, Equatable, Hashable, Identifiable, Sendable {
    var id: String { slug }
    let slug: String
    let name: String
}

/// A requested reviewer on a pull request (either an individual user or an org team).
enum GitHubReviewer: Equatable, Hashable, Identifiable, Sendable {
    case user(GitHubUser)
    case team(GitHubTeam)

    var id: String {
        switch self {
        case .user(let user): "user:\(user.login)"
        case .team(let team): "team:\(team.slug)"
        }
    }

    var displayName: String {
        switch self {
        case .user(let user): user.login
        case .team(let team): team.name
        }
    }
}

/// Overall review decision reported by GitHub for a pull request.
enum GitHubReviewDecision: String, Codable, Equatable, Sendable {
    case approved = "APPROVED"
    case changesRequested = "CHANGES_REQUESTED"
    case reviewRequired = "REVIEW_REQUIRED"
}

/// State of an individual pull request review submission.
enum GitHubReviewState: String, Codable, Equatable, Sendable {
    case approved = "APPROVED"
    case changesRequested = "CHANGES_REQUESTED"
    case commented = "COMMENTED"
    case dismissed = "DISMISSED"
    case pending = "PENDING"
}

/// Which side of a diff a review thread is anchored to.
enum GitHubDiffSide: String, Codable, Equatable, Sendable {
    case left = "LEFT"
    case right = "RIGHT"
}

/// A single inline review comment inside a `GitHubReviewThread`.
struct GitHubReviewComment: Equatable, Identifiable, Sendable {
    let id: String
    let body: String
    let diffHunk: String?
    let createdAt: Date?
    let updatedAt: Date?
    let author: GitHubUser?
    let url: URL?
}

/// A grouped inline code review thread on a file/line in a pull request.
struct GitHubReviewThread: Equatable, Identifiable, Sendable {
    let id: String
    let isResolved: Bool
    let isOutdated: Bool
    let path: String
    let line: Int?
    let startLine: Int?
    let diffSide: GitHubDiffSide?
    let comments: [GitHubReviewComment]
}

/// A top-level review submission on a pull request.
struct GitHubReview: Equatable, Identifiable, Sendable {
    let id: String
    let state: GitHubReviewState
    let body: String
    let submittedAt: Date?
    let author: GitHubUser?
    let url: URL?
}

/// A pull request with its requested reviewers, reviews, and inline review threads.
struct GitHubPullRequest: Equatable, Identifiable, Sendable {
    let id: String
    let number: Int
    let title: String
    let body: String
    let state: String
    let isDraft: Bool
    let url: URL?
    let headRefName: String
    let baseRefName: String
    let createdAt: Date?
    let updatedAt: Date?
    let author: GitHubUser?
    let reviewDecision: GitHubReviewDecision?
    let requestedReviewers: [GitHubReviewer]
    let reviews: [GitHubReview]
    let reviewThreads: [GitHubReviewThread]

    var unresolvedThreadCount: Int {
        reviewThreads.filter { !$0.isResolved }.count
    }
}
