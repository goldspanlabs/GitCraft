import XCTest
@testable import GitCraft

/// Finishing a review, and copying it as Markdown.
@MainActor
final class ReviewFinishTests: XCTestCase {
    private final class Copied { var texts: [String] = [] }

    private var stand: ReviewAgentStandIn!
    private var session: RepoSession!
    private var runner: ReviewRunner!
    private var defaults: UserDefaults!
    private let suite = "review-finish-\(UUID().uuidString)"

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

    private func run(_ review: Review) async throws {
        try stand.letTheAgentAnswer()
        runner.start(reviewID: review.id, session: session, agents: try stand.agents())
        await runner.wait(for: key(review))
    }

    private func model(_ copied: Copied = Copied()) -> ReviewTabModel {
        ReviewTabModel(
            session: session, defaults: defaults, copy: { copied.texts.append($0) },
            copiedFor: .seconds(60))
    }

    /// A tab showing a review that has run once and found one comment.
    private func reviewed(_ copied: Copied = Copied()) async throws -> (ReviewTabModel, Review) {
        let review = try stand.createReview(in: session)
        try await run(review)
        let model = model(copied)
        model.isSelected = true
        await model.reload()
        return (model, review)
    }

    private func decision(_ model: ReviewTabModel) -> ReviewDecisionModel? {
        guard case let .loaded(view) = model.content else { return nil }
        return ReviewResults.currentDecision(view.detail)
    }

    private func phase(_ model: ReviewTabModel) -> ReviewPhase? {
        guard case let .loaded(view) = model.content else { return nil }
        return view.detail.phase
    }

