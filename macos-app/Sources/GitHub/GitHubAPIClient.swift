import Foundation

enum GitHubAPIError: LocalizedError, Equatable {
    case notAuthenticated
    case unauthorized
    case ssoAuthorizationRequired(url: URL?)
    case rateLimited(resetAt: Date?)
    case notFound
    case httpError(status: Int, message: String?)
    case graphQLErrors([String])
    case invalidResponse

    var errorDescription: String? {
        switch self {
        case .notAuthenticated:
            return "Sign in to GitHub in Settings to load pull requests."
        case .unauthorized:
            return "Your GitHub session expired or was revoked. Sign in again in Settings."
        case .ssoAuthorizationRequired:
            return "This organization requires SAML SSO authorization for your GitHub session."
        case .rateLimited:
            return "GitHub API rate limit reached. Try again shortly."
        case .notFound:
            return "The GitHub repository or pull request was not found."
        case .httpError(let status, let message):
            if let message, !message.isEmpty {
                return "GitHub error (\(status)): \(message)"
            }
            return "GitHub answered with HTTP status \(status)."
        case .graphQLErrors(let messages):
            return messages.joined(separator: "\n")
        case .invalidResponse:
            return "GitHub returned an unexpected response."
        }
    }
}

/// Authenticated GitHub API client (GraphQL + REST) for retrieving pull requests,
/// inline review threads, posting replies, and requesting reviews.
final class GitHubAPIClient: Sendable {
    typealias Fetch = @Sendable (URLRequest) async throws -> (Data, URLResponse)
    typealias TokenProvider = @Sendable (String) -> String?

    static let shared = GitHubAPIClient()

    private let tokenProvider: TokenProvider
    private let fetch: Fetch

    init(
        tokenProvider: @escaping TokenProvider = { host in
            GitHubAuthManager.shared.currentToken(for: host)
        },
        fetch: @escaping Fetch = { try await URLSession.shared.data(for: $0) }
    ) {
        self.tokenProvider = tokenProvider
        self.fetch = fetch
    }

    // MARK: - Pull requests & review comments (GraphQL)

    /// Fetches pull requests for `repo`, optionally filtered to a specific branch (`headRef`),
    /// including requested reviewers, top-level reviews, and grouped inline review threads.
    func fetchPullRequests(
        for repo: GitHubRepositoryID,
        headRef: String? = nil,
        states: [String] = ["OPEN"]
    ) async throws -> [GitHubPullRequest] {
        struct Variables: Encodable {
            let owner: String
            let name: String
            let headRef: String?
            let states: [String]
        }
        struct ResponseData: Decodable {
            struct Repository: Decodable {
                struct PullRequestConnection: Decodable {
                    let nodes: [GraphQLPullRequest?]
                }
                let pullRequests: PullRequestConnection
            }
            let repository: Repository?
        }

        let data: ResponseData = try await executeGraphQL(
            host: repo.host,
            query: Self.pullRequestsQuery,
            variables: Variables(owner: repo.owner, name: repo.name, headRef: headRef, states: states)
        )
        guard let repository = data.repository else {
            throw GitHubAPIError.notFound
        }
        return repository.pullRequests.nodes.compactMap { $0?.toModel() }
    }

    /// Fetches a single pull request by number with its reviews and inline review threads.
    func fetchPullRequest(
        for repo: GitHubRepositoryID,
        number: Int
    ) async throws -> GitHubPullRequest {
        struct Variables: Encodable {
            let owner: String
            let name: String
            let number: Int
        }
        struct ResponseData: Decodable {
            struct Repository: Decodable {
                let pullRequest: GraphQLPullRequest?
            }
            let repository: Repository?
        }

        let data: ResponseData = try await executeGraphQL(
            host: repo.host,
            query: Self.singlePullRequestQuery,
            variables: Variables(owner: repo.owner, name: repo.name, number: number)
        )
        guard let pr = data.repository?.pullRequest else {
            throw GitHubAPIError.notFound
        }
        return pr.toModel()
    }

