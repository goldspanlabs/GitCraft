import Foundation

/// A GitHub repository identified from a Git remote URL.
struct GitHubRepositoryID: Equatable, Hashable, Sendable {
    let host: String
    let owner: String
    let name: String

    /// The `owner/name` slug.
    var fullName: String { "\(owner)/\(name)" }

    /// Parses SSH (`git@github.com:owner/repo.git`, `ssh://git@github.com/owner/repo.git`) and
    /// HTTPS (`https://github.com/owner/repo.git`) remote URLs hosted on GitHub.
    init?(remoteURL: String) {
        guard RemoteHost(url: remoteURL) == .github else { return nil }
        let trimmed = remoteURL.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }

        let host: String
        let pathPart: String

        if trimmed.contains("://") {
            guard let components = URLComponents(string: trimmed),
                  let parsedHost = components.host?.lowercased(),
                  !parsedHost.isEmpty
            else { return nil }
            host = parsedHost
            pathPart = components.path
        } else {
            // SCP-like syntax: [user@]host:owner/repo[.git]
            var remainder = trimmed
            if let at = remainder.firstIndex(of: "@") {
                remainder = String(remainder[remainder.index(after: at)...])
            }
            guard let colon = remainder.firstIndex(of: ":") else { return nil }
            host = String(remainder[..<colon]).lowercased()
            pathPart = String(remainder[remainder.index(after: colon)...])
        }

        let segments = pathPart
            .trimmingCharacters(in: CharacterSet(charactersIn: "/"))
            .split(separator: "/")
            .map(String.init)
        guard segments.count == 2 else { return nil }

        let owner = segments[0]
        var name = segments[1]
        if name.lowercased().hasSuffix(".git") {
            name = String(name.dropLast(4))
        }
        guard !owner.isEmpty, !name.isEmpty else { return nil }

        self.host = Self.normalizeHost(host)
        self.owner = owner
        self.name = name
    }

    init(host: String = "github.com", owner: String, name: String) {
        self.host = Self.normalizeHost(host)
        self.owner = owner
        self.name = name
    }

    private static func normalizeHost(_ rawHost: String) -> String {
        let lowered = rawHost.lowercased()
        if lowered == "github.com" || lowered.hasSuffix(".github.com") {
            return "github.com"
        }
        return lowered
    }

    /// Picks the best GitHub remote for a repository, preferring `origin`, then `upstream`,
    /// then the first remote pointing at GitHub.
    static func detect(from remotes: [RemoteInfo]) -> GitHubRepositoryID? {
        for preferred in ["origin", "upstream"] {
            if let match = remotes.first(where: { $0.name == preferred }),
               let repo = GitHubRepositoryID(remoteURL: match.fetchUrl)
            {
                return repo
            }
        }
        for remote in remotes {
            if let repo = GitHubRepositoryID(remoteURL: remote.fetchUrl) {
                return repo
            }
        }
        return nil
    }
}