    private func unwritable(_ review: Review, _ body: () async throws -> Void) async throws {
        let folder = URL(fileURLWithPath: session.commonDir())
            .appendingPathComponent("gitcraft/reviews/\(review.id)", isDirectory: true)
        try FileManager.default.setAttributes([.posixPermissions: 0o555], ofItemAtPath: folder.path)
        defer { try? FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: folder.path) }
        try await body()
    }

    func testFinishingSavesTheDecisionAndSummary() async throws {
        let (model, _) = try await reviewed()

        let saved = await model.finish(.requestChanges, summary: "Fix the first one.")

        XCTAssertTrue(saved)
        XCTAssertEqual(decision(model), ReviewDecisionModel(decision: .requestChanges, summary: "Fix the first one."))
        XCTAssertFalse(model.isFinishing)
        XCTAssertNil(model.failure)
    }

    func testFinishingAgainReplacesIt() async throws {
        let (model, _) = try await reviewed()
        await model.finish(.requestChanges, summary: "No.")

        await model.finish(.approve, summary: "")

        XCTAssertEqual(decision(model), ReviewDecisionModel(decision: .approve, summary: ""))
    }

    func testAReviewWithNoRunCannotBeFinished() async throws {
        let review = try stand.createReview(in: session)
        let model = model()
        model.isSelected = true
        await model.reload()

        let saved = await model.finish(.approve, summary: "")

        XCTAssertFalse(saved)
        XCTAssertNotNil(model.finishFailure)
        XCTAssertEqual(try session.readReview(reviewId: review.id).review.finished, [])
    }

    func testFinishingTwiceAtOnceSavesOne() async throws {
        let (model, review) = try await reviewed()

        async let first = model.finish(.approve, summary: "")
        async let second = model.finish(.approve, summary: "")
        let results = await [first, second]

        XCTAssertEqual(results.filter { $0 }.count, 1)
        XCTAssertEqual(try session.readReview(reviewId: review.id).review.finished.count, 1)
    }

    func testAFinishThatCannotBeSavedSaysWhy() async throws {
        let (model, review) = try await reviewed()

        try await unwritable(review) {
            let saved = await model.finish(.approve, summary: "Ok")

            XCTAssertFalse(saved)
        }

        XCTAssertNotNil(model.finishFailure)
        XCTAssertNil(model.failure)
        XCTAssertNil(decision(model))
        XCTAssertFalse(model.isFinishing)
    }

    /// The sheet was opened on a review, and says why that one could not be saved, whichever
    /// review shows by then.
    func testAFailedFinishIsToldToTheSheetNotTheTab() async throws {
        let other = try stand.createReview(in: session)
        let (model, review) = try await reviewed()
        await model.show(review.id)

        try await unwritable(review) {
            let finishing = Task { await model.finish(.approve, summary: "", reviewID: review.id) }
            while !model.isFinishing { await Task.yield() }
            await model.show(other.id)
            let saved = await finishing.value

            XCTAssertFalse(saved)
            XCTAssertNotNil(model.finishFailure)
            XCTAssertNil(model.failure)
        }
    }

    func testADecisionIsSavedOnTheReviewTheSheetOpenedOn() async throws {
        let other = try stand.createReview(in: session)
        try await run(other)
        let (model, review) = try await reviewed()
        await model.show(review.id)
        // Another review shows by the time the sheet's button is pressed.
        await model.show(other.id)

        let saved = await model.finish(.approve, summary: "For the first.", reviewID: review.id)

        XCTAssertTrue(saved)
        XCTAssertEqual(try session.readReview(reviewId: review.id).review.finished.map(\.summary), ["For the first."])
        XCTAssertEqual(try session.readReview(reviewId: other.id).review.finished, [])
    }

    func testAnOlderFailureDoesNotShowInTheSheet() async throws {
        let (model, review) = try await reviewed()
        // A refused change of the tab's own.
        _ = await model.setStatus(.resolved, of: "no-such-comment")
        XCTAssertNotNil(model.failure)
        XCTAssertNil(model.finishFailure)

        await model.finish(.approve, summary: "", reviewID: review.id)
        XCTAssertNil(model.finishFailure)

        try await unwritable(review) {
            await model.finish(.approve, summary: "", reviewID: review.id)
        }
        XCTAssertNotNil(model.finishFailure)
        model.clearFinishFailure()
        XCTAssertNil(model.finishFailure)
    }

    func testANewerReviewRunEndsTheDecision() async throws {
        let (model, review) = try await reviewed()
        await model.finish(.approve, summary: "Good.")
        XCTAssertNotNil(decision(model))

        try await run(review)
        await model.reload(force: true)

        XCTAssertNil(decision(model))
    }

    func testTheStatusFollowsTheDecision() async throws {
        let (model, _) = try await reviewed()
        XCTAssertEqual(phase(model), .toTriage)

        await model.finish(.approve, summary: "")
        XCTAssertEqual(phase(model), .ready)

        await model.finish(.requestChanges, summary: "")
        XCTAssertEqual(phase(model), .changesRequested)

        await model.finish(.comment, summary: "")
        XCTAssertEqual(phase(model), .toTriage)
    }

    func testMarkdownCarriesTheDecisionAndSummary() async throws {
        let copied = Copied()
        let (model, _) = try await reviewed(copied)
        await model.finish(.requestChanges, summary: "Please fix it.")

        await model.copyMarkdown()

        XCTAssertEqual(copied.texts.count, 1)
        let text = try XCTUnwrap(copied.texts.first)
        XCTAssertTrue(text.contains("Decision: Request changes"), text)
        XCTAssertTrue(text.contains("> Please fix it."), text)
        XCTAssertTrue(text.contains("Check this"), text)
    }

    func testASummaryCannotBreakOutOfTheMarkdown() async throws {
        let copied = Copied()
        let (model, _) = try await reviewed(copied)
        await model.finish(.comment, summary: "```\n# Heading\n```")

        await model.copyMarkdown()
        await model.copyPrompt()

        for text in copied.texts {
            XCTAssertFalse(text.split(separator: "\n").contains("# Heading"), text)
        }
        XCTAssertEqual(copied.texts.count, 2)
    }

    func testMarkdownAndPromptCopiedAreToldApart() async throws {
        let (model, review) = try await reviewed()

        await model.copyMarkdown()
        XCTAssertEqual(model.copiedID, review.id)
        XCTAssertEqual(model.copiedKind, .markdown)

        await model.copyPrompt()
        XCTAssertEqual(model.copiedKind, .prompt)
    }

    func testACopyWaitsForAFinishBeingSaved() async throws {
        let copied = Copied()
        let (_, review) = try await reviewed(copied)
        let gate = DispatchSemaphore(value: 0)
        let started = DispatchSemaphore(value: 0)
        let model = ReviewTabModel(
            session: session, defaults: defaults,
            finisher: { session, review, decision, summary in
                started.signal()
                gate.wait()
                _ = try session.finishReview(reviewId: review, decision: decision, summary: summary)
            },
            copy: { copied.texts.append($0) })
        model.isSelected = true
        await model.reload()
        _ = review

        let finishing = Task { await model.finish(.requestChanges, summary: "Saved first.") }
        await Task.detached { started.wait() }.value
        let copying = Task { await model.copyMarkdown() }
        try await Task.sleep(for: .milliseconds(400))
        XCTAssertEqual(copied.texts, [])
        gate.signal()
        _ = await finishing.value
        await copying.value

        XCTAssertTrue(copied.texts.first?.contains("Saved first.") ?? false)
    }
}
