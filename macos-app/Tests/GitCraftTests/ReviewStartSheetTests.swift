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

    func testPresentingAReviewOpensTheSheetOnlyWithAIOn() throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }

        tab.presentReview(topic, agents: agents(enabled: false))
        XCTAssertNil(tab.activeSheet)

        tab.presentReview(topic, agents: agents(enabled: true))
        XCTAssertEqual(tab.activeSheet?.id, "review-local-topic")
    }

    func testACreatedReviewIsAnnouncedOnlyForTheSameCheckout() throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        let review = try tab.session.createReview(
            branch: topic, base: ReviewRefChoice(name: "main", kind: .local),
            settings: ReviewSettings(
                agent: ReviewAgent(
                    adapter: "claude_code", profileId: nil, model: nil, effort: nil, depth: .standard),
                focus: ReviewFocusToggles(security: false, tests: false, api: false, scope: false),
                contextText: ""))

        tab.reviewCreated(review, from: try RepoSession(path: repo.path))
        XCTAssertTrue(tab.toasts.isEmpty)

        tab.reviewCreated(review, from: tab.session)
        XCTAssertEqual(tab.toasts.map(\.message), ["Saved a review of 'topic'."])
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
