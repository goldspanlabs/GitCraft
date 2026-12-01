import XCTest
@testable import GitCraft

/// The changes since the commit last reviewed.
@MainActor
final class ReviewSinceTests: XCTestCase {
    private var stand: ReviewAgentStandIn!
    private var session: RepoSession!
    private var runner: ReviewRunner!
    private var defaults: UserDefaults!
    private let suite = "review-since-\(UUID().uuidString)"

    override func setUp() async throws {
        stand = try ReviewAgentStandIn()
        session = try RepoSession(path: stand.repo.path)
        runner = ReviewRunner()
        defaults = UserDefaults(suiteName: suite)
    }

    override func tearDown() async throws {
        runner.shutdown()
        defaults.removePersistentDomain(forName: suite)
        stand.remove()
    }

    private func key(_ review: Review) -> ReviewRunner.Key {
        ReviewRunner.Key(repository: session.commonDir(), reviewID: review.id)
    }

    private func run(_ review: Review, answer: String = ReviewAgentStandIn.answer) async throws {
        try stand.letTheAgentAnswer()
        runner.start(reviewID: review.id, session: session, agents: try stand.agents(answer: answer))
        await runner.wait(for: key(review))
    }

    /// An answer that finds nothing, or one thing on `path`.
    private func answer(finding path: String?) -> String {
        let finding = path.map {
            #"{"path":"\#($0)","line_start":1,"line_end":1,"severity":"high","category":"bug","title":"Look","rationale":"Because.","suggested_patch":null,"confidence":0.5}"#
        }
        return #"{"summary":"Done.","intent":{"text":"t","source":"inferred"},"suggested_verdict":"comment","findings":[\#(finding ?? "")],"prior":[]}"#
    }

    /// A tab showing a review that has run once.
    private func reviewed() async throws -> (ReviewTabModel, Review) {
        let review = try stand.createReview(in: session)
        try await run(review)
        let model = ReviewTabModel(session: session, defaults: defaults)
        model.isSelected = true
        await model.reload()
        await model.show(review.id)
        return (model, review)
    }

    /// The author adds a commit to `topic`.
    private func commit(_ file: String, _ text: String) throws {
        try git(["switch", "-q", "topic"], in: stand.repo)
        try text.write(to: stand.repo.appendingPathComponent(file), atomically: true, encoding: .utf8)
        try git(["add", file], in: stand.repo)
        try git(["commit", "-q", "-m", "more"], in: stand.repo)
        try git(["switch", "-q", "main"], in: stand.repo)
    }

    private func shown(_ model: ReviewTabModel) -> (from: String, to: String, files: [ReviewViewFile])? {
        if case let .shown(from, to, files) = model.since { return (from, to, files) }
        return nil
    }

    func testNewCommitsAreListedWithTheirLines() async throws {
        let (model, _) = try await reviewed()
        try commit("c.txt", "charlie\n")

        await model.showChangesSinceLast(true)

        let result = try XCTUnwrap(shown(model))
        XCTAssertEqual(result.files.map(\.path), ["c.txt"])
        XCTAssertTrue(result.files[0].rows.contains { $0.text.contains("charlie") })
        XCTAssertNotEqual(result.from, result.to)
        XCTAssertEqual(model.selectedPath, "c.txt")
    }

    func testNothingNewIsAnEmptyList() async throws {
        let (model, _) = try await reviewed()

        await model.showChangesSinceLast(true)

        XCTAssertEqual(shown(model)?.files.count, 0)
        XCTAssertNil(model.selectedPath)
    }

    func testARewrittenBranchSaysSo() async throws {
        let (model, _) = try await reviewed()
        try git(["switch", "-q", "-c", "other", "main"], in: stand.repo)
        try "x\n".write(to: stand.repo.appendingPathComponent("x.txt"), atomically: true, encoding: .utf8)
        try git(["add", "x.txt"], in: stand.repo)
        try git(["commit", "-q", "-m", "x"], in: stand.repo)
        try git(["switch", "-q", "main"], in: stand.repo)
        try git(["branch", "-f", "topic", "other"], in: stand.repo)

        await model.showChangesSinceLast(true)

        XCTAssertEqual(model.since, .unavailable("The branch was rewritten since the last review."))
    }

    func testADeletedBranchSaysSo() async throws {
        let (model, _) = try await reviewed()
        try git(["branch", "-D", "topic"], in: stand.repo)

        await model.showChangesSinceLast(true)

        XCTAssertEqual(model.since, .unavailable("The branch no longer exists."))
    }

    func testAReviewThatNeverRanSaysSo() async throws {
        let review = try stand.createReview(in: session)
        let model = ReviewTabModel(session: session, defaults: defaults)
        model.isSelected = true
        await model.reload()
        await model.show(review.id)

        await model.showChangesSinceLast(true)

        XCTAssertEqual(model.since, .unavailable("There is no finished review yet."))
    }

    func testTurningItOffGoesBackToTheReview() async throws {
        let (model, _) = try await reviewed()
        let first = model.selectedPath
        try commit("c.txt", "charlie\n")
        await model.showChangesSinceLast(true)

        await model.showChangesSinceLast(false)

        XCTAssertEqual(model.since, .off)
        XCTAssertEqual(model.selectedPath, first)
    }

