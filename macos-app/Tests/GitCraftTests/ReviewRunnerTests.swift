import XCTest
@testable import GitCraft

@MainActor
final class ReviewRunnerTests: XCTestCase {
    private var stand: ReviewAgentStandIn!
    private var session: RepoSession!
    private var runner: ReviewRunner!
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

    private func start(_ review: Review, _ agents: AgentModel) {
        runner.start(reviewID: review.id, session: session, agents: agents)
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
        XCTAssertEqual(runner.outcomeRuns[key(review)], detail.runs.first?.id)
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

    /// Quitting stops the agent and records the run at once. Removing the copy can take long,
    /// so it waits for the next time the repository is opened.
    func testShutdownCancelsEveryRunAndLeavesItsCopyForLater() async throws {
        let review = try stand.createReview(in: session)
        start(review, try stand.agents())
        try await stand.waitFor("the agent") { runner.active[key(review)]?.stage == .running }

        runner.shutdown()

        // At once, since the app is quitting and nothing runs after this.
        XCTAssertFalse(stand.agentIsRunning())
        XCTAssertEqual(try runs(review).map(\.state), [.cancelled])
        XCTAssertEqual(stand.worktrees().count, 1)
        XCTAssertEqual(try session.abandonedReviewWorktrees(), [], "nothing to ask about")
        await runner.wait(for: key(review))

        // The copy waits for the process that ran it to end, which its lock file shows.
        try FileManager.default.removeItem(atPath: session.commonDir() + "/gitcraft/owners")
        let opened = try RepoTab(url: stand.repo, reviewRunner: runner)
        defer { opened.stopWatcher() }
        try await stand.waitFor("the copy to go") { stand.worktrees().isEmpty }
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

    // MARK: - replies

    /// A review that has run once, with a reply waiting on its comment.
    private func asked(_ text: String = "Why?") async throws -> (Review, ReviewRunner.Reply) {
        let review = try stand.createReview(in: session)
        try stand.letTheAgentAnswer()
        start(review, try stand.agents())
        await runner.wait(for: key(review))
        let comment = try XCTUnwrap(session.readReview(reviewId: review.id).comments.first)
        let message = try session.addReviewMessage(reviewId: review.id, commentId: comment.id, text: text)
        return (review, ReviewRunner.Reply(commentID: comment.id, messageID: message.id))
    }

    @discardableResult
    private func reply(
        _ reply: ReviewRunner.Reply, to review: Review, _ agents: AgentModel
    ) -> ReviewRunner.ReplyStart {
        runner.startReply(reply, reviewID: review.id, session: session, agents: agents)
    }

    /// Waits until the review has no run, those started from the queue included.
    private func drain(_ review: Review) async {
        repeat { await runner.wait(for: key(review)) } while runner.active[key(review)] != nil
    }

    private func again(_ review: Review, _ comment: String, _ text: String) throws -> ReviewRunner.Reply {
        let message = try session.addReviewMessage(reviewId: review.id, commentId: comment, text: text)
        return ReviewRunner.Reply(commentID: comment, messageID: message.id)
    }

    private func messages(_ review: Review) throws -> [ReviewMessage] {
        try session.readReview(reviewId: review.id).conversation.messages
    }

    private func answering() throws -> AgentModel {
        try stand.agents(answer: ReviewAgentStandIn.reply)
    }

    func testAReplyIsAnsweredInItsThread() async throws {
        let (review, ask) = try await asked()
        let outcome = runner.outcomes[key(review)]
        let outcomeRun = runner.outcomeRuns[key(review)]

        XCTAssertEqual(reply(ask, to: review, try answering()), .started)
        await runner.wait(for: key(review))

        let thread = try messages(review)
        XCTAssertEqual(thread.map(\.role), [.user, .agent])
        XCTAssertEqual(thread.map(\.text), ["Why?", "Because."])
        XCTAssertEqual(thread.first?.state, .delivered)
        XCTAssertEqual(stand.worktrees(), [])
        XCTAssertEqual(runner.replyFailures, [:])
        XCTAssertEqual(runner.outcomes[key(review)], outcome)
        XCTAssertEqual(runner.outcomeRuns[key(review)], outcomeRun)
        let followUp = try XCTUnwrap(runs(review).last)
        XCTAssertEqual(followUp.kind, .followUp)
        XCTAssertTrue(runner.ownRuns.contains(followUp.id))
    }

    func testAReplyDuringARunIsQueuedAndAskedAboutWhenItEnds() async throws {
        let (review, first) = try await asked("First")
        let second = try again(review, first.commentID, "Second")
        try stand.holdTheAgent()
        let agents = try answering()
        XCTAssertEqual(reply(first, to: review, agents), .started)
        try await stand.waitFor("the agent") { stand.agentStarted }

        XCTAssertEqual(reply(second, to: review, agents), .queued)
        XCTAssertEqual(runner.queued, [second.messageID])
        try stand.letTheAgentAnswer()
        await drain(review)

        XCTAssertEqual(runner.queued, [])
        // Both were written before either was answered.
        XCTAssertEqual(
            try messages(review).map(\.text), ["First", "Second", "Because.", "Because."])
        XCTAssertEqual(try runs(review).filter { $0.kind == .followUp }.count, 2)
        XCTAssertEqual(try messages(review).filter { $0.role == .user }.map(\.state), [.delivered, .delivered])
    }

    func testAReplyDuringAReviewRunIsQueued() async throws {
        let (review, ask) = try await asked()
        try stand.holdTheAgent()
        start(review, try stand.agents())
        try await stand.waitFor("the agent") { stand.agentStarted }

        XCTAssertEqual(reply(ask, to: review, try answering()), .queued)
        try stand.letTheAgentAnswer()
        await drain(review)

        XCTAssertEqual(try runs(review).map(\.kind), [.review, .review, .followUp])
        XCTAssertEqual(try messages(review).last?.text, "Because.")
    }

    func testCancelDropsTheQueue() async throws {
        let (review, first) = try await asked("First")
        let second = try again(review, first.commentID, "Second")
        try stand.holdTheAgent()
        let agents = try answering()
        reply(first, to: review, agents)
        try await stand.waitFor("the agent") { stand.agentStarted }
        reply(second, to: review, agents)

        runner.cancel(key(review))
        await drain(review)

        XCTAssertEqual(runner.queued, [])
        XCTAssertEqual(try messages(review).map(\.state), [.sent, .sent])
        XCTAssertEqual(runner.replyFailures, [:])
        XCTAssertEqual(try runs(review).filter { $0.kind == .followUp }.count, 1)
    }

    func testShutdownStartsNothingFromTheQueue() async throws {
        let (review, first) = try await asked("First")
        let second = try again(review, first.commentID, "Second")
        try stand.holdTheAgent()
        let agents = try answering()
        reply(first, to: review, agents)
        try await stand.waitFor("the agent") { stand.agentStarted }
        reply(second, to: review, agents)

        runner.shutdown()
        await drain(review)

        XCTAssertEqual(runner.queued, [])
        XCTAssertNil(runner.active[key(review)])
        XCTAssertEqual(try runs(review).filter { $0.kind == .followUp }.count, 1)
    }

    func testAFailingReplyDoesNotStopTheNextOne() async throws {
        let (review, first) = try await asked("First")
        let second = try again(review, first.commentID, "Second")
        try stand.holdTheAgent()
        reply(first, to: review, try stand.agents(before: "exit 1"))
        try await stand.waitFor("the agent") { stand.agentStarted }
        reply(second, to: review, try answering())

        try stand.letTheAgentAnswer()
        await drain(review)

        XCTAssertNotNil(runner.replyFailures[first.messageID])
        XCTAssertNil(runner.replyFailures[second.messageID])
        XCTAssertEqual(try messages(review).last?.text, "Because.")
        XCTAssertEqual(
            try messages(review).filter { $0.role == .user }.map(\.state), [.sent, .delivered])
        XCTAssertEqual(try runs(review).filter { $0.kind == .followUp }.count, 2)
    }

    func testQueuedRepliesDoNotStartOnceAIFeaturesAreOff() async throws {
        let (review, first) = try await asked("First")
        let second = try again(review, first.commentID, "Second")
        try stand.holdTheAgent()
        let agents = try answering()
        reply(first, to: review, agents)
        try await stand.waitFor("the agent") { stand.agentStarted }
        reply(second, to: review, agents)

        agents.update { $0.enabled = false }
        try stand.letTheAgentAnswer()
        await drain(review)

        XCTAssertEqual(runner.queued, [])
        XCTAssertEqual(try runs(review).filter { $0.kind == .followUp }.count, 1)
        XCTAssertEqual(try messages(review).filter { $0.role == .agent }.count, 1)
    }

    func testAReviewRunHereIsOneOfOurRuns() async throws {
        let review = try stand.createReview(in: session)
        try stand.letTheAgentAnswer()

        start(review, try stand.agents())
        await runner.wait(for: key(review))

        XCTAssertEqual(runner.ownRuns, Set(try runs(review).map(\.id)))
    }

    func testQueuedRepliesOfAnotherReviewAreUntouched() async throws {
        let (one, firstOne) = try await asked("One")
        let queuedOne = try again(one, firstOne.commentID, "One again")
        let (two, firstTwo) = try await asked("Two")
        let queuedTwo = try again(two, firstTwo.commentID, "Two again")
        try stand.holdTheAgent()
        let agents = try answering()
        reply(firstOne, to: one, agents)
        reply(firstTwo, to: two, agents)
        try await stand.waitFor("both") {
            runner.active[key(one)]?.stage == .running && runner.active[key(two)]?.stage == .running
        }
        reply(queuedOne, to: one, agents)
        reply(queuedTwo, to: two, agents)

        runner.cancel(key(one))
        XCTAssertEqual(runner.queued, [queuedTwo.messageID])
        try stand.letTheAgentAnswer()
        await drain(one)
        await drain(two)

        XCTAssertEqual(try messages(two).last?.text, "Because.")
        XCTAssertEqual(try messages(one).filter { $0.role == .agent }.count, 0)
    }

    func testAReplyUnderWaySaysWhichComment() async throws {
        let (review, ask) = try await asked()
        try stand.holdTheAgent()

        reply(ask, to: review, try answering())

        XCTAssertEqual(runner.active[key(review)]?.reply, ask)
        try await stand.waitFor("the agent") { stand.agentStarted }
        XCTAssertEqual(runner.active[key(review)]?.reply, ask)
        try stand.letTheAgentAnswer()
        await runner.wait(for: key(review))
    }

    func testAFailingReplyKeepsItsReasonAndLeavesTheReviewAlone() async throws {
        let (review, ask) = try await asked()

        reply(ask, to: review, try stand.agents(before: "echo 'it broke' >&2; exit 1"))
        await runner.wait(for: key(review))

        XCTAssertFalse(try XCTUnwrap(runner.replyFailures[ask.messageID]).isEmpty)
        XCTAssertEqual(runner.outcomes[key(review)], .saved)
        XCTAssertEqual(try messages(review).map(\.state), [.sent])
        XCTAssertEqual(stand.worktrees(), [])
    }

    func testATamperedReplySaysSo() async throws {
        let (review, ask) = try await asked()

        reply(ask, to: review, try stand.agents(
            before: "echo changed > a_new_file.txt", answer: ReviewAgentStandIn.reply))
        await runner.wait(for: key(review))

        let why = try XCTUnwrap(runner.replyFailures[ask.messageID])
        XCTAssertTrue(why.hasPrefix("The agent changed files, so nothing it found was kept."), why)
        XCTAssertEqual(try messages(review).count, 1)
    }

    func testACancelledReplyHasNoFailure() async throws {
        let (review, ask) = try await asked()
        try stand.holdTheAgent()
        reply(ask, to: review, try answering())
        try await stand.waitFor("the agent") { stand.agentStarted }

        runner.cancel(key(review))
        await runner.wait(for: key(review))

        XCTAssertEqual(runner.replyFailures, [:])
        XCTAssertEqual(try messages(review).map(\.state), [.sent])
        XCTAssertEqual(try runs(review).last?.state, .cancelled)
        XCTAssertEqual(stand.worktrees(), [])
    }

    func testAnUnreadyAgentStartsNoReply() async throws {
        let (review, ask) = try await asked()

        reply(ask, to: review, try stand.agents(signedIn: false))
        await runner.wait(for: key(review))

        XCTAssertEqual(
            runner.replyFailures[ask.messageID],
            "Claude Code is signed out. Sign in, then press Re-check in Settings ▸ Agents.")
        XCTAssertEqual(try runs(review).count, 1)
    }

    func testASecondRunDoesNotStartDuringAReply() async throws {
        let (review, ask) = try await asked()
        try stand.holdTheAgent()
        let agents = try answering()
        reply(ask, to: review, agents)

        // Being asked about already, it is not asked about again.
        XCTAssertEqual(reply(ask, to: review, agents), .queued)
        XCTAssertEqual(runner.queued, [])
        start(review, agents)
        try stand.letTheAgentAnswer()
        await runner.wait(for: key(review))

        XCTAssertEqual(try runs(review).map(\.kind), [.review, .followUp])
    }

    func testResolvingDuringAReplyStillSavesTheAnswer() async throws {
        let (review, ask) = try await asked()
        try stand.holdTheAgent()
        reply(ask, to: review, try answering())
        try await stand.waitFor("the agent") { stand.agentStarted }

        _ = try session.setReviewCommentStatus(
            reviewId: review.id, commentId: ask.commentID, status: .resolved)
        try stand.letTheAgentAnswer()
        await runner.wait(for: key(review))

        let detail = try session.readReview(reviewId: review.id)
        XCTAssertEqual(detail.conversation.messages.last?.text, "Because.")
        XCTAssertEqual(detail.comments.first?.status, .resolved)
    }

    func testAReviewDeletedDuringAReplyEndsCleanly() async throws {
        let (review, ask) = try await asked()
        try stand.holdTheAgent()
        reply(ask, to: review, try answering())
        try await stand.waitFor("the agent") { stand.agentStarted }
        try FileManager.default.removeItem(
            atPath: session.commonDir() + "/gitcraft/reviews/\(review.id)")

        try stand.letTheAgentAnswer()
        await runner.wait(for: key(review))

        XCTAssertNil(runner.active[key(review)])
        XCTAssertEqual(stand.worktrees(), [])
        XCTAssertNotNil(runner.replyFailures[ask.messageID])
    }

    func testAskingAgainClearsTheEarlierFailure() async throws {
        let (review, ask) = try await asked()
        reply(ask, to: review, try stand.agents(before: "exit 1"))
        await runner.wait(for: key(review))
        XCTAssertNotNil(runner.replyFailures[ask.messageID])

        reply(ask, to: review, try answering())
        XCTAssertNil(runner.replyFailures[ask.messageID])
        await runner.wait(for: key(review))

        XCTAssertNil(runner.replyFailures[ask.messageID])
        XCTAssertEqual(try messages(review).last?.text, "Because.")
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

    private func runner(failingDiscards failures: Int, _ tries: Saves) -> ReviewRunner {
        ReviewRunner(retryDelay: .milliseconds(10), discard: { session, reviewID, runID in
            if tries.next() <= failures {
                throw GitCraftError.Message(msg: "The disk is full.")
            }
            try session.discardReviewRun(reviewId: reviewID, runId: runID)
        }, finish: { _, _, _, _ in throw GitCraftError.Message(msg: "Cannot save.") })
    }

    func testARunThatCannotBeEndedAtOnceIsTriedAgain() async throws {
        let tries = Saves()
        runner = runner(failingDiscards: 1, tries)
        let review = try stand.createReview(in: session)
        try stand.letTheAgentAnswer()

        start(review, try stand.agents())
        await runner.wait(for: key(review))

        XCTAssertEqual(tries.count, 2)
        XCTAssertEqual(try runs(review).map(\.state), [.cancelled])
        XCTAssertEqual(stand.worktrees(), [])
    }

    /// Otherwise the record stays active, and the review can never be run again.
    func testARunThatCouldNotBeEndedIsEndedBeforeTheNextOne() async throws {
        let tries = Saves()
        runner = runner(failingDiscards: 3, tries)
        let review = try stand.createReview(in: session)
        try stand.letTheAgentAnswer()
        let agents = try stand.agents()
        start(review, agents)
        await runner.wait(for: key(review))
        guard case let .failed(why) = runner.outcomes[key(review)] else {
            return XCTFail("\(String(describing: runner.outcomes[key(review)]))")
        }
        XCTAssertTrue(why.contains("could not be ended"), why)
        XCTAssertEqual(try runs(review).map(\.state.isUnderWay), [true])

        start(review, agents)
        await runner.wait(for: key(review))

        let states = try runs(review).map(\.state)
        XCTAssertEqual(states.count, 2, "\(states)")
        XCTAssertEqual(states.first, .cancelled)
        XCTAssertFalse(states.contains { $0.isUnderWay })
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

    /// The header must not go on asking to end a run that a reply has ended on its way.
    func testAReplyThatEndsAStrandedRunTakesItsFailureAway() async throws {
        let saves = Saves()
        let discards = Saves()
        runner = ReviewRunner(retryDelay: .milliseconds(10), discard: { session, reviewID, runID in
            if discards.next() <= 3 { throw GitCraftError.Message(msg: "The disk is full.") }
            try session.discardReviewRun(reviewId: reviewID, runId: runID)
        }, finish: { session, reviewID, runID, snapshot in
            // The second review's three tries to save.
            if (2...4).contains(saves.next()) { throw GitCraftError.Message(msg: "Cannot save.") }
            return try session.finishReviewRun(reviewId: reviewID, runId: runID, snapshot: snapshot)
        })
        let (review, ask) = try await asked()
        start(review, try stand.agents())
        await runner.wait(for: key(review))
        guard case .failed = runner.outcomes[key(review)] else {
            return XCTFail("\(String(describing: runner.outcomes[key(review)]))")
        }

        reply(ask, to: review, try answering())
        await runner.wait(for: key(review))

        XCTAssertEqual(runner.replyFailures, [:])
        XCTAssertNil(runner.outcomes[key(review)])
        XCTAssertNil(runner.outcomeRuns[key(review)])
    }

    // MARK: - replying from the tab

    /// A tab showing a review that has run once, and its comment.
    private func tabWithAComment() async throws -> (RepoTab, Review, String) {
        let review = try stand.createReview(in: session)
        try stand.letTheAgentAnswer()
        start(review, try stand.agents())
        await runner.wait(for: key(review))
        let tab = try RepoTab(url: stand.repo, reviewRunner: runner)
        tab.reviewTab.isSelected = true
        await tab.reviewTab.reload()
        tab.reviewTab.claim(review.id)
        await tab.reviewTab.show(review.id)
        let comment = try XCTUnwrap(session.readReview(reviewId: review.id).comments.first)
        return (tab, review, comment.id)
    }

    func testPostingAsksTheReviewer() async throws {
        let (tab, review, comment) = try await tabWithAComment()
        defer { tab.stopWatcher() }
        tab.reviewTab.draft(for: comment).text = "Why?"

        await tab.postReply(comment, agents: try answering())
        XCTAssertEqual(runner.active[key(review)]?.reply?.commentID, comment)
        await runner.wait(for: key(review))

        XCTAssertEqual(try messages(review).map(\.text), ["Why?", "Because."])
    }

    func testPostingWithAIOffDoesNothing() async throws {
        let (tab, review, comment) = try await tabWithAComment()
        defer { tab.stopWatcher() }
        tab.reviewTab.draft(for: comment).text = "Why?"
        let agents = try answering()
        agents.update { $0.enabled = false }

        await tab.postReply(comment, agents: agents)

        XCTAssertEqual(try messages(review), [])
        XCTAssertEqual(tab.reviewTab.draft(for: comment).text, "Why?")
        XCTAssertNil(runner.active[key(review)])
    }

    func testPostingDuringARunQueuesIt() async throws {
        let (tab, review, comment) = try await tabWithAComment()
        defer { tab.stopWatcher() }
        try stand.holdTheAgent()
        let agents = try answering()
        start(review, agents)
        try await stand.waitFor("the agent") { stand.agentStarted }
        tab.reviewTab.draft(for: comment).text = "Why?"

        await tab.postReply(comment, agents: agents)

        XCTAssertEqual(runner.queued.count, 1)
        XCTAssertEqual(tab.reviewTab.draft(for: comment).text, "")
        try stand.letTheAgentAnswer()
        await drain(review)
        XCTAssertEqual(try messages(review).map(\.text), ["Why?", "Because."])
        XCTAssertEqual(runner.queued, [])
    }

    func testAReplyQueuedBehindARunThatIsCancelledStaysUnanswered() async throws {
        let (tab, review, comment) = try await tabWithAComment()
        defer { tab.stopWatcher() }
        try stand.holdTheAgent()
        let agents = try answering()
        tab.reviewTab.draft(for: comment).text = "Why?"
        // Another run of the review starts here just before.
        start(review, agents)

        await tab.postReply(comment, agents: agents)

        XCTAssertNil(runner.active[key(review)]?.reply)
        XCTAssertEqual(runner.queued.count, 1)
        runner.cancel(key(review))
        await drain(review)

        XCTAssertEqual(runner.queued, [])
        XCTAssertEqual(try messages(review).map(\.text), ["Why?"])
    }
}

private extension ReviewRunOutcome {
    var isUnderWay: Bool { self == .queued || self == .running }
}
