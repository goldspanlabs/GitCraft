import XCTest
@testable import GitCraft

@MainActor
final class ReviewStartSheetTests: XCTestCase {
    private var root: URL!
    private var repo: URL!

    private let topic = ReviewRefChoice(name: "topic", kind: .local)

    override func setUpWithError() throws {
        root = temporaryFolderURL("review-sheet")
        repo = try makeTestRepository(at: root.appendingPathComponent("repo", isDirectory: true))
        try git(["switch", "-c", "topic"], in: repo)
        try "bravo\n".write(to: repo.appendingPathComponent("b.txt"), atomically: true, encoding: .utf8)
        try git(["add", "b.txt"], in: repo)
        try git(["commit", "-m", "topic"], in: repo)
    }

    override func tearDownWithError() throws {
        try? FileManager.default.removeItem(at: root)
    }

    private func agents(enabled: Bool) -> AgentModel {
        let model = AgentModel(
            store: AgentSettingsStore(url: root.appendingPathComponent("agents.json")),
            secrets: InMemoryAgentSecretStore(), supervisor: AgentSupervisor(maxConcurrent: 1))
        model.update { $0.enabled = enabled }
        return model
    }

    private let suite = "review-open-\(UUID().uuidString)"
    private lazy var defaults = UserDefaults(suiteName: suite)!

    private func create(_ branch: ReviewRefChoice, in tab: RepoTab) throws -> Review {
        try tab.session.createReview(
            branch: branch, base: ReviewRefChoice(name: "main", kind: .local),
            settings: ReviewSettings(
                agent: ReviewAgent(
                    adapter: "claude_code", profileId: nil, model: nil, effort: nil, depth: .standard),
                focus: ReviewFocusToggles(security: false, tests: false, api: false, scope: false),
                contextText: ""))
    }

    private func assertOpened(
        _ review: Review, in tab: RepoTab, file: StaticString = #filePath, line: UInt = #line
    ) {
        XCTAssertNil(tab.activeSheet, file: file, line: line)
        XCTAssertTrue(tab.reviewTab.isSelected, file: file, line: line)
        XCTAssertEqual(tab.reviewTab.shownID, review.id, file: file, line: line)
        XCTAssertTrue(defaults.bool(forKey: BottomPanelDefaults.maximizedKey), file: file, line: line)
        XCTAssertFalse(defaults.bool(forKey: BottomPanelDefaults.collapsedKey), file: file, line: line)
    }

