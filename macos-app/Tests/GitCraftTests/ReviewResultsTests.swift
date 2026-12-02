import XCTest
@testable import GitCraft

@MainActor
final class ReviewResultsTests: XCTestCase {
    private static var cachedBase: ReviewView?
    /// A real view, whose files, runs, and comments each test replaces.
    private var base: ReviewView!

    override func setUp() async throws {
        if let cached = Self.cachedBase {
            base = cached
            return
        }
        let stand = try ReviewAgentStandIn()
        defer { stand.remove() }
        let session = try RepoSession(path: stand.repo.path)
        let review = try stand.createReview(in: session)
        let built = try session.reviewView(reviewId: review.id)
        Self.cachedBase = built
        base = built
    }

    private func row(_ kind: String, _ text: String, line: UInt32? = nil) -> ReviewDiffRow {
        ReviewDiffRow(kind: kind, text: text, path: "a.txt", oldLine: nil, newLine: line, spans: [])
    }

    /// Two header lines, a hunk line, and two added lines.
    private var rows: [ReviewDiffRow] {
        [
            row("header", "diff --git a/a.txt b/a.txt"), row("header", "+++ b/a.txt"),
            row("hunk", "@@ -0,0 +1,2 @@"), row("addition", "+one", line: 1),
            row("addition", "+two", line: 2),
        ]
    }

    private func file(_ path: String) -> ReviewViewFile {
        ReviewViewFile(
            path: path, additions: 2, deletions: 0, stored: true, notStoredReason: nil, rows: rows,
            diffHash: "h", viewed: false, openComments: 0, totalComments: 0, focusReasons: [])
    }

    private func comment(
        _ id: String, severity: ReviewSeverity = .medium, run: String? = "r1",
        status: ReviewCommentStatus = .open, resolvedBy: ReviewResolver? = nil,
        checks: [ReviewCommentCheck] = [], created: UInt64 = 1
    ) -> ReviewComment {
        ReviewComment(
            id: id, reviewId: "review", runId: run, origin: .agent, commitOid: "head", path: "a.txt",
            lineStart: 1, lineEnd: 1, severity: severity, category: "bug", title: "Title \(id)",
            rationale: "Why \(id)", suggestedPatch: nil, confidence: nil, status: status,
            resolvedBy: resolvedBy, reopenedAtMs: nil, checks: checks, createdAtMs: created,
            updatedAtMs: created)
    }

    private func placed(
        _ id: String, row: UInt32?, path: String = "a.txt", start: UInt32 = 1, end: UInt32 = 1,
        outdated: Bool = false
    ) -> ReviewPlacedComment {
        ReviewPlacedComment(
            commentId: id, path: path, lineStart: start, lineEnd: end, rowIndex: row, outdated: outdated)
    }

    private func run(
        _ id: String, state: ReviewRunOutcome = .succeeded, summary: String? = nil,
        counts: ReviewCounts? = nil, kind: ReviewRunKind = .review
    ) -> ReviewRun {
        ReviewRun(
            id: id, reviewId: "review", kind: kind, supervisorRunId: nil, headOid: "head", baseOid: "b",
            mergeBaseOid: "m", state: state, startedAtMs: nil, finishedAtMs: nil, modelUsed: nil,
            inputTokens: nil, outputTokens: nil, error: nil, droppedItems: 0, summary: summary,
            suggestedVerdict: nil, counts: counts, owner: nil, rawOutput: nil)
    }

    private func view(
        _ comments: [ReviewComment], _ places: [ReviewPlacedComment], runs: [ReviewRun] = []
    ) -> ReviewView {
        var view = base!
        view.files = [file("a.txt")]
        view.detail.comments = comments
        view.detail.runs = runs
        view.comments = places
        return view
    }

    private func at(_ view: ReviewView, path: String = "a.txt") -> [String] {
        ReviewResults.cards(in: view, path: path).map { "\($0.afterRow):\($0.card.id)" }
    }

    func testARowIsFoundAfterTheHeaderLinesAreLeftOut() {
        XCTAssertEqual(ReviewText.rows(rows).map(\.text), ["@@ -0,0 +1,2 @@", "+one", "+two"])
        let view = view([comment("c")], [placed("c", row: 4)])

        XCTAssertEqual(at(view), ["2:c"])
    }

