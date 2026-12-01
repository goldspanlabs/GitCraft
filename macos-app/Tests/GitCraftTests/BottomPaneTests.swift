import XCTest
@testable import GitCraft

@MainActor
final class BottomPaneTests: XCTestCase {
    private var root: URL!
    private var repo: URL!
    private var tab: RepoTab!

    override func setUp() async throws {
        root = temporaryFolderURL("bottom-pane")
        repo = try makeTestRepository(at: root.appendingPathComponent("repo", isDirectory: true))
        try git(["switch", "-c", "topic"], in: repo)
        try "bravo\n".write(to: repo.appendingPathComponent("b.txt"), atomically: true, encoding: .utf8)
        try git(["add", "b.txt"], in: repo)
        try git(["commit", "-m", "topic"], in: repo)
        // `topic` stays checked out, so that the graph has both commits.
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
            try await Task.sleep(nanoseconds: 20_000_000)
        }
        XCTFail("timed out waiting for \(what)")
        throw CancellationError()
    }

    func testTheBarsTabs() {
        XCTAssertEqual(BottomPaneTab.tabs(singleCommit: false, hasReviews: false), [])
        XCTAssertEqual(BottomPaneTab.tabs(singleCommit: true, hasReviews: false), [.commit, .changes])
        XCTAssertEqual(
            BottomPaneTab.tabs(singleCommit: true, hasReviews: true), [.commit, .changes, .review])
        XCTAssertEqual(BottomPaneTab.tabs(singleCommit: false, hasReviews: true), [.changes, .review])
    }

    func testTheViewMenuCanResizeAnyPaneThatHasATabBar() async throws {
        tab.selectCommitFromTable(nil)
        XCTAssertTrue(tab.canResizeBottomPanel, "Working Changes, with a review")

        await tab.reviewTab.delete(try XCTUnwrap(tab.reviewTab.shownID))

        XCTAssertFalse(tab.canResizeBottomPanel, "Working Changes, with none")
        tab.selectCommitFromTable(tab.commits[0])
        XCTAssertTrue(tab.canResizeBottomPanel, "a commit")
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

    func testARefreshKeepsTheReviewPane() async throws {
        tab.selectCommitsFromTable([tab.commits[0]])
        tab.reviewTab.isSelected = true
        try git(["commit", "--allow-empty", "-m", "more"], in: repo)

        tab.refresh()
        try await waitFor("the new commit") { tab.commits.count == 3 }

        XCTAssertTrue(tab.reviewTab.isSelected)
    }

    func testSwitchingCheckoutKeepsTheReviews() async throws {
        let linked = root.appendingPathComponent("linked", isDirectory: true)
        try git(["worktree", "add", "-q", "--detach", linked.path], in: repo)
        tab.reviewTab.isSelected = true
        let before = tab.session

        tab.switchCheckout(to: linked.path)
        XCTAssertFalse(tab.session === before)
        try await waitFor("the review in the other checkout") {
            if case .loaded = tab.reviewTab.content { return true }
            return false
        }

        XCTAssertTrue(tab.hasReviews)
        XCTAssertTrue(tab.reviewTab.isSelected)
    }
}
