import XCTest
@testable import GitCraft

@MainActor
final class BottomPaneTests: XCTestCase {
    private var root: URL!
    private var repo: URL!
    private var tab: RepoTab!

    private static let repoTemplate = CachedRepoTemplate("bottom-pane-repo") { url in
        try makeTestRepository(at: url)
        try git(["switch", "-c", "topic"], in: url)
        try "bravo\n".write(to: url.appendingPathComponent("b.txt"), atomically: true, encoding: .utf8)
        try git(["add", "b.txt"], in: url)
        try git(["commit", "-m", "topic"], in: url)
    }

    override func setUp() async throws {
        root = temporaryFolderURL("bottom-pane")
        // `topic` stays checked out, so that the graph has both commits.
        repo = try Self.repoTemplate.clone(to: root.appendingPathComponent("repo", isDirectory: true))
        tab = try RepoTab(url: repo)
        _ = try tab.session.createReview(
            branch: ReviewRefChoice(name: "topic", kind: .local),
            base: ReviewRefChoice(name: "main", kind: .local),
            settings: ReviewSettings(
                agent: ReviewAgent(
                    adapter: "claude_code", profileId: nil, model: nil, effort: nil, depth: .standard),
                focus: ReviewFocusToggles(security: false, tests: false, api: false, scope: false),
                contextText: ""))
        tab.refresh()
        try await waitFor("the history") { tab.commits.count == 2 }
        try await waitFor("the review") { tab.hasReviews }
    }

    override func tearDown() async throws {
        tab.stopWatcher()
        try? FileManager.default.removeItem(at: root)
    }