    /// Posts a reply to an existing inline review thread (`GitHubReviewThread.id`).
    func replyToReviewThread(
        host: String = GitHubAuthManager.defaultHost,
        threadID: String,
        body: String
    ) async throws -> GitHubReviewComment {
        struct Variables: Encodable {
            let threadId: String
            let body: String
        }
        struct ResponseData: Decodable {
            struct Payload: Decodable {
                let comment: GraphQLReviewComment?
            }
            let addPullRequestReviewThreadReply: Payload?
        }

        let data: ResponseData = try await executeGraphQL(
            host: host,
            query: Self.replyToReviewThreadMutation,
            variables: Variables(threadId: threadID, body: body)
        )
        guard let comment = data.addPullRequestReviewThreadReply?.comment else {
            throw GitHubAPIError.invalidResponse
        }
        return comment.toModel()
    }

    /// Resolves or unresolves an inline review thread (`GitHubReviewThread.id`).
    func setReviewThreadResolved(
        host: String = GitHubAuthManager.defaultHost,
        threadID: String,
        resolved: Bool
    ) async throws -> Bool {
        struct Variables: Encodable {
            let threadId: String
        }
        struct ThreadState: Decodable {
            let isResolved: Bool
        }
        struct ResolveData: Decodable {
            struct Payload: Decodable { let thread: ThreadState? }
            let resolveReviewThread: Payload?
        }
        struct UnresolveData: Decodable {
            struct Payload: Decodable { let thread: ThreadState? }
            let unresolveReviewThread: Payload?
        }

        if resolved {
            let data: ResolveData = try await executeGraphQL(
                host: host,
                query: Self.resolveReviewThreadMutation,
                variables: Variables(threadId: threadID)
            )
            guard let isResolved = data.resolveReviewThread?.thread?.isResolved else {
                throw GitHubAPIError.invalidResponse
            }
            return isResolved
        } else {
            let data: UnresolveData = try await executeGraphQL(
                host: host,
                query: Self.unresolveReviewThreadMutation,
                variables: Variables(threadId: threadID)
            )
            guard let isResolved = data.unresolveReviewThread?.thread?.isResolved else {
                throw GitHubAPIError.invalidResponse
            }
            return isResolved
        }
    }

    // MARK: - Reviewer management (REST)

    /// Lists collaborators on `repo` who can be requested as reviewers.
    func fetchReviewCandidates(for repo: GitHubRepositoryID) async throws -> [GitHubUser] {
        let url = try restURL(
            host: repo.host,
            path: "/repos/\(repo.owner)/\(repo.name)/collaborators",
            queryItems: [URLQueryItem(name: "per_page", value: "100")]
        )
        let data = try await executeREST(host: repo.host, method: "GET", url: url)

        struct RESTCollaborator: Decodable {
            let login: String
            let avatarUrl: String?
        }
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let collaborators = try decoder.decode([RESTCollaborator].self, from: data)
        return collaborators.map {
            GitHubUser(
                login: $0.login,
                avatarURL: Self.httpsURL($0.avatarUrl)
            )
        }
    }

    /// Requests one or more users and/or org teams to review a pull request.
    /// Additive: existing requested reviewers are preserved.
    func requestReviewers(
        for repo: GitHubRepositoryID,
        pullNumber: Int,
        users: [String],
        teams: [String] = []
    ) async throws {
        struct Body: Encodable {
            let reviewers: [String]
            let teamReviewers: [String]

            enum CodingKeys: String, CodingKey {
                case reviewers
                case teamReviewers = "team_reviewers"
            }
        }
        let url = try restURL(
            host: repo.host,
            path: "/repos/\(repo.owner)/\(repo.name)/pulls/\(pullNumber)/requested_reviewers"
        )
        let body = try JSONEncoder().encode(Body(reviewers: users, teamReviewers: teams))
        _ = try await executeREST(host: repo.host, method: "POST", url: url, body: body)
    }

    /// Removes previously requested users and/or org teams from a pull request.
    func removeRequestedReviewers(
        for repo: GitHubRepositoryID,
        pullNumber: Int,
        users: [String],
        teams: [String] = []
    ) async throws {
        struct Body: Encodable {
            let reviewers: [String]
            let teamReviewers: [String]

            enum CodingKeys: String, CodingKey {
                case reviewers
                case teamReviewers = "team_reviewers"
            }
        }
        let url = try restURL(
            host: repo.host,
            path: "/repos/\(repo.owner)/\(repo.name)/pulls/\(pullNumber)/requested_reviewers"
        )
        let body = try JSONEncoder().encode(Body(reviewers: users, teamReviewers: teams))
        _ = try await executeREST(host: repo.host, method: "DELETE", url: url, body: body)
    }

