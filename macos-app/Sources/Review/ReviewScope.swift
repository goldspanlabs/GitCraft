import Foundation

/// The workspace and branch from which a review was opened when it was not that workspace's
/// checked-out branch (for example a remote branch, or a local branch checked out nowhere).
struct ReviewOrigin: Equatable {
    /// Canonical checkout path.
    var checkout: String
    /// Checked-out local branch at the time, or nil while detached.
    var branch: String?

    var dictionary: [String: String] {
        if let branch {
            return ["checkout": checkout, "branch": branch]
        }
        return ["checkout": checkout]
    }

    init(checkout: String, branch: String?) {
        self.checkout = checkout
        self.branch = branch
    }

    init?(dictionary: [String: String]) {
        guard let checkout = dictionary["checkout"] else { return nil }
        self.checkout = checkout
        self.branch = dictionary["branch"]
    }
}

/// Which of a repository's reviews the Review tab of one workspace shows. Reviews are shared by
/// all of a repository's worktrees on disk, but each workspace only shows its own: the review of
/// the branch it currently has checked out, plus any review opened from this workspace while on
/// this branch.
struct ReviewScope: Equatable {
    /// The checkout the tab shows, canonical.
    var checkout: String
    /// The local branch checked out there. Nil while detached.
    var branch: String?

    /// Whether `summary` reviews the branch checked out here.
    func isOnBranch(_ summary: ReviewSummary) -> Bool {
        summary.branchKind == .local && summary.branch == branch
    }

    /// Whether the tab shows `summary`. `origins` names, by review, the workspace and branch each
    /// review was opened from when it was not that workspace's checked-out branch.
    func includes(_ summary: ReviewSummary, origins: [String: ReviewOrigin]) -> Bool {
        if isOnBranch(summary) { return true }
        if let origin = origins[summary.id] {
            return origin == ReviewOrigin(checkout: checkout, branch: branch)
        }
        // Damaged or newer-version reviews have no readable branch; keep them visible when
        // unclaimed so their error details and Delete Review action stay reachable.
        return summary.problem != nil && summary.branch.isEmpty
    }
}
