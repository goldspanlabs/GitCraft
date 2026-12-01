import Foundation

// Starting a review of a branch.
extension RepoTab {
    /// Opens the sheet that starts a review of `branch`. Nothing happens with AI features off.
    func presentReview(_ branch: ReviewRefChoice, agents: AgentModel? = nil) {
        // Resolved here: a default argument can't read the main-actor `shared`.
        guard (agents ?? .shared).isEnabled else { return }
        activeSheet = .startReview(branch: branch)
    }

    /// The sidebar's entry for `branch`. Nil with AI features off.
    func reviewMenuItem(_ branch: BranchInfo, agents: AgentModel? = nil) -> MenuEntry? {
        ReviewTargets.menuEntry(
            [ReviewTargets.choice(for: branch)].compactMap { $0 },
            enabled: (agents ?? .shared).isEnabled,
            present: { [weak self] in self?.presentReview($0, agents: agents) })
    }

    /// Says that a review was saved, unless the tab shows another checkout by now (`session`
    /// is the one it was created with).
    func reviewCreated(_ review: Review, from session: RepoSession) {
        guard self.session === session else { return }
        showToast("Saved a review of '\(review.branch)'.", isSuccess: true)
    }

    /// The folder that all of the repository's worktrees share, for what is remembered about it.
    var mainCheckoutPath: String {
        worktrees.first(where: \.isMain)?.path ?? repoPath
    }
}
