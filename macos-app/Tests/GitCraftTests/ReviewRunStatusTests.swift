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
        _ runs: [ReviewRun], active: ReviewRunner.Active? = nil, outcome: ReviewRunner.Outcome? = nil
    ) -> ReviewRunStatus {
        ReviewRunStatus.of(runs: runs, active: active, outcome: outcome)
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
        XCTAssertEqual(status([run(.running)], outcome: .saved), .reviewed)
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
        XCTAssertEqual(status([run(.cancelled)]), .problem("The run was cancelled."))
        XCTAssertEqual(status([run(.timedOut)]), .problem("The agent took too long and was stopped."))
        XCTAssertEqual(
            status([run(.tampered, error: "a.txt was changed.")]),
            .problem("The agent changed files, so nothing it found was kept. a.txt was changed."))
        XCTAssertEqual(status([run(.failed)]).button, "Try again")
    }

    func testWhatWentWrongHereIsShownEvenWithoutARecord() {
        XCTAssertEqual(
            status([run(.succeeded)], outcome: .failed("Codex was not found.")),
            .problem("Codex was not found."))
        XCTAssertEqual(
            status([], outcome: .tampered(["HEAD moved.", "a.txt was changed."])),
            .problem("The agent changed files, so nothing it found was kept. HEAD moved. a.txt was changed."))
    }
}