    // MARK: - Transport helpers

    private func executeGraphQL<Variables: Encodable, Result: Decodable>(
        host: String,
        query: String,
        variables: Variables
    ) async throws -> Result {
        guard let token = tokenProvider(host), !token.isEmpty else {
            throw GitHubAPIError.notAuthenticated
        }

        struct GraphQLRequest: Encodable {
            let query: String
            let variables: Variables
        }
        struct GraphQLErrorItem: Decodable {
            let message: String
        }
        struct GraphQLResponse: Decodable {
            let data: Result?
            let errors: [GraphQLErrorItem]?
        }

        var request = URLRequest(
            url: try graphQLURL(host: host),
            cachePolicy: .reloadIgnoringLocalCacheData,
            timeoutInterval: 20
        )
        request.httpMethod = "POST"
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.setValue(GitHubOAuthClient.userAgent, forHTTPHeaderField: "User-Agent")
        request.httpBody = try JSONEncoder().encode(GraphQLRequest(query: query, variables: variables))

        let (data, response) = try await fetch(request)
        try validateHTTPResponse(response, data: data)

        let decoded = try JSONDecoder().decode(GraphQLResponse.self, from: data)
        if let errors = decoded.errors, !errors.isEmpty {
            throw GitHubAPIError.graphQLErrors(errors.map(\.message))
        }
        guard let payload = decoded.data else {
            throw GitHubAPIError.invalidResponse
        }
        return payload
    }

    private func executeREST(
        host: String,
        method: String,
        url: URL,
        body: Data? = nil
    ) async throws -> Data {
        guard let token = tokenProvider(host), !token.isEmpty else {
            throw GitHubAPIError.notAuthenticated
        }

        var request = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 20)
        request.httpMethod = method
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        request.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept")
        request.setValue("2022-11-28", forHTTPHeaderField: "X-GitHub-Api-Version")
        request.setValue(GitHubOAuthClient.userAgent, forHTTPHeaderField: "User-Agent")
        if let body {
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
            request.httpBody = body
        }

