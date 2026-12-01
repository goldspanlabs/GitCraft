import XCTest
@testable import GitCraft

final class ReviewRunStatusTests: XCTestCase {
    private func run(
        _ state: ReviewRunOutcome, kind: ReviewRunKind = .review, error: String? = nil
    ) -> ReviewRun {
        ReviewRun(
            id: UUID().uuidString, reviewId: "r", kind: kind, supervisorRunId: nil, headOid: "h",
            baseOid: "b", mergeBaseOid: "m", state: state, startedAtMs: nil, finishedAtMs: nil,
            modelUsed: nil, inputTokens: nil, outputTokens: nil, error: error, droppedItems: 0,
            summary: nil, suggestedVerdict: nil, counts: nil, owner: nil, rawOutput: nil)
    }

    private let active = ReviewRunner.Active(stage: .running, startedAt: Date(), activity: [])

    private func status(
        _ runs: [ReviewRun], active: ReviewRunner.Active? = nil, outcome: ReviewRunner.Outcome? = nil,
        about: ReviewRun? = nil
    ) -> ReviewRunStatus {
        ReviewRunStatus.of(runs: runs, active: active, outcome: outcome, outcomeRun: about?.id)
    }

    func testAReviewThatNeverRan() {
        XCTAssertEqual(status([]), .neverRun)
        XCTAssertEqual(status([]).button, "Start Review")
    }

    func testARunHereWinsOverTheRecords() {
        XCTAssertEqual(status([run(.failed)], active: active), .running(active))
        XCTAssertEqual(status([], active: active).button, "Cancel")
    }

    func testARunOnRecordThatIsNotHereIsRunningElsewhere() {
        for state in [ReviewRunOutcome.queued, .running] {
            XCTAssertEqual(status([run(state)]), .runningElsewhere)
        }
        XCTAssertNil(status([run(.running)]).button)
    }

    /// The record is read again a moment after the run ends here.
    func testARunJustSavedHereIsNotElsewhere() {
        let mine = run(.running)
        XCTAssertEqual(status([mine], outcome: .saved, about: mine), .reviewed)
    }

    func testTheLatestReviewRunDecides() {
        XCTAssertEqual(status([run(.failed), run(.succeeded)]), .reviewed)
        XCTAssertEqual(status([run(.succeeded)]).button, "Re-request review")
        XCTAssertEqual(
            status([run(.succeeded), run(.failed, error: "Broken."), run(.succeeded, kind: .followUp)]),
            .problem("Broken."))
    }

    func testEachWayOfEndingBadlySaysSomething() {
        XCTAssertEqual(status([run(.failed)]), .problem("The run failed."))
        XCTAssertEqual(status([run(.timedOut)]), .problem("The agent took too long and was stopped."))
        XCTAssertEqual(
            status([run(.tampered, error: "a.txt was changed.")]),
            .problem("The agent changed files, so nothing it found was kept. a.txt was changed."))
        XCTAssertEqual(status([run(.failed)]).button, "Try again")
    }

    /// Cancelling was asked for, so it is not a problem: the review offers what it did before.
    func testACancelledRunIsNotAProblem() {
        XCTAssertEqual(status([run(.cancelled)]), .cancelled(reviewed: false))
        XCTAssertEqual(status([run(.cancelled)]).button, "Start Review")
        XCTAssertEqual(
            status([run(.succeeded), run(.cancelled)]).button, "Re-request review")
    }

    func testARunCancelledHereBeforeItWasRecordedSaysSo() {
        XCTAssertEqual(status([], outcome: .cancelled), .cancelled(reviewed: false))
        XCTAssertEqual(status([run(.succeeded)], outcome: .cancelled), .cancelled(reviewed: true))
        // The record is read again a moment after the run ends here.
        let mine = run(.running)
        XCTAssertEqual(status([mine], outcome: .cancelled, about: mine), .cancelled(reviewed: false))
    }