    func testEveryCommentIsShownExactlyOnce() {
        let comments = ["header", "offDiff", "outdated", "gone", "line"].map { comment($0) }
        let view = view(comments, [
            placed("header", row: 0, start: 0, end: 0),
            placed("offDiff", row: nil, start: 40, end: 40),
            placed("outdated", row: nil, outdated: true),
            placed("gone", row: nil, path: "gone.txt", outdated: true),
            placed("line", row: 3),
        ])

        let inFile = ReviewResults.cards(in: view, path: "a.txt")
        let outside = ReviewResults.outsideDiff(view)

        XCTAssertEqual(inFile.map { "\($0.afterRow):\($0.card.id)" },
                       ["-1:header", "-1:offDiff", "-1:outdated", "1:line"])
        XCTAssertEqual(inFile.map(\.card.note), [nil, "Not in the shown lines", "Outdated", nil])
        XCTAssertEqual(outside.map(\.id), ["gone"])
        XCTAssertEqual(outside.first?.note, "Outdated")
        XCTAssertEqual(outside.first?.place, "gone.txt, line 1")
    }

    func testCommentsOnOneLineAreOrderedBySeverityThenAge() {
        let view = view(
            [
                comment("late", severity: .medium, created: 3), comment("high", severity: .high, created: 5),
                comment("early", severity: .medium, created: 2),
            ],
            [placed("late", row: 3), placed("high", row: 3), placed("early", row: 3)])

        XCTAssertEqual(at(view), ["1:high", "1:early", "1:late"])
    }

    func testACardSaysWhereAndWhatItIs() {
        let view = view(
            [comment("c")], [placed("c", row: 3, start: 4, end: 9)], runs: [run("r1")])

        let card = ReviewResults.cards(in: view, path: "a.txt")[0].card

        XCTAssertEqual(card.place, "lines 4–9")
        XCTAssertEqual(card.title, "Title c")
        XCTAssertEqual(card.body, "Why c")
        XCTAssertTrue(card.isNew)
        XCTAssertNil(card.resolvedBy)
        XCTAssertFalse(card.startsCollapsed)
    }

    func testACardKnowsTheFirstShownRowOfItsLines() {
        let view = view([comment("c")], [placed("c", row: 4, start: 1, end: 2)])
        let top = self.view([comment("c")], [placed("c", row: nil, start: 40, end: 40)])

        XCTAssertEqual(ReviewResults.cards(in: view, path: "a.txt").map(\.firstRow), [1])
        XCTAssertEqual(ReviewResults.cards(in: top, path: "a.txt").map(\.firstRow), [nil])
    }

    func testAWholeFileCommentSaysSo() {
        let view = view([comment("c")], [placed("c", row: 0, start: 0, end: 0)])

        XCTAssertEqual(ReviewResults.cards(in: view, path: "a.txt")[0].card.place, "whole file")
    }

    func testAFixedCommentIsResolvedWithItsReasonAndNotNew() {
        let fixed = ReviewCommentCheck(
            runId: "r2", headOid: "head", report: .fixed, anchor: nil, reason: "It checks now.")
        let view = view(
            [comment("c", run: "r1", status: .resolved, resolvedBy: .agent, checks: [fixed])],
            [placed("c", row: 3)], runs: [run("r1"), run("r2")])

        let card = ReviewResults.cards(in: view, path: "a.txt")[0].card

        XCTAssertFalse(card.isNew)
        XCTAssertEqual(card.resolvedBy, .agent)
        XCTAssertEqual(card.resolvedReason, "It checks now.")
        XCTAssertTrue(card.startsCollapsed)
    }

    /// As on GitHub: only a resolved comment is put away.
    func testEveryUnresolvedCommentStartsOpenWhateverItsSeverity() {
        let view = view(
            [
                comment("low", severity: .low), comment("info", severity: .info),
                comment("done", severity: .high, status: .resolved, resolvedBy: .agent),
            ],
            [placed("low", row: 3), placed("info", row: 4), placed("done", row: 4)])

        let collapsed = Dictionary(
            uniqueKeysWithValues: ReviewResults.cards(in: view, path: "a.txt")
                .map { ($0.card.id, $0.card.startsCollapsed) })

        XCTAssertEqual(collapsed, ["low": false, "info": false, "done": true])
    }

    private func cards(_ comments: [ReviewComment]) -> [ReviewCardModel] {
        let view = view(comments, comments.map { placed($0.id, row: 3) })
        return ReviewResults.cards(in: view, path: "a.txt").map(\.card)
    }