        let (data, response) = try await fetch(request)
        try validateHTTPResponse(response, data: data)
        return data
    }

    private func validateHTTPResponse(_ response: URLResponse, data: Data) throws {
        guard let http = response as? HTTPURLResponse else { return }
        if (200..<300).contains(http.statusCode) {
            return
        }
        if http.statusCode == 401 {
            throw GitHubAPIError.unauthorized
        }
        if http.statusCode == 404 {
            throw GitHubAPIError.notFound
        }
        if http.statusCode == 403,
           let ssoHeader = http.value(forHTTPHeaderField: "X-GitHub-SSO"),
           ssoHeader.lowercased().contains("required")
        {
            throw GitHubAPIError.ssoAuthorizationRequired(url: Self.parseSSOURL(from: ssoHeader))
        }
        if http.statusCode == 429 ||
            (http.statusCode == 403 && http.value(forHTTPHeaderField: "X-RateLimit-Remaining") == "0")
        {
            let resetAt = http.value(forHTTPHeaderField: "X-RateLimit-Reset")
                .flatMap(TimeInterval.init)
                .map { Date(timeIntervalSince1970: $0) }
            throw GitHubAPIError.rateLimited(resetAt: resetAt)
        }

        struct ErrorBody: Decodable { let message: String? }
        let message = (try? JSONDecoder().decode(ErrorBody.self, from: data))?.message
        throw GitHubAPIError.httpError(status: http.statusCode, message: message)
    }

    private func graphQLURL(host: String) throws -> URL {
        let normalized = host.lowercased()
        let urlString = normalized == "github.com"
            ? "https://api.github.com/graphql"
            : "https://\(normalized)/api/graphql"
        guard let url = URL(string: urlString) else {
            throw GitHubAPIError.invalidResponse
        }
        return url
    }

    private func restURL(host: String, path: String, queryItems: [URLQueryItem] = []) throws -> URL {
        let normalized = host.lowercased()
        var components = URLComponents()
        components.scheme = "https"
        if normalized == "github.com" {
            components.host = "api.github.com"
            components.path = path
        } else {
            components.host = normalized
            components.path = "/api/v3\(path)"
        }
        if !queryItems.isEmpty {
            components.queryItems = queryItems
        }
        guard let url = components.url else {
            throw GitHubAPIError.invalidResponse
        }
        return url
    }

    private static func parseSSOURL(from header: String) -> URL? {
        for part in header.split(separator: ";") {
            let trimmed = part.trimmingCharacters(in: .whitespaces)
            if trimmed.lowercased().hasPrefix("url=") {
                let raw = String(trimmed.dropFirst(4))
                return httpsURL(raw)
            }
        }
        return nil
    }

    fileprivate static func httpsURL(_ text: String?) -> URL? {
        guard let text, let url = URL(string: text), url.scheme == "https" else { return nil }
        return url
    }

    fileprivate static func parseISO8601(_ text: String?) -> Date? {
        guard let text, !text.isEmpty else { return nil }
        if let date = try? Date.ISO8601FormatStyle(includingFractionalSeconds: true).parse(text) {
            return date
        }
        return try? Date.ISO8601FormatStyle().parse(text)
    }

    // MARK: - GraphQL queries & mutations

    private static let pullRequestFieldsFragment = """
    id
    number
    title
    body
    state
    isDraft
    url
    headRefName
    baseRefName
    createdAt
    updatedAt
    reviewDecision
    author {
      login
      avatarUrl
    }
    reviewRequests(first: 20) {
      nodes {
        requestedReviewer {
          __typename
          ... on User {
            login
            name
            avatarUrl
          }
          ... on Team {
            slug
            name
          }
        }
      }
    }
    reviews(first: 50) {
      nodes {
        id
        state
        body
        submittedAt
        url
        author {
          login
          avatarUrl
        }
      }
    }
    reviewThreads(first: 100) {
      nodes {
        id
        isResolved
        isOutdated
        path
        line
        startLine
        diffSide
        comments(first: 50) {
          nodes {
            id
            body
            diffHunk
            createdAt
            updatedAt
            url
            author {
              login
              avatarUrl
            }
          }
        }
      }
    }
    """

    private static let pullRequestsQuery = """
    query PullRequests($owner: String!, $name: String!, $headRef: String, $states: [PullRequestState!]) {
      repository(owner: $owner, name: $name) {
        pullRequests(headRefName: $headRef, states: $states, first: 20, orderBy: { field: UPDATED_AT, direction: DESC }) {
          nodes {
            \(pullRequestFieldsFragment)
          }
        }
      }
    }
    """

    private static let singlePullRequestQuery = """
    query PullRequest($owner: String!, $name: String!, $number: Int!) {
      repository(owner: $owner, name: $name) {
        pullRequest(number: $number) {
          \(pullRequestFieldsFragment)
        }
      }
    }
    """

    private static let replyToReviewThreadMutation = """
    mutation ReplyToReviewThread($threadId: ID!, $body: String!) {
      addPullRequestReviewThreadReply(input: { pullRequestReviewThreadId: $threadId, body: $body }) {
        comment {
          id
          body
          diffHunk
          createdAt
          updatedAt
          url
          author {
            login
            avatarUrl
          }
        }
      }
    }
    """

    private static let resolveReviewThreadMutation = """
    mutation ResolveReviewThread($threadId: ID!) {
      resolveReviewThread(input: { threadId: $threadId }) {
        thread {
          isResolved
        }
      }
    }
    """

    private static let unresolveReviewThreadMutation = """
    mutation UnresolveReviewThread($threadId: ID!) {
      unresolveReviewThread(input: { threadId: $threadId }) {
        thread {
          isResolved
        }
      }
    }
    """
}

// MARK: - GraphQL wire models

private struct GraphQLActor: Decodable {
    let login: String
    let name: String?
    let avatarUrl: String?

    func toUser() -> GitHubUser {
        GitHubUser(login: login, name: name, avatarURL: GitHubAPIClient.httpsURL(avatarUrl))
    }
}