    func testCancelCannotBePressedOnceItIsUnderWayOrTooLate() {
        func running(_ stage: ReviewRunner.Stage) -> ReviewRunStatus {
            .running(ReviewRunner.Active(stage: stage, startedAt: Date(), activity: []))
        }
        for stage in [ReviewRunner.Stage.preparing, .queued, .running] {
            XCTAssertEqual(running(stage).button, "Cancel")
            XCTAssertTrue(running(stage).canPress)
        }
        XCTAssertEqual(running(.cancelling).button, "Cancelling…")
        XCTAssertFalse(running(.cancelling).canPress)
        // The agent has answered, and what it found is being saved.
        XCTAssertFalse(running(.saving).canPress)
    }

    /// How a run ended here says nothing about one another GitCraft has started since.
    func testALaterRunElsewhereIsNotHiddenByAnEarlierOneHere() {
        let mine = run(.succeeded)
        let theirs = run(.running)
        for outcome in [ReviewRunner.Outcome.saved, .cancelled, .failed("Broken."), .tampered([])] {
            XCTAssertEqual(
                status([mine, theirs], outcome: outcome, about: mine), .runningElsewhere, "\(outcome)")
        }
        XCTAssertEqual(status([theirs], outcome: .failed("It already has a run.")), .runningElsewhere)
    }

    func testWhatWentWrongHereIsShownEvenWithoutARecord() {
        XCTAssertEqual(
            status([run(.succeeded)], outcome: .failed("Codex was not found.")),
            .problem("Codex was not found."))
        XCTAssertEqual(
            status([], outcome: .tampered(["HEAD moved.", "a.txt was changed."])),
            .problem("The agent changed files, so nothing it found was kept. HEAD moved. a.txt was changed."))
    }

    /// A reply starts straight after a review run, before its record is read again.
    /// Another GitCraft's later review ended well, so an earlier failure here is old news.
    func testALaterReviewRecordedElsewhereOutranksAnEarlierFailureHere() {
        let mine = run(.failed, error: "Broken.")
        let theirs = run(.succeeded)
        for outcome in [ReviewRunner.Outcome.failed("Broken."), .cancelled, .tampered(["x"])] {
            XCTAssertEqual(status([mine, theirs], outcome: outcome, about: mine), .reviewed, "\(outcome)")
        }
        // A later one that failed or was cancelled is the latest word too.
        XCTAssertEqual(
            status([mine, run(.cancelled)], outcome: .failed("Broken."), about: mine),
            .cancelled(reviewed: false))
    }

    /// What this GitCraft has not read back yet, or never recorded, still comes first.
    func testAFailureNotYetReadBackOrNeverRecordedStillShows() {
        let earlier = run(.succeeded)
        let mine = run(.failed)
        // Its record is not in the list yet.
        XCTAssertEqual(
            status([earlier], outcome: .failed("Broken."), about: mine), .problem("Broken."))
        // It has no record at all.
        XCTAssertEqual(status([earlier], outcome: .failed("Not found.")), .problem("Not found."))
    }

    func testAReviewRunThatEndedHereIsNotElsewhere() {
        let mine = run(.running)

        XCTAssertEqual(
            ReviewRunStatus.of(runs: [mine], active: nil, outcome: nil, outcomeRun: nil, ownRuns: [mine.id]),
            .reviewed)
        XCTAssertEqual(status([mine]), .runningElsewhere)
    }

    func testAReplyHereIsNotShownAsAReviewRun() {
        let replying = ReviewRunner.Active(
            stage: .running, startedAt: Date(), activity: [],
            reply: ReviewRunner.Reply(commentID: "c", messageID: "m"))
        let mine = run(.running, kind: .followUp)

        XCTAssertEqual(status([run(.succeeded), mine], active: replying), .reviewed)
        XCTAssertEqual(status([run(.failed, error: "Broken.")], active: replying), .problem("Broken."))
    }

    func testAFollowUpElsewhereIsRunningElsewhere() {
        let theirs = run(.running, kind: .followUp)
        XCTAssertEqual(status([run(.succeeded), theirs]), .runningElsewhere)
        // One that ran here, whose record is not read again yet or could not be ended.
        XCTAssertEqual(
            ReviewRunStatus.of(
                runs: [run(.succeeded), theirs], active: nil, outcome: nil, ownRuns: [theirs.id]),
            .reviewed)
    }
}