    func testAnOpenCardOffersToResolveAndAResolvedOneToUnresolve() {
        let open = cards([comment("c")])[0]
        XCTAssertEqual(open.statusTitle, "Resolve conversation")
        XCTAssertEqual(open.statusChange, .resolved)
        for resolver in [ReviewResolver.user, .agent] {
            let resolved = cards([comment("c", status: .resolved, resolvedBy: resolver)])[0]
            XCTAssertEqual(resolved.statusTitle, "Unresolve conversation")
            XCTAssertEqual(resolved.statusChange, .open)
        }
    }

    func testAResetCardStartsAsItsStatusSays() {
        let open = cards([comment("c")])[0]
        let resolved = cards([comment("c", status: .resolved, resolvedBy: .user)])[0]
        for presses in 1...2 {
            var state = ReviewCardState()
            for _ in 0..<presses { state.toggle(open) }

            state.reset("c")

            XCTAssertFalse(state.isOpen(resolved))
            XCTAssertTrue(state.isOpen(open))
        }
    }

    func testOnlyOpenCardsAreCounted() {
        let done = comment("done", status: .resolved, resolvedBy: .user)

        XCTAssertEqual(ReviewResults.openCount(cards([comment("c"), done])), 1)
        XCTAssertEqual(ReviewResults.openCount(cards([done])), 0)
    }

    func testACardBeingSavedIsDrawnAgain() {
        let entries = [ReviewCardEntry(afterRow: 0, card: cards([comment("c")])[0])]
        let state = ReviewCardState()

        XCTAssertNotEqual(
            state.diffCards(entries, saving: ["c"])[0].revision, state.diffCards(entries)[0].revision)
    }

    func testSummariesAreNewestFirstAndCountWhatChanged() {
        let view = view([], [], runs: [
            run("r1", summary: "First.", counts: ReviewCounts(fixed: 0, stillOpen: 0, new: 3)),
            run("r2", state: .failed),
            run("r3", summary: "Second.", counts: ReviewCounts(fixed: 1, stillOpen: 2, new: 0)),
            run("r4", kind: .followUp),
        ])

        let summaries = ReviewResults.summaries(view.detail)

        XCTAssertEqual(summaries.map(\.id), ["r3", "r1"])
        XCTAssertEqual(summaries.map(\.text), ["Second.", "First."])
        XCTAssertEqual(summaries.map(\.counts), ["1 fixed · 2 still open", "3 new"])
        XCTAssertEqual(summaries.map(\.isEmpty), [false, false])
    }

    func testAReviewWithNothingToRaiseSaysSo() {
        let view = view([], [], runs: [
            run("r1", summary: "Fine.", counts: ReviewCounts(fixed: 0, stillOpen: 0, new: 0))
        ])

        let summary = ReviewResults.summaries(view.detail)[0]

        XCTAssertTrue(summary.isEmpty)
        XCTAssertEqual(summary.counts, "No findings. The reviewer found nothing to raise.")
    }

    // MARK: - decisions

    private func finished(_ run: String, _ decision: ReviewDecision, _ summary: String = "") -> FinishedReview {
        FinishedReview(runId: run, decision: decision, summary: summary, finishedAtMs: 1)
    }

    func testTheLatestDecisionOfTheLatestReviewCounts() {
        var detail = view([], [], runs: [run("r1"), run("r2")]).detail
        XCTAssertNil(ReviewResults.currentDecision(detail))

        detail.review.finished = [finished("r1", .approve)]
        XCTAssertNil(ReviewResults.currentDecision(detail), "an earlier review's")

        detail.review.finished = [finished("r1", .approve), finished("r2", .comment, "Later"), finished("r2", .requestChanges, "Latest")]
        XCTAssertEqual(
            ReviewResults.currentDecision(detail),
            ReviewDecisionModel(decision: .requestChanges, summary: "Latest"))
    }

    func testAReviewCanBeFinishedOnceItHasSucceeded() {
        XCTAssertFalse(ReviewResults.canFinish(view([], [], runs: []).detail))
        XCTAssertFalse(ReviewResults.canFinish(view([], [], runs: [run("r1", state: .failed)]).detail))
        XCTAssertFalse(ReviewResults.canFinish(view([], [], runs: [run("r1", kind: .followUp)]).detail))
        XCTAssertTrue(ReviewResults.canFinish(view([], [], runs: [run("r1")]).detail))
    }

