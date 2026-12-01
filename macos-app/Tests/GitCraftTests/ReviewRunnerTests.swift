import XCTest
@testable import GitCraft

@MainActor
final class ReviewRunnerTests: XCTestCase {
    private var stand: ReviewAgentStandIn!
    private var session: RepoSession!
    private var runner: ReviewRunner!
    private final class Owner {}
    private let owner = Owner()

    override func setUp() async throws {
        stand = try ReviewAgentStandIn()
        session = try RepoSession(path: stand.repo.path)
        runner = ReviewRunner()
    }

    override func tearDown() async throws {
        runner.shutdown()
        stand.remove()
    }

    private func key(_ review: Review) -> ReviewRunner.Key {
        ReviewRunner.Key(repository: session.commonDir(), reviewID: review.id)
    }

    private func start(_ review: Review, _ agents: AgentModel, owner: AnyObject? = nil) {
        runner.start(
            reviewID: review.id, session: session, owner: ObjectIdentifier(owner ?? (self.owner as AnyObject)), agents: agents)
    }

    private func runs(_ review: Review) throws -> [ReviewRun] {
        try session.readReview(reviewId: review.id).runs
    }

    func testARunSavesItsFindingsAndRemovesItsWorktree() async throws {
        let review = try stand.createReview(in: session)
        try stand.letTheAgentAnswer()

        start(review, try stand.agents())
        await runner.wait(for: key(review))

        XCTAssertEqual(runner.outcomes[key(review)], .saved)
        XCTAssertNil(runner.active[key(review)])
        let detail = try session.readReview(reviewId: review.id)
        XCTAssertEqual(detail.runs.map(\.state), [.succeeded])
        XCTAssertEqual(detail.runs.first?.summary, "One point.")
        XCTAssertEqual(detail.comments.map(\.title), ["Check this"])
        XCTAssertEqual(stand.worktrees(), [])
    }

    func testActivityAndStagesAreReported() async throws {
        let review = try stand.createReview(in: session)

        start(review, try stand.agents())
        XCTAssertEqual(runner.active[key(review)]?.stage, .preparing)
        try await stand.waitFor("the agent's reading") {
            runner.active[key(review)]?.activity.contains { $0.contains("b.txt") } == true
        }

        XCTAssertEqual(runner.active[key(review)]?.stage, .running)
        try stand.letTheAgentAnswer()
        await runner.wait(for: key(review))
    }

    func testCancelWhilePreparingStartsNoAgent() async throws {
        let review = try stand.createReview(in: session)

        start(review, try stand.agents())
        runner.cancel(key(review))
        await runner.wait(for: key(review))

        XCTAssertFalse(stand.agentStarted)
        XCTAssertEqual(stand.worktrees(), [])
        XCTAssertTrue(try runs(review).allSatisfy { $0.state == .cancelled })
        XCTAssertNil(runner.active[key(review)])
        XCTAssertEqual(runner.outcomes[key(review)], .cancelled)
    }

    func testCancelShowsAtOnceAndEndsAsCancelled() async throws {
        let review = try stand.createReview(in: session)
        start(review, try stand.agents())
        try await stand.waitFor("the agent") { runner.active[key(review)]?.stage == .running }

        runner.cancel(key(review))

        XCTAssertEqual(runner.active[key(review)]?.stage, .cancelling)
        // Updates arriving while the agent stops do not take that back.
        while let active = runner.active[key(review)] {
            XCTAssertEqual(active.stage, .cancelling)
            try await Task.sleep(nanoseconds: 5_000_000)
        }
        XCTAssertEqual(runner.outcomes[key(review)], .cancelled)
    }

    func testCancelDoesNotWaitForTheAgentToBeChecked() async throws {
        let review = try stand.createReview(in: session)
        start(review, try stand.agents(checkSeconds: 8))
        try await Task.sleep(nanoseconds: 500_000_000)
        let pressed = Date()

        runner.cancel(key(review))
        await runner.wait(for: key(review))

        XCTAssertLessThan(Date().timeIntervalSince(pressed), 2)
        XCTAssertEqual(runner.outcomes[key(review)], .cancelled)
        XCTAssertEqual(try runs(review), [])
        XCTAssertFalse(stand.agentStarted)
    }

    func testCancelStopsTheAgentAndRecordsIt() async throws {
        let review = try stand.createReview(in: session)
        start(review, try stand.agents())
        try await stand.waitFor("the agent") { stand.agentStarted }

        runner.cancel(key(review))
        await runner.wait(for: key(review))

        XCTAssertFalse(stand.agentIsRunning())
        XCTAssertEqual(try runs(review).map(\.state), [.cancelled])
        XCTAssertEqual(stand.worktrees(), [])
        XCTAssertEqual(runner.outcomes[key(review)], .cancelled)
    }

    func testAFailingAgentSaysWhy() async throws {
        let review = try stand.createReview(in: session)
        try stand.letTheAgentAnswer()

        start(review, try stand.agents(before: "echo 'it broke' >&2; exit 1"))
        await runner.wait(for: key(review))

        guard case let .failed(why) = runner.outcomes[key(review)] else {
            return XCTFail("\(String(describing: runner.outcomes[key(review)]))")
        }
        XCTAssertFalse(why.isEmpty)
        XCTAssertEqual(try runs(review).map(\.state), [.failed])
        XCTAssertEqual(stand.worktrees(), [])
    }

    func testAnAgentThatIsNotReadyStartsNoRun() async throws {
        let review = try stand.createReview(in: session)

        start(review, try stand.agents(signedIn: false))
        await runner.wait(for: key(review))

        XCTAssertEqual(
            runner.outcomes[key(review)],
            .failed("Claude Code is signed out. Sign in, then press Re-check in Settings ▸ Agents."))
        XCTAssertEqual(try runs(review), [])
    }

