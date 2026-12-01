import Foundation

/// Which branches each way of starting a review offers.
enum ReviewTargets {
    /// The local and then remote branches on a commit. Tags are not reviewed. A remote branch
    /// whose local namesake is on the commit too, as after a push, is the same review, so only
    /// the local one is offered.
    static func choices(refs: [RefBadge]) -> [ReviewRefChoice] {
        let locals = Set(refs.filter { $0.kind == .localBranch }.map(\.name))
        func branches(_ kind: RefKind, as choiceKind: ReviewRefKind) -> [ReviewRefChoice] {
            refs.filter { $0.kind == kind && !isRemoteHead($0.name, kind: choiceKind) }
                .filter { choiceKind == .local || !locals.contains(branchName(ofRemote: $0.name)) }
                .map { ReviewRefChoice(name: $0.name, kind: choiceKind) }
        }
        return branches(.localBranch, as: .local) + branches(.remoteBranch, as: .remote)
    }

    /// `topic` for `origin/topic`: what follows the remote's name.
    private static func branchName(ofRemote name: String) -> String {
        name.split(separator: "/", maxSplits: 1).last.map(String.init) ?? name
    }

    static func choice(for branch: BranchInfo) -> ReviewRefChoice? {
        let kind: ReviewRefKind = branch.isRemote ? .remote : .local
        guard !isRemoteHead(branch.name, kind: kind) else { return nil }
        return ReviewRefChoice(name: branch.name, kind: kind)
    }

    /// The branch the Repository menu reviews: the selected commit's, if it has exactly one,
    /// else the checked-out one.
    static func menuBarChoice(selected: CommitRow?, currentBranch: String) -> ReviewRefChoice? {
        if let selected {
            let onCommit = choices(refs: selected.refs)
            if onCommit.count == 1 { return onCommit[0] }
        }
        guard !RepoTab.isDetachedHead(branch: currentBranch) else { return nil }
        return ReviewRefChoice(name: currentBranch, kind: .local)
    }

    /// The context menu's entry: one item, or a submenu when there are several branches.
    /// Nil with AI features off or nothing to review.
    static func menuEntry(
        _ choices: [ReviewRefChoice], enabled: Bool,
        present: @escaping (ReviewRefChoice) -> Void
    ) -> MenuEntry? {
        guard enabled, !choices.isEmpty else { return nil }
        let items = choices.map { choice in
            MenuEntry.item("Review '\(choice.name)'…") { present(choice) }
        }
        return items.count == 1 ? items[0] : .submenu("Review Branch", items)
    }

    /// `origin/HEAD` only points at another remote branch.
    private static func isRemoteHead(_ name: String, kind: ReviewRefKind) -> Bool {
        kind == .remote && name.hasSuffix("/HEAD")
    }
}