private struct GraphQLRequestedReviewer: Decodable {
    let typename: String
    let login: String?
    let name: String?
    let avatarUrl: String?
    let slug: String?

    enum CodingKeys: String, CodingKey {
        case typename = "__typename"
        case login
        case name
        case avatarUrl
        case slug
    }

    func toModel() -> GitHubReviewer? {
        switch typename {
        case "User":
            guard let login else { return nil }
            return .user(GitHubUser(login: login, name: name, avatarURL: GitHubAPIClient.httpsURL(avatarUrl)))
        case "Team":
            guard let slug else { return nil }
            return .team(GitHubTeam(slug: slug, name: name ?? slug))
        default:
            return nil
        }
    }
}

private struct GraphQLReviewComment: Decodable {
    let id: String
    let body: String
    let diffHunk: String?
    let createdAt: String?
    let updatedAt: String?
    let url: String?
    let author: GraphQLActor?

    func toModel() -> GitHubReviewComment {
        GitHubReviewComment(
            id: id,
            body: body,
            diffHunk: diffHunk,
            createdAt: GitHubAPIClient.parseISO8601(createdAt),
            updatedAt: GitHubAPIClient.parseISO8601(updatedAt),
            author: author?.toUser(),
            url: GitHubAPIClient.httpsURL(url)
        )
    }
}

private struct GraphQLReviewThread: Decodable {
    struct CommentConnection: Decodable {
        let nodes: [GraphQLReviewComment?]
    }

    let id: String
    let isResolved: Bool
    let isOutdated: Bool
    let path: String
    let line: Int?
    let startLine: Int?
    let diffSide: GitHubDiffSide?
    let comments: CommentConnection

    func toModel() -> GitHubReviewThread {
        GitHubReviewThread(
            id: id,
            isResolved: isResolved,
            isOutdated: isOutdated,
            path: path,
            line: line,
            startLine: startLine,
            diffSide: diffSide,
            comments: comments.nodes.compactMap { $0?.toModel() }
        )
    }
}

private struct GraphQLReview: Decodable {
    let id: String
    let state: GitHubReviewState
    let body: String
    let submittedAt: String?
    let url: String?
    let author: GraphQLActor?

    func toModel() -> GitHubReview {
        GitHubReview(
            id: id,
            state: state,
            body: body,
            submittedAt: GitHubAPIClient.parseISO8601(submittedAt),
            author: author?.toUser(),
            url: GitHubAPIClient.httpsURL(url)
        )
    }
}

private struct GraphQLPullRequest: Decodable {
    struct ReviewRequestConnection: Decodable {
        struct Node: Decodable {
            let requestedReviewer: GraphQLRequestedReviewer?
        }
        let nodes: [Node?]
    }
    struct ReviewConnection: Decodable {
        let nodes: [GraphQLReview?]
    }
    struct ReviewThreadConnection: Decodable {
        let nodes: [GraphQLReviewThread?]
    }

    let id: String
    let number: Int
    let title: String
    let body: String
    let state: String
    let isDraft: Bool
    let url: String?
    let headRefName: String
    let baseRefName: String
    let createdAt: String?
    let updatedAt: String?
    let author: GraphQLActor?
    let reviewDecision: GitHubReviewDecision?
    let reviewRequests: ReviewRequestConnection
    let reviews: ReviewConnection
    let reviewThreads: ReviewThreadConnection

    func toModel() -> GitHubPullRequest {
        GitHubPullRequest(
            id: id,
            number: number,
            title: title,
            body: body,
            state: state,
            isDraft: isDraft,
            url: GitHubAPIClient.httpsURL(url),
            headRefName: headRefName,
            baseRefName: baseRefName,
            createdAt: GitHubAPIClient.parseISO8601(createdAt),
            updatedAt: GitHubAPIClient.parseISO8601(updatedAt),
            author: author?.toUser(),
            reviewDecision: reviewDecision,
            requestedReviewers: reviewRequests.nodes.compactMap { $0?.requestedReviewer?.toModel() },
            reviews: reviews.nodes.compactMap { $0?.toModel() },
            reviewThreads: reviewThreads.nodes.compactMap { $0?.toModel() }
        )
    }
}