    func testAnAgentThatChangesFilesIsReportedAsTampered() async throws {
        let review = try stand.createReview(in: session)
        try stand.letTheAgentAnswer()

        start(review, try stand.agents(before: "echo changed > a_new_file.txt"))
        await runner.wait(for: key(review))

        guard case let .tampered(failures) = runner.outcomes[key(review)] else {
            return XCTFail("\(String(describing: runner.outcomes[key(review)]))")
        }
        XCTAssertFalse(failures.isEmpty)
        XCTAssertTrue(try session.readReview(reviewId: review.id).comments.isEmpty)
        XCTAssertEqual(stand.worktrees(), [])
    }

    func testASecondStartDoesNothing() async throws {
        let review = try stand.createReview(in: session)
        let agents = try stand.agents()
        start(review, agents)

        start(review, agents)
        try stand.letTheAgentAnswer()
        await runner.wait(for: key(review))

        XCTAssertEqual(try runs(review).count, 1)
    }

    func testCancellingAnOwnersRunsLeavesTheOthers() async throws {
        try git(["branch", "second", "topic"], in: stand.repo)
        let first = try stand.createReview(in: session)
        let second = try stand.createReview(in: session, branch: "second")
        let other = Owner()
        let agents = try stand.agents()
        start(first, agents)
        start(second, agents, owner: other)
        try await stand.waitFor("both runs") {
            runner.active[key(first)]?.stage == .running && runner.active[key(second)]?.stage == .running
        }

        runner.cancelRuns(ownedBy: ObjectIdentifier(other))
        await runner.wait(for: key(second))

        XCTAssertEqual(try runs(second).map(\.state), [.cancelled])
        XCTAssertNotNil(runner.active[key(first)])
        try stand.letTheAgentAnswer()
        await runner.wait(for: key(first))
        XCTAssertEqual(try runs(first).map(\.state), [.succeeded])
    }

    func testShutdownDiscardsEveryRun() async throws {
        let review = try stand.createReview(in: session)
        start(review, try stand.agents())
        try await stand.waitFor("the agent") { runner.active[key(review)]?.stage == .running }

        runner.shutdown()

        // At once, since the app is quitting and nothing runs after this.
        XCTAssertFalse(stand.agentIsRunning())
        XCTAssertEqual(stand.worktrees(), [])
        XCTAssertEqual(try runs(review).map(\.state), [.cancelled])
        await runner.wait(for: key(review))
    }

    func testAReviewDeletedDuringItsRunEndsCleanly() async throws {
        let review = try stand.createReview(in: session)
        start(review, try stand.agents())
        try await stand.waitFor("the agent") { stand.agentStarted }
        try FileManager.default.removeItem(
            atPath: session.commonDir() + "/gitcraft/reviews/\(review.id)")

        try stand.letTheAgentAnswer()
        await runner.wait(for: key(review))

        XCTAssertNil(runner.active[key(review)])
        XCTAssertEqual(stand.worktrees(), [])
        guard case .failed = runner.outcomes[key(review)] else {
            return XCTFail("\(String(describing: runner.outcomes[key(review)]))")
        }
    }

    func testARunUnderWayIsNotListedAsLeftOver() async throws {
        let review = try stand.createReview(in: session)
        start(review, try stand.agents())
        try await stand.waitFor("the agent") { stand.agentStarted }

        XCTAssertEqual(stand.worktrees().count, 1)
        XCTAssertEqual(try session.abandonedReviewWorktrees(), [])

        try stand.letTheAgentAnswer()
        await runner.wait(for: key(review))
    }

    private final class Saves: @unchecked Sendable {
        private let lock = NSLock()
        private var made = 0
        func next() -> Int { lock.withLock { made += 1; return made } }
        var count: Int { lock.withLock { made } }
    }

    private func runner(failingSaves failures: Int, _ saves: Saves) -> ReviewRunner {
        ReviewRunner(retryDelay: .milliseconds(10)) { session, reviewID, runID, snapshot in
            if saves.next() <= failures {
                throw GitCraftError.Message(msg: "The disk is full.")
            }
            return try session.finishReviewRun(reviewId: reviewID, runId: runID, snapshot: snapshot)
        }
    }

    func testASaveThatFailsOnceIsTriedAgain() async throws {
        let saves = Saves()
        runner = runner(failingSaves: 1, saves)
        let review = try stand.createReview(in: session)
        try stand.letTheAgentAnswer()

        start(review, try stand.agents())
        await runner.wait(for: key(review))

        XCTAssertEqual(saves.count, 2)
        XCTAssertEqual(runner.outcomes[key(review)], .saved)
        XCTAssertEqual(try runs(review).map(\.state), [.succeeded])
    }

    func testASaveThatKeepsFailingGivesUpAndSaysWhy() async throws {
        let saves = Saves()
        runner = runner(failingSaves: 100, saves)
        let review = try stand.createReview(in: session)
        try stand.letTheAgentAnswer()

        start(review, try stand.agents())
        await runner.wait(for: key(review))

        XCTAssertEqual(saves.count, 3)
        XCTAssertEqual(runner.outcomes[key(review)], .failed("The disk is full."))
        XCTAssertEqual(stand.worktrees(), [])
    }

    func testAnEndedRunIsAnnounced() async throws {
        let review = try stand.createReview(in: session)
        var ended: [ReviewRunner.Key] = []
        let watching = runner.ended.sink { ended.append($0) }
        defer { watching.cancel() }
        try stand.letTheAgentAnswer()

        start(review, try stand.agents())
        await runner.wait(for: key(review))

        XCTAssertEqual(ended, [key(review)])
    }
}
