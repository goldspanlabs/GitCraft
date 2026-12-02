import XCTest
@testable import GitCraft

final class ReviewTargetsTests: XCTestCase {
    private func badge(_ name: String, _ kind: RefKind, current: Bool = false) -> RefBadge {
        RefBadge(name: name, kind: kind, isCurrent: current)
    }

    private func commit(refs: [RefBadge]) -> CommitRow {
        CommitRow(
            oidHex: "abc", shortOid: "abc", summary: "change", authorName: "A", authorEmail: "a@example.com",
            timestamp: 0, lane: 0, colorIdx: 0, maxLanes: 1, edges: [], refs: refs, isRemoteOnly: false,
            isUnpushed: false)
    }

    private let topic = ReviewRefChoice(name: "topic", kind: .local)
    private let main = ReviewRefChoice(name: "main", kind: .local)
    private let remote = ReviewRefChoice(name: "origin/topic", kind: .remote)

    private func titles(_ entry: MenuEntry?) -> [String] {
        switch entry {
        case let .item(title, _, _, _): return [title]
        case let .submenu(title, children): return [title] + children.flatMap { titles($0) }
        case .separator, .none: return []
        }
    }

    func testOnlyBranchesAreOffered() {
        let refs = [
            badge("v1.0", .tag), badge("HEAD", .head, current: true),
            badge("origin/HEAD", .remoteBranch), badge("origin/topic", .remoteBranch),
            badge("topic", .localBranch),
        ]

        XCTAssertEqual(ReviewTargets.choices(refs: refs), [topic])
    }

    /// Right after a push, a branch and its remote copy are the same commit.
    func testARemoteCopyOfALocalBranchOnTheSameCommitIsNotOfferedTwice() {
        let pushed = [badge("topic", .localBranch), badge("origin/topic", .remoteBranch), badge("upstream/topic", .remoteBranch)]
        XCTAssertEqual(ReviewTargets.choices(refs: pushed), [topic])

        // A remote branch with no local one of that name is still offered, and so are
        // different branches.
        let remoteOnly = [badge("origin/topic", .remoteBranch)]
        XCTAssertEqual(ReviewTargets.choices(refs: remoteOnly), [remote])
        let different = [badge("topic", .localBranch), badge("origin/other", .remoteBranch)]
        XCTAssertEqual(
            ReviewTargets.choices(refs: different),
            [topic, ReviewRefChoice(name: "origin/other", kind: .remote)])
        // A branch whose name has a slash in it is told from a remote's.
        let slashed = [badge("feature/x", .localBranch), badge("origin/feature/x", .remoteBranch)]
        XCTAssertEqual(ReviewTargets.choices(refs: slashed), [ReviewRefChoice(name: "feature/x", kind: .local)])
    }

    func testTheMenuCommandTakesThePushedBranchOnItsCommit() {
        let pushed = commit(refs: [badge("topic", .localBranch), badge("origin/topic", .remoteBranch)])

        XCTAssertEqual(ReviewTargets.menuBarChoice(selected: pushed, currentBranch: "main"), topic)
    }

    func testASidebarBranchGivesItsChoice() {
        func branch(_ name: String, _ fullRef: String, remote: Bool) -> BranchInfo {
            BranchInfo(
                name: name, fullRef: fullRef, isRemote: remote, isHead: false, targetOidHex: "abc",
                ahead: 0, behind: 0, isMerged: false, isDefault: false)
        }

        XCTAssertEqual(
            ReviewTargets.choice(for: branch("topic", "refs/heads/topic", remote: false)), topic)
        XCTAssertEqual(
            ReviewTargets.choice(
                for: branch("origin/topic", "refs/remotes/origin/topic", remote: true)),
            remote)
        XCTAssertNil(
            ReviewTargets.choice(for: branch("origin/HEAD", "refs/remotes/origin/HEAD", remote: true)))
    }

    func testOneBranchIsAnItemAndSeveralASubmenu() {
        XCTAssertEqual(
            titles(ReviewTargets.menuEntry([topic], enabled: true) { _ in }), ["Review 'topic'…"])
        XCTAssertEqual(
            titles(ReviewTargets.menuEntry([topic, remote], enabled: true) { _ in }),
            ["Review Branch", "Review 'topic'…", "Review 'origin/topic'…"])
    }

    func testChoosingAnEntryPresentsItsBranch() {
        var presented: [ReviewRefChoice] = []
        let entry = ReviewTargets.menuEntry([topic, remote], enabled: true) { presented.append($0) }

        guard case let .submenu(_, children) = entry, case let .item(_, _, _, action) = children[1] else {
            return XCTFail("a submenu of items")
        }
        action()

        XCTAssertEqual(presented, [remote])
    }

    func testNoEntryWithAIOffOrNoBranch() {
        XCTAssertNil(ReviewTargets.menuEntry([topic], enabled: false) { _ in })
        XCTAssertNil(ReviewTargets.menuEntry([], enabled: true) { _ in })
    }

    func testTheMenuCommandPrefersTheSelectedCommitsOnlyBranch() {
        XCTAssertEqual(
            ReviewTargets.menuBarChoice(
                selected: commit(refs: [badge("topic", .localBranch), badge("v1.0", .tag)]),
                currentBranch: "main"),
            topic)
    }

    func testSeveralBranchesOrNoneFallBackToTheCheckedOutOne() {
        let two = commit(refs: [badge("topic", .localBranch), badge("other", .localBranch)])

        XCTAssertEqual(ReviewTargets.menuBarChoice(selected: two, currentBranch: "main"), main)
        XCTAssertEqual(
            ReviewTargets.menuBarChoice(selected: commit(refs: []), currentBranch: "main"), main)
        XCTAssertEqual(ReviewTargets.menuBarChoice(selected: nil, currentBranch: "main"), main)
    }

    func testADetachedHeadWithNoSelectionHasNoChoice() {
        XCTAssertNil(ReviewTargets.menuBarChoice(selected: nil, currentBranch: "HEAD (detached)"))
        XCTAssertNil(ReviewTargets.menuBarChoice(selected: nil, currentBranch: ""))
    }
}