    func testABranchWithNoReviewOpensTheSheet() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }

        await tab.presentReview(topic, agents: agents(enabled: true), defaults: defaults)

        XCTAssertEqual(tab.activeSheet?.id, "review-local-topic")
        XCTAssertFalse(tab.reviewTab.isSelected)
    }

    func testABranchWithAReviewOpensItInsteadOfTheSheet() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher(); defaults.removePersistentDomain(forName: suite) }
        let review = try create(topic, in: tab)
        defaults.set(true, forKey: BottomPanelDefaults.collapsedKey)

        await tab.presentReview(topic, agents: agents(enabled: true), defaults: defaults)

        assertOpened(review, in: tab)
    }

    func testALocalBranchDoesNotOpenItsRemotesReview() async throws {
        try git(["update-ref", "refs/remotes/origin/topic", "topic"], in: repo)
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        _ = try create(ReviewRefChoice(name: "origin/topic", kind: .remote), in: tab)

        await tab.presentReview(topic, agents: agents(enabled: true), defaults: defaults)

        XCTAssertEqual(tab.activeSheet?.id, "review-local-topic")
    }

    func testWithAIOffNothingOpens() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        _ = try create(topic, in: tab)

        await tab.presentReview(topic, agents: agents(enabled: false), defaults: defaults)

        XCTAssertNil(tab.activeSheet)
        XCTAssertFalse(tab.reviewTab.isSelected)
    }

    func testACreatedReviewOpensEvenAfterSwitchingCheckout() async throws {
        let linked = root.appendingPathComponent("linked", isDirectory: true)
        try git(["worktree", "add", "-q", "--detach", linked.path], in: repo)
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher(); defaults.removePersistentDomain(forName: suite) }
        let review = try create(topic, in: tab)
        tab.switchCheckout(to: linked.path)

        await tab.reviewCreated(review, agents: agents(enabled: false), defaults: defaults)

        assertOpened(review, in: tab)
        XCTAssertTrue(tab.toasts.isEmpty)
    }

    func testACreatedReviewOpensAndStartsItsRun() async throws {
        let stand = try ReviewAgentStandIn()
        defer { stand.remove(); defaults.removePersistentDomain(forName: suite) }
        let runner = ReviewRunner()
        defer { runner.shutdown() }
        let tab = try RepoTab(url: stand.repo, reviewRunner: runner)
        defer { tab.stopWatcher() }
        let review = try stand.createReview(in: tab.session)
        try stand.letTheAgentAnswer()

        await tab.reviewCreated(review, agents: try stand.agents(), defaults: defaults)

        XCTAssertTrue(tab.reviewTab.isSelected)
        let key = ReviewRunner.Key(repository: tab.commonDir, reviewID: review.id)
        await runner.wait(for: key)
        try await stand.waitFor("the tab to show the result") {
            if case let .loaded(view) = tab.reviewTab.content { return !view.detail.comments.isEmpty }
            return false
        }
    }

    /// The agent's copy of the code is GitCraft's own: nothing may switch to it, unlock it,
    /// or remove it from under the agent.
    func testAReviewsCopyIsNotListedAmongTheWorktrees() async throws {
        let stand = try ReviewAgentStandIn()
        defer { stand.remove() }
        let runner = ReviewRunner()
        defer { runner.shutdown() }
        let tab = try RepoTab(url: stand.repo, reviewRunner: runner)
        defer { tab.stopWatcher() }
        let review = try stand.createReview(in: tab.session)
        tab.startReviewRun(review.id, agents: try stand.agents())
        try await stand.waitFor("the agent") { stand.agentStarted }
        XCTAssertEqual(try tab.session.listWorktreeEntries().count, 2)

        let opened = try RepoTab(url: stand.repo, reviewRunner: runner)
        defer { opened.stopWatcher() }
        tab.refreshWorktrees()
        // The sweep fills in what the first listing leaves out, so its end can be seen.
        try await stand.waitFor("the worktrees") { tab.worktrees.count == 1 }
        try await Task.sleep(nanoseconds: 500_000_000)

        XCTAssertEqual(tab.worktrees.map(\.isMain), [true])
        XCTAssertEqual(opened.worktrees.map(\.isMain), [true])
        try stand.letTheAgentAnswer()
        await runner.wait(for: ReviewRunner.Key(repository: tab.commonDir, reviewID: review.id))
    }

    func testClosingATabCancelsOnlyItsRuns() async throws {
        let stand = try ReviewAgentStandIn()
        defer { stand.remove() }
        let runner = ReviewRunner()
        defer { runner.shutdown() }
        let closing = try RepoTab(url: stand.repo, reviewRunner: runner)
        let staying = try RepoTab(url: stand.repo, reviewRunner: runner)
        defer { staying.stopWatcher() }
        try git(["branch", "second", "topic"], in: stand.repo)
        let first = try stand.createReview(in: closing.session)
        let second = try stand.createReview(in: staying.session, branch: "second")
        let agents = try stand.agents()
        closing.startReviewRun(first.id, agents: agents)
        staying.startReviewRun(second.id, agents: agents)
        let firstKey = ReviewRunner.Key(repository: closing.commonDir, reviewID: first.id)
        let secondKey = ReviewRunner.Key(repository: staying.commonDir, reviewID: second.id)

        closing.stopWatcher()
        await runner.wait(for: firstKey)

        XCTAssertNil(runner.active[firstKey])
        XCTAssertNotNil(runner.active[secondKey])
        try stand.letTheAgentAnswer()
        await runner.wait(for: secondKey)
        XCTAssertEqual(runner.outcomes[secondKey], .saved)
    }

    func testWithAIOffNoRunStarts() throws {
        let runner = ReviewRunner()
        let tab = try RepoTab(url: repo, reviewRunner: runner)
        defer { tab.stopWatcher() }
        let review = try create(topic, in: tab)

        tab.startReviewRun(review.id, agents: agents(enabled: false))

        XCTAssertTrue(runner.active.isEmpty)
    }

    func testBaseSearchIgnoresCaseAndKeepsTheOrder() {
        let candidates = [
            ("main", ReviewRefKind.local), ("origin/Main", .remote), ("develop", .local), ("v1.0", .tag),
        ].map { ReviewBaseCandidate(choice: ReviewRefChoice(name: $0.0, kind: $0.1), disabledReason: nil) }
        func names(_ query: String) -> [String] {
            ReviewBasePicker.matches(candidates, query: query).map(\.choice.name)
        }

        XCTAssertEqual(names("  "), ["main", "origin/Main", "develop", "v1.0"])
        XCTAssertEqual(names("MAIN"), ["main", "origin/Main"])
        XCTAssertEqual(names("nothing"), [])
    }
}