    func testTheSheetStartsFromTheCurrentDecision() {
        let none = ReviewFinishSheet.start(from: nil)
        XCTAssertEqual(none.decision, .comment)
        XCTAssertEqual(none.summary, "")
        let kept = ReviewFinishSheet.start(from: ReviewDecisionModel(decision: .approve, summary: "Fine."))
        XCTAssertEqual(kept.decision, .approve)
        XCTAssertEqual(kept.summary, "Fine.")
    }

    func testDecisionLinesSaySoWithTheSummary() {
        XCTAssertEqual(
            ReviewText.decisionLine(ReviewDecisionModel(decision: .approve, summary: "")),
            "You approved this review")
        XCTAssertEqual(
            ReviewText.decisionLine(ReviewDecisionModel(decision: .requestChanges, summary: "Fix it.")),
            "You requested changes: Fix it.")
        XCTAssertEqual(
            ReviewText.decisionLine(ReviewDecisionModel(decision: .comment, summary: "Look.")),
            "You commented: Look.")
    }

    // MARK: - threads

    private func said(
        _ id: String, on comment: String, role: ReviewMessageRole = .user,
        kind: ReviewMessageKind = .text, state: ReviewMessageState = .sent
    ) -> ReviewMessage {
        ReviewMessage(
            id: id, reviewId: "review", role: role, kind: kind, text: "Text \(id)",
            pointer: ReviewPointer(commentId: comment, path: nil, lineStart: nil, lineEnd: nil),
            state: state, runId: nil, createdAtMs: 0)
    }

    private func threaded(_ messages: [ReviewMessage]) -> ReviewCardModel {
        var view = view([comment("c")], [placed("c", row: 3)])
        view.detail.conversation.messages = messages
        return ReviewResults.cards(in: view, path: "a.txt")[0].card
    }

    func testACardCarriesItsThreadInOrder() {
        let card = threaded([
            said("one", on: "c", state: .delivered), said("elsewhere", on: "other"),
            said("two", on: "c", role: .agent, kind: .answer),
        ])

        XCTAssertEqual(card.replies.map(\.id), ["one", "two"])
        XCTAssertEqual(card.replies.map(\.isUser), [true, false])
        XCTAssertEqual(card.replies.map(\.text), ["Text one", "Text two"])
    }

    func testOnlyUserAndReviewerMessagesShow() {
        let card = threaded([
            said("pasted", on: "c", kind: .pasted), said("note", on: "c", role: .system),
            said("rule", on: "c", kind: .standingInstruction), said("mine", on: "c"),
        ])

        XCTAssertEqual(card.replies.map(\.id), ["mine"])
    }

    func testTheLastUndeliveredReplyIsUnanswered() {
        XCTAssertEqual(threaded([said("a", on: "c"), said("b", on: "c")]).unanswered, "b")
        XCTAssertEqual(threaded([said("q", on: "c", state: .queued)]).unanswered, "q")
    }

    func testAnAnsweredThreadHasNothingUnanswered() {
        XCTAssertNil(threaded([]).unanswered)
        XCTAssertNil(threaded([said("a", on: "c", state: .delivered)]).unanswered)
        XCTAssertNil(
            threaded([said("a", on: "c"), said("b", on: "c", role: .agent, kind: .answer)]).unanswered)
    }

    // MARK: - whether a reply can be sent

    private func gate(
        status: ReviewRunStatus? = .reviewed, agentProblem: String? = nil, pending: Bool = false
    ) -> String? {
        ReviewReplyGate.reason(status: status, agentProblem: agentProblem, ownReplyPending: pending)
    }

    /// A second reply on a comment whose reply is still being answered would leave the thread
    /// in an order the card cannot show.
    func testACommentWhoseReplyIsWaitingTakesNoAnother() {
        XCTAssertEqual(gate(pending: true), "Waiting for the reviewer to answer your reply.")
        XCTAssertEqual(gate(status: .runningElsewhere, pending: true), "Another GitCraft is working on this review.")
    }

    /// A reply waits for a run of this GitCraft, so only another one, or the agent, is in the way.
    func testAReplyCanBeSentWhateverIsUnderWayHere() {
        XCTAssertNil(gate())
        XCTAssertNil(gate(status: .problem("Broken.")))
        let active = ReviewRunner.Active(stage: .running, startedAt: Date(), activity: [])
        XCTAssertNil(gate(status: .running(active)))
    }

    func testEachThingInTheWaySaysSo() {
        XCTAssertEqual(gate(status: .runningElsewhere), "Another GitCraft is working on this review.")
        XCTAssertEqual(gate(agentProblem: "Signed out."), "Signed out.")
    }

