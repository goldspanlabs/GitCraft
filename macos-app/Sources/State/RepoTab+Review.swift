import Foundation

// Opening a branch's review, or starting it.
extension RepoTab {
    /// Opens the review of `branch`, or the sheet that starts one if it has none. Nothing
    /// happens with AI features off.
    func presentReview(
        _ branch: ReviewRefChoice, agents: AgentModel? = nil, defaults: UserDefaults = .standard
    ) async {
        // Resolved here: a default argument can't read the main-actor `shared`.
        guard (agents ?? .shared).isEnabled else { return }
        let asked = reviewTab.beginNavigation()
        let found = await reviewTab.reviewID(for: branch)
        guard asked == reviewTab.navigation else { return }
        if let id = found {
            await openReview(id, defaults: defaults)
        } else {
            activeSheet = .startReview(branch: branch)
        }
    }

    /// Shows a saved review in the bottom pane, filling the window.
    func openReview(_ id: String, defaults: UserDefaults = .standard) async {
        let asked = reviewTab.beginNavigation()
        await reviewTab.reload()
        guard asked == reviewTab.navigation, reviewTab.hasReviews else { return }
        defaults.set(false, forKey: BottomPanelDefaults.collapsedKey)
        defaults.set(true, forKey: BottomPanelDefaults.maximizedKey)
        reviewTab.isSelected = true
        await reviewTab.show(id)
    }

    /// The worktrees a person can see and act on: not the copies GitCraft makes for a review's
    /// agent, which are removed when its run ends, or through the Review tab if left behind.
    nonisolated static func withoutReviewCopies(
        _ worktrees: [WorktreeInfo], commonDir: String
    ) -> [WorktreeInfo] {
        let copies = canonicalPath(for: commonDir) + "/gitcraft/worktrees/"
        return worktrees.filter { !canonicalPath(for: $0.path).hasPrefix(copies) }
    }

    /// Whether the bottom pane can be collapsed or maximized: where it has a tab bar to restore
    /// it from, which is a selected commit's, or any view once there is a review.
    var canResizeBottomPanel: Bool {
        selectedCommit != nil || hasReviews
    }

    /// The sidebar's entry for `branch`. Nil with AI features off.
    func reviewMenuItem(_ branch: BranchInfo, agents: AgentModel? = nil) -> MenuEntry? {
        ReviewTargets.menuEntry(
            [ReviewTargets.choice(for: branch)].compactMap { $0 },
            enabled: (agents ?? .shared).isEnabled,
            present: { [weak self] choice in
                Task { await self?.presentReview(choice, agents: agents) }
            })
    }

    /// Asks the agent to review the branch as it is now. Nothing happens with AI features off.
    func startReviewRun(_ reviewID: String, agents: AgentModel? = nil) {
        let agents = agents ?? .shared
        guard agents.isEnabled else { return }
        reviewRunner.start(reviewID: reviewID, session: session, agents: agents)
    }

    /// Saves the reply typed under a comment and asks the reviewer about it. If a run of the
    /// review got in first, the reply stays unanswered. Nothing happens with AI features off.
    func postReply(_ commentID: String, agents: AgentModel? = nil) async {
        let agents = agents ?? .shared
        guard agents.isEnabled, let reviewID = reviewTab.shownID,
              let messageID = await reviewTab.post(commentID)
        else { return }
        reviewRunner.startReply(
            ReviewRunner.Reply(commentID: commentID, messageID: messageID),
            reviewID: reviewID, session: session, agents: agents)
    }

    /// Asks the reviewer again about a reply that got no answer.
    func askAgain(_ commentID: String, messageID: String, agents: AgentModel? = nil) {
        let agents = agents ?? .shared
        guard agents.isEnabled, let reviewID = reviewTab.shownID else { return }
        reviewRunner.startReply(
            ReviewRunner.Reply(commentID: commentID, messageID: messageID),
            reviewID: reviewID, session: session, agents: agents)
    }

    /// Starts the run of a review just saved, and shows it.
    func reviewCreated(
        _ review: Review, agents: AgentModel? = nil, defaults: UserDefaults = .standard
    ) async {
        startReviewRun(review.id, agents: agents)
        await openReview(review.id, defaults: defaults)
    }
}