    func testTheLastRequestWins() async throws {
        let (model, _) = try await reviewed()
        try commit("c.txt", "charlie\n")

        let on = Task { await model.showChangesSinceLast(true) }
        while model.since != .loading { await Task.yield() }
        await model.showChangesSinceLast(false)
        await on.value

        XCTAssertEqual(model.since, .off, "the late answer was dropped")
        await model.reload(force: true)
        XCTAssertEqual(model.since, .off)
    }

    func testAnotherReviewShownEndsIt() async throws {
        let other = try stand.createReview(in: session)
        let (model, _) = try await reviewed()
        try commit("c.txt", "charlie\n")
        await model.showChangesSinceLast(true)
        XCTAssertNotNil(shown(model))

        await model.show(other.id)

        XCTAssertEqual(model.since, .off)
    }

    func testAnotherCheckoutEndsIt() async throws {
        let (model, _) = try await reviewed()
        try commit("c.txt", "charlie\n")
        await model.showChangesSinceLast(true)

        model.attach(try RepoSession(path: stand.repo.path))

        XCTAssertEqual(model.since, .off)
    }

    /// The review has a new head, so the changes since it are of another kind: back to the review.
    func testANewReviewRunEndsIt() async throws {
        let (model, review) = try await reviewed()
        try commit("c.txt", "charlie\n")
        await model.showChangesSinceLast(true)
        XCTAssertEqual(shown(model)?.files.map(\.path), ["c.txt"])

        try await run(review)
        await model.reload(force: true)

        XCTAssertEqual(model.since, .off)
    }

    /// Only the branch moving on leaves what was reviewed as it was.
    func testTheBranchMovingOnRefreshesIt() async throws {
        let (model, _) = try await reviewed()
        try commit("c.txt", "charlie\n")
        await model.showChangesSinceLast(true)

        try commit("d.txt", "delta\n")
        await model.reload(force: true)

        XCTAssertEqual(shown(model)?.files.map(\.path).sorted(), ["c.txt", "d.txt"])
    }

    /// Back to the review, the file chosen is one the review's list shows.
    func testComingBackSelectsAFileTheListShows() async throws {
        let review = try stand.createReview(in: session)
        try await run(review, answer: answer(finding: nil))
        let model = ReviewTabModel(session: session, defaults: defaults)
        model.isSelected = true
        await model.reload()
        await model.show(review.id)
        XCTAssertEqual(model.selectedPath, "b.txt")
        try commit("c.txt", "charlie\n")
        await model.showChangesSinceLast(true)

        // The new review finds something in the new file only, so the list narrows to it.
        try await run(review, answer: answer(finding: "c.txt"))
        await model.reload(force: true)

        XCTAssertEqual(model.since, .off)
        guard case let .loaded(view) = model.content else { return XCTFail("not loaded") }
        let listed = ReviewFileTree.shown(view.files, hasOutside: false).map(\.path)
        XCTAssertEqual(listed, ["c.txt"])
        XCTAssertEqual(model.selectedPath, "c.txt")
    }

    func testComingBackAfterTheBranchIsGoneSelectsAFileTheListShows() async throws {
        let review = try stand.createReview(in: session)
        try await run(review, answer: answer(finding: "b.txt"))
        let model = ReviewTabModel(session: session, defaults: defaults)
        model.isSelected = true
        await model.reload()
        await model.show(review.id)
        try commit("c.txt", "charlie\n")
        await model.showChangesSinceLast(true)
        try git(["branch", "-D", "topic"], in: stand.repo)

        await model.reload(force: true)

        guard case let .loaded(view) = model.content else { return XCTFail("not loaded") }
        XCTAssertEqual(model.since, .unavailable("The branch no longer exists."))
        XCTAssertTrue(ReviewFileTree.shown(view.files, hasOutside: false).map(\.path).contains(model.selectedPath ?? ""))
    }

    func testTheBranchRewrittenWhileItShowsIsToldOnTheNextLoad() async throws {
        let (model, _) = try await reviewed()
        try commit("c.txt", "charlie\n")
        await model.showChangesSinceLast(true)
        try git(["branch", "-D", "topic"], in: stand.repo)

        await model.reload(force: true)

        XCTAssertEqual(model.since, .unavailable("The branch no longer exists."))
    }

    func testAnUnavailableReasonClearsOnTheNextLoad() async throws {
        let (model, _) = try await reviewed()
        try git(["branch", "-D", "topic"], in: stand.repo)
        await model.showChangesSinceLast(true)
        XCTAssertEqual(model.since, .unavailable("The branch no longer exists."))

        await model.reload(force: true)

        XCTAssertEqual(model.since, .off)
    }

    func testTheLineNamesBothCommitsBriefly() {
        XCTAssertEqual(
            ReviewText.sinceLine(from: String(repeating: "a", count: 40), to: String(repeating: "b", count: 40)),
            "Changes since the last review (aaaaaaa → bbbbbbb)")
    }
}