    func testAQueuedOrBusyCardIsDrawnAgain() {
        func reply(queued: Bool = false, busy: Bool = false) -> ReviewCardReply {
            ReviewCardReply(
                draft: ReviewDraft(), agentName: "Claude Code", aiEnabled: true, blocked: nil,
                isPosting: false, answering: nil, failure: nil, isQueued: queued, isBusy: busy,
                onPost: {}, onAskAgain: {}, onCancel: {})
        }
        XCTAssertNotEqual(reply(queued: true).state, reply().state)
        XCTAssertNotEqual(reply(busy: true).state, reply().state)
    }
}

@MainActor
final class ReviewCardStateTests: XCTestCase {
    private func card(_ id: String, resolved: Bool = false, title: String = "t") -> ReviewCardModel {
        ReviewCardModel(
            id: id, place: "line 1", severity: .high, title: title, body: "b", suggestion: nil,
            isNew: false, resolvedBy: resolved ? .agent : nil, resolvedReason: nil, note: nil)
    }

    func testACardStartsAsItsKindSaysAndStaysAsThePersonLeftIt() {
        var state = ReviewCardState()
        XCTAssertTrue(state.isOpen(card("high")))
        XCTAssertFalse(state.isOpen(card("done", resolved: true)))

        state.toggle(card("high"))
        state.toggle(card("done", resolved: true))

        XCTAssertFalse(state.isOpen(card("high", title: "read again")))
        XCTAssertTrue(state.isOpen(card("done", resolved: true)))
    }

    func testChoosingAFileGoesToItsFirstUnresolvedComment() {
        func entry(_ id: String, resolved: Bool = false) -> ReviewCardEntry {
            ReviewCardEntry(
                afterRow: 0,
                card: ReviewCardModel(
                    id: id, place: "line 1", severity: .high, title: "t", body: "b", suggestion: nil,
                    isNew: false, resolvedBy: resolved ? .agent : nil, resolvedReason: nil, note: nil))
        }

        XCTAssertEqual(
            ReviewCardEntry.jumpTarget([entry("done", resolved: true), entry("open"), entry("later")]),
            "open")
        XCTAssertEqual(ReviewCardEntry.jumpTarget([entry("done", resolved: true)]), "done")
        XCTAssertNil(ReviewCardEntry.jumpTarget([]))
    }

    /// The table redraws a card, and nothing else, when its revision changes.
    func testARevisionChangesOnlyWithWhatTheCardShows() {
        var state = ReviewCardState()
        let entries = [ReviewCardEntry(afterRow: 2, card: card("a"))]
        let first = state.diffCards(entries)

        XCTAssertEqual(state.diffCards(entries), first)
        XCTAssertEqual(first.map(\.afterRow), [2])

        state.toggle(card("a"))
        XCTAssertNotEqual(state.diffCards(entries)[0].revision, first[0].revision)

        state.toggle(card("a"))
        let renamed = [ReviewCardEntry(afterRow: 2, card: card("a", title: "other"))]
        XCTAssertNotEqual(state.diffCards(renamed)[0].revision, first[0].revision)
    }

    func testACardIsRedrawnWhenItsReplyStateChangesButNotAsItsAnswerProgresses() {
        let started = Date()
        func reply(
            _ stage: ReviewRunner.Stage? = nil, activity: [String] = [], blocked: String? = nil,
            failure: String? = nil, aiEnabled: Bool = true, draft: ReviewDraft? = nil
        ) -> ReviewCardReply {
            ReviewCardReply(
                draft: draft ?? ReviewDraft(), agentName: "Claude Code", aiEnabled: aiEnabled, blocked: blocked,
                isPosting: false,
                answering: stage.map {
                    ReviewRunner.Active(stage: $0, startedAt: started, activity: activity)
                },
                failure: failure, onPost: {}, onAskAgain: {}, onCancel: {})
        }
        let typed = ReviewDraft()
        typed.text = "typing"

        XCTAssertEqual(reply(draft: typed).state, reply().state)
        XCTAssertEqual(reply(.running, activity: ["Reading"]).state, reply(.running).state)
        for changed in [
            reply(.running), reply(blocked: "Busy."), reply(failure: "Broken."),
            reply(aiEnabled: false),
        ] {
            XCTAssertNotEqual(changed.state, reply().state)
        }
        XCTAssertNotEqual(reply(.saving).state, reply(.running).state)
    }
}