    private func waitFor(_ what: String, _ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(20)
        while Date() < deadline {
            if condition() { return }
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTFail("timed out waiting for \(what)")
        throw CancellationError()
    }

    func testTheBarsTabs() {
        XCTAssertEqual(
            BottomPaneTab.tabs(context: .workingChanges, hasReviews: false),
            [.changes, .terminal]
        )
        XCTAssertEqual(
            BottomPaneTab.tabs(context: .workingChanges, hasReviews: true),
            [.changes, .terminal, .review]
        )
        XCTAssertEqual(
            BottomPaneTab.tabs(context: .singleCommit, hasReviews: false),
            [.commit, .changes]
        )
        XCTAssertEqual(
            BottomPaneTab.tabs(context: .singleCommit, hasReviews: true),
            [.commit, .changes, .review]
        )
        XCTAssertEqual(BottomPaneTab.tabs(context: .other, hasReviews: false), [])
        XCTAssertEqual(
            BottomPaneTab.tabs(context: .other, hasReviews: true),
            [.changes, .review]
        )
    }

    func testTheViewMenuCanResizeAnyPaneThatHasATabBar() async throws {
        tab.selectCommitFromTable(nil)
        XCTAssertTrue(tab.canResizeBottomPanel, "Working Changes, with a review")

        await tab.reviewTab.delete(try XCTUnwrap(tab.reviewTab.shownID))

        XCTAssertTrue(tab.canResizeBottomPanel, "Working Changes always has a tab bar")
        tab.selectCommitFromTable(tab.commits[0])
        XCTAssertTrue(tab.canResizeBottomPanel, "a commit")
        tab.selectCommitsFromTable(tab.commits)
        XCTAssertFalse(tab.canResizeBottomPanel, "several commits, with no review")
    }

    func testChoosingInTheGraphLeavesTheReviewPane() async throws {
        let rows = tab.commits
        tab.reviewTab.isSelected = true
        tab.selectCommitsFromTable([rows[0]])
        XCTAssertFalse(tab.reviewTab.isSelected, "a commit")

        tab.reviewTab.isSelected = true
        tab.selectCommitsFromTable(rows)
        XCTAssertFalse(tab.reviewTab.isSelected, "several commits")

        tab.reviewTab.isSelected = true
        tab.selectCommitFromTable(nil)
        XCTAssertFalse(tab.reviewTab.isSelected, "Working Changes")

        tab.reviewTab.isSelected = true
        tab.startCompare(.branch("refs/heads/main"))
        XCTAssertFalse(tab.reviewTab.isSelected, "a comparison")
    }

    func testTheSameSelectionReportedAgainKeepsTheReviewPane() {
        let row = tab.commits[0]
        tab.selectCommitsFromTable([row])
        tab.reviewTab.isSelected = true

        tab.selectCommitsFromTable([row])

        XCTAssertTrue(tab.reviewTab.isSelected)
    }

    /// A sidebar branch or tag, Go to HEAD, and Go to Working Changes. They select before the
    /// table reports it, and even what is already selected is being asked for.
    func testGoingSomewhereFromOutsideTheGraphLeavesTheReviewPane() {
        let row = tab.commits[1]
        tab.selectCommitsFromTable([row])
        tab.reviewTab.isSelected = true
        tab.scrollToCommit(oidHex: row.oidHex)
        XCTAssertFalse(tab.reviewTab.isSelected, "the selected commit")

        tab.reviewTab.isSelected = true
        tab.scrollToCommit(oidHex: tab.commits[0].oidHex)
        XCTAssertFalse(tab.reviewTab.isSelected, "another commit")

        tab.selectCommitFromTable(nil)
        tab.reviewTab.isSelected = true
        tab.scrollToWorkingChanges()
        XCTAssertFalse(tab.reviewTab.isSelected, "Working Changes")
    }

    func testAReloadRevealingAPendingCommitKeepsTheReviewPane() {
        tab.reviewTab.isSelected = true
        tab.pendingSelectionOid = tab.commits[1].oidHex

        tab.reconcileSelection()

        XCTAssertEqual(tab.selectedCommit?.oidHex, tab.commits[1].oidHex)
        XCTAssertTrue(tab.reviewTab.isSelected)
    }

    /// Opens the shown review, and runs `meanwhile` while it is still being read.
    private func openingShownReview(meanwhile: () async -> Void) async throws -> UserDefaults {
        let id = try XCTUnwrap(tab.reviewTab.shownID)
        let suite = "bottom-pane-\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        addTeardownBlock { defaults.removePersistentDomain(forName: suite) }
        let before = tab.reviewTab.navigation
        let tab = self.tab!
        let opening = Task { await tab.openReview(id, defaults: defaults) }
        while tab.reviewTab.navigation == before { await Task.yield() }
        await meanwhile()
        await opening.value
        return defaults
    }

    func testACommitChosenWhileAReviewOpensWins() async throws {
        let defaults = try await openingShownReview {
            tab.selectCommitsFromTable([tab.commits[1]])
        }

        XCTAssertFalse(tab.reviewTab.isSelected)
        XCTAssertFalse(defaults.bool(forKey: BottomPanelDefaults.maximizedKey))
    }

    func testAReviewChosenWhileAnotherOpensWins() async throws {
        let older = try XCTUnwrap(tab.reviewTab.shownID)
        try git(["branch", "second"], in: repo)
        Thread.sleep(forTimeInterval: 0.01)
        let newer = try tab.session.createReview(
            branch: ReviewRefChoice(name: "second", kind: .local),
            base: ReviewRefChoice(name: "main", kind: .local),
            settings: tab.session.readReview(reviewId: older).review.settings)
        await tab.reviewTab.reload()
        tab.reviewTab.claim(newer.id)

        _ = try await openingShownReview {
            await tab.reviewTab.show(newer.id)
        }

        XCTAssertEqual(tab.reviewTab.shownID, newer.id)
    }

    func testARefreshKeepsTheReviewPane() async throws {
        tab.selectCommitsFromTable([tab.commits[0]])
        tab.reviewTab.isSelected = true
        try git(["commit", "--allow-empty", "-m", "more"], in: repo)

        tab.refresh()
        try await waitFor("the new commit") { tab.commits.count == 3 }

        XCTAssertTrue(tab.reviewTab.isSelected)
    }

    /// The sidebar's lists come after the branches, and one of them failing says nothing
    /// about the reviews.
    func testReviewsAreReadEvenWhenASidebarListFails() async throws {
        // A stash whose object is missing, which Git cannot list.
        try Data((String(repeating: "1", count: 40) + "\n").utf8).write(
            to: repo.appendingPathComponent(".git/refs/stash"))
        let reopened = try RepoTab(url: repo)
        defer { reopened.stopWatcher() }

        reopened.refresh()

        try await waitFor("the failure") { reopened.errorMessage != nil }
        try await waitFor("the review") { reopened.hasReviews }
    }

    func testSwitchingCheckoutScopesTheReviewTabToItsWorkspace() async throws {
        let linked = root.appendingPathComponent("linked", isDirectory: true)
        try git(["worktree", "add", "-q", "--detach", linked.path], in: repo)
        tab.reviewTab.isSelected = true
        let before = tab.session

        tab.switchCheckout(to: linked.path)
        XCTAssertFalse(tab.session === before)
        XCTAssertFalse(tab.hasReviews)
        XCTAssertFalse(tab.reviewTab.isSelected)

        tab.switchCheckout(to: repo.path)
        try await waitFor("the review in the original checkout") { tab.hasReviews }
        XCTAssertTrue(tab.hasReviews)
    }
}
