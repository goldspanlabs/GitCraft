import XCTest
@testable import GitCraft

@MainActor
final class ReviewQuitTests: XCTestCase {
    private var stand: ReviewAgentStandIn!
    private var session: RepoSession!
    private var runner: ReviewRunner!
    private var asked: [Int] = []
    private var hidden = 0
    private var terminated = 0

    override func setUp() async throws {
        stand = try ReviewAgentStandIn()
        session = try RepoSession(path: stand.repo.path)
        runner = ReviewRunner()
        asked = []
        hidden = 0
        terminated = 0
    }

    override func tearDown() async throws {
        runner.shutdown()
        stand.remove()
    }

    private func quit(_ answer: ReviewQuit.Answer, shuttingDown: Bool = false) -> ReviewQuit {
        ReviewQuit(
            runner: runner,
            ask: { [unowned self] count in
                asked.append(count)
                return answer
            },
            isSystemShuttingDown: { shuttingDown },
            hide: { [unowned self] in hidden += 1 },
            terminate: { [unowned self] in terminated += 1 })
    }

    private func startRun() async throws -> ReviewRunner.Key {
        let review = try stand.createReview(in: session)
        runner.start(reviewID: review.id, session: session, agents: try stand.agents())
        try await stand.waitFor("the agent") { stand.agentStarted }
        return ReviewRunner.Key(repository: session.commonDir(), reviewID: review.id)
    }

    private func finish(_ key: ReviewRunner.Key) async throws {
        try stand.letTheAgentAnswer()
        await runner.wait(for: key)
        // Quitting is asked for in a later step of the main thread.
        try await Task.sleep(nanoseconds: 100_000_000)
    }

    func testWithNoReviewRunningTheAppQuitsWithoutAsking() {
        XCTAssertEqual(quit(.stay).reply(), .terminateNow)
        XCTAssertEqual(asked, [])
    }

    func testFinishingInTheBackgroundHidesAndQuitsWhenTheReviewIsDone() async throws {
        let key = try await startRun()
        let quit = quit(.finishInBackground)

        XCTAssertEqual(quit.reply(), .terminateCancel)

        XCTAssertEqual(asked, [1])
        XCTAssertEqual(hidden, 1)
        XCTAssertEqual(terminated, 0)
        try await finish(key)
        XCTAssertEqual(terminated, 1)
        XCTAssertEqual(runner.outcomes[key], .saved)
        XCTAssertEqual(quit.reply(), .terminateNow)
    }

    /// The question stays on screen while reviews carry on. With none left by the answer,
    /// there is nothing to wait for, and no end of a run will come to say so.
    func testAReviewThatEndsWhileTheQuestionIsAskedDoesNotKeepTheAppOpen() {
        var running = 1
        let quit = ReviewQuit(
            runner: runner,
            reviews: { running },
            ask: { _ in
                running = 0
                return .finishInBackground
            },
            isSystemShuttingDown: { false },
            hide: { [unowned self] in hidden += 1 },
            terminate: { [unowned self] in terminated += 1 })

        XCTAssertEqual(quit.reply(), .terminateNow)
        XCTAssertEqual(hidden, 0)
    }

    func testComingBackKeepsTheAppOpen() async throws {
        let key = try await startRun()
        let quit = quit(.finishInBackground)
        _ = quit.reply()

        // Said, so that reopening does not add a welcome window beside the hidden ones.
        XCTAssertTrue(quit.personReturned())
        XCTAssertFalse(quit.personReturned())
        try await finish(key)

        XCTAssertEqual(terminated, 0)
    }

    func testChoosingNotToQuitLeavesTheReviewRunning() async throws {
        let key = try await startRun()

        XCTAssertEqual(quit(.stay).reply(), .terminateCancel)

        XCTAssertEqual(hidden, 0)
        XCTAssertNotNil(runner.active[key])
        try await finish(key)
        XCTAssertEqual(terminated, 0)
    }

    func testQuittingAndCancellingGoesAhead() async throws {
        _ = try await startRun()

        XCTAssertEqual(quit(.quitAndCancel).reply(), .terminateNow)
    }

    func testAShutdownOrLogOutIsNeverHeldUp() async throws {
        _ = try await startRun()

        XCTAssertEqual(quit(.stay, shuttingDown: true).reply(), .terminateNow)
        XCTAssertEqual(asked, [])
    }

    func testTheQuestionCountsTheReviews() {
        XCTAssertEqual(ReviewQuit.question(1), "A review is still running.")
        XCTAssertEqual(ReviewQuit.question(3), "3 reviews are still running.")
        XCTAssertEqual(ReviewQuit.cancelButton(1), "Quit and Cancel Review")
        XCTAssertEqual(ReviewQuit.cancelButton(3), "Quit and Cancel Reviews")
    }
}
