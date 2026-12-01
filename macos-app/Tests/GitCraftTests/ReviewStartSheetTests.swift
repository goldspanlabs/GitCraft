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

        await tab.reviewCreated(review, defaults: defaults)

        assertOpened(review, in: tab)
        XCTAssertTrue(tab.toasts.isEmpty)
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
