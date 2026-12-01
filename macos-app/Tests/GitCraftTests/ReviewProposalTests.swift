import XCTest
@testable import GitCraft

/// The reviewer's suggested edits to its own comments.
@MainActor
final class ReviewProposalTests: XCTestCase {
    private var stand: ReviewAgentStandIn!
    private var session: RepoSession!
    private var runner: ReviewRunner!
    private var defaults: UserDefaults!
    private let suite = "review-proposal-\(UUID().uuidString)"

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

    private func kindText(_ withdraw: Bool) -> String {
        withdraw
            ? #"{"kind":"withdraw","target_comment_id":"ID","new_title":null,"new_rationale":null,"new_severity":null}"#
            : #"{"kind":"revise","target_comment_id":"ID","new_title":"New title","new_rationale":"New reason.","new_severity":"low"}"#
    }

    /// A reviewed branch whose reviewer has answered a reply with a proposal about the comment.
    private func proposed(withdraw: Bool = false) async throws
        -> (ReviewTabModel, Review, ReviewComment, ReviewProposal)
    {
        let review = try stand.createReview(in: session)
        try stand.letTheAgentAnswer()
        runner.start(reviewID: review.id, session: session, agents: try stand.agents())
        await runner.wait(for: key(review))
        let comment = try XCTUnwrap(session.readReview(reviewId: review.id).comments.first)
        let message = try session.addReviewMessage(
            reviewId: review.id, commentId: comment.id, text: "Really?")
        let proposal = kindText(withdraw).replacingOccurrences(of: "ID", with: comment.id)
        let answer = "{\"answer\":\"Fair point.\",\"proposals\":[\(proposal)]}"
        runner.startReply(
            ReviewRunner.Reply(commentID: comment.id, messageID: message.id), reviewID: review.id,
            session: session, agents: try stand.agents(answer: answer))
        await runner.wait(for: key(review))
        let model = ReviewTabModel(session: session, defaults: defaults)
        model.isSelected = true
        await model.reload()
        let saved = try XCTUnwrap(session.readReview(reviewId: review.id).conversation.proposals.first)
        return (model, review, comment, saved)
    }

    private func comment(_ review: Review) throws -> ReviewComment {
        try XCTUnwrap(session.readReview(reviewId: review.id).comments.first)
    }

    private func unwritable(_ review: Review, _ body: () async throws -> Void) async throws {
        let folder = URL(fileURLWithPath: session.commonDir())
            .appendingPathComponent("gitcraft/reviews/\(review.id)", isDirectory: true)
        try FileManager.default.setAttributes([.posixPermissions: 0o555], ofItemAtPath: folder.path)
        defer { try? FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: folder.path) }
        try await body()
    }

    func testAPendingProposalShowsOnItsCard() async throws {
        let (model, _, comment, proposal) = try await proposed()
        guard case let .loaded(view) = model.content else { return XCTFail("not loaded") }

        let card = try XCTUnwrap(ReviewResults.cards(in: view, path: "b.txt").first { $0.card.id == comment.id }).card

        XCTAssertEqual(card.proposals.map(\.id), [proposal.id])
        XCTAssertFalse(card.proposals[0].isWithdrawal)
        XCTAssertEqual(card.proposals[0].title, "New title")
        XCTAssertEqual(card.proposals[0].explanation, "New reason.")
        XCTAssertEqual(card.proposals[0].severity, .low)
    }

    func testAWithdrawalIsTold() async throws {
        let (model, _, comment, _) = try await proposed(withdraw: true)
        guard case let .loaded(view) = model.content else { return XCTFail("not loaded") }

        let card = try XCTUnwrap(ReviewResults.cards(in: view, path: "b.txt").first { $0.card.id == comment.id }).card

        XCTAssertEqual(card.proposals.map(\.isWithdrawal), [true])
    }

    func testADecidedProposalShowsNothing() async throws {
        let (model, _, comment, proposal) = try await proposed()
        await model.decide(proposal.id, accept: false)
        guard case let .loaded(view) = model.content else { return XCTFail("not loaded") }

        let card = try XCTUnwrap(ReviewResults.cards(in: view, path: "b.txt").first { $0.card.id == comment.id }).card

        XCTAssertEqual(card.proposals, [])
    }

    func testAcceptingARevisionChangesTheComment() async throws {
        let (model, review, _, proposal) = try await proposed()

        let decided = await model.decide(proposal.id, accept: true)

        XCTAssertTrue(decided)
        let now = try comment(review)
        XCTAssertEqual(now.title, "New title")
        XCTAssertEqual(now.rationale, "New reason.")
        XCTAssertEqual(now.severity, .low)
        XCTAssertEqual(now.status, .open)
        XCTAssertEqual(model.deciding, [])
        guard case let .loaded(view) = model.content else { return XCTFail("not loaded") }
        XCTAssertEqual(view.detail.comments.first?.title, "New title")
    }

    func testAcceptingAWithdrawalResolvesItAsTheReviewer() async throws {
        let (model, review, _, proposal) = try await proposed(withdraw: true)

        await model.decide(proposal.id, accept: true)

        let now = try comment(review)
        XCTAssertEqual(now.status, .resolved)
        XCTAssertEqual(now.resolvedBy, .agent)
    }

    func testRejectingChangesNothing() async throws {
        let (model, review, before, proposal) = try await proposed()

        let decided = await model.decide(proposal.id, accept: false)

        XCTAssertTrue(decided)
        let now = try comment(review)
        XCTAssertEqual(now.title, before.title)
        XCTAssertEqual(now.status, .open)
        XCTAssertEqual(try session.readReview(reviewId: review.id).conversation.proposals.first?.state, .rejected)
    }

    func testDecidingTwiceDecidesOnce() async throws {
        let (model, _, _, proposal) = try await proposed()

        async let first = model.decide(proposal.id, accept: true)
        async let second = model.decide(proposal.id, accept: true)
        let results = await [first, second]

        XCTAssertEqual(results.filter { $0 }.count, 1)
        XCTAssertNil(model.failure)
    }

    func testADecisionThatIsRefusedSaysWhy() async throws {
        let (model, review, _, proposal) = try await proposed()
        _ = try session.setReviewCommentStatus(
            reviewId: review.id, commentId: try comment(review).id, status: .resolved)
        await model.decide(proposal.id, accept: false)

        let again = await model.decide(proposal.id, accept: true)

        XCTAssertFalse(again)
        XCTAssertNotNil(model.failure)
    }

    func testADecisionThatCannotBeSavedLeavesTheProposal() async throws {
        let (model, review, _, proposal) = try await proposed()

        try await unwritable(review) {
            let decided = await model.decide(proposal.id, accept: true)

            XCTAssertFalse(decided)
        }

        XCTAssertNotNil(model.failure)
        XCTAssertEqual(try session.readReview(reviewId: review.id).conversation.proposals.first?.state, .pending)
        XCTAssertEqual(model.deciding, [])
    }

    func testAFailedDecisionDoesNotShowOnAnotherReview() async throws {
        let other = try stand.createReview(in: session)
        let (model, review, _, proposal) = try await proposed()
        await model.show(review.id)

        try await unwritable(review) {
            let deciding = Task { await model.decide(proposal.id, accept: true) }
            while model.deciding.isEmpty { await Task.yield() }
            await model.show(other.id)
            let decided = await deciding.value

            XCTAssertFalse(decided)
            XCTAssertNil(model.failure)
        }
    }

    /// A withdrawal being accepted resolves the comment, so a copy must not go out first.
    func testACopyWaitsForAProposalBeingDecided() async throws {
        let (_, review, comment, proposal) = try await proposed(withdraw: true)
        final class Copied: @unchecked Sendable { var texts: [String] = [] }
        let copied = Copied()
        let gate = DispatchSemaphore(value: 0)
        let started = DispatchSemaphore(value: 0)
        let model = ReviewTabModel(
            session: session, defaults: defaults,
            decider: { session, review, proposal, accept in
                started.signal()
                gate.wait()
                try session.resolveReviewProposal(reviewId: review, proposalId: proposal, accept: accept)
            },
            copy: { copied.texts.append($0) })
        model.isSelected = true
        await model.reload()
        await model.show(review.id)

        let deciding = Task { await model.decide(proposal.id, accept: true) }
        await Task.detached { started.wait() }.value
        let copying = Task { await model.copyPrompt() }
        try await Task.sleep(for: .milliseconds(400))
        XCTAssertEqual(copied.texts, [])
        gate.signal()
        _ = await deciding.value
        await copying.value

        XCTAssertEqual(copied.texts.count, 1)
        XCTAssertFalse(copied.texts[0].contains(comment.title), copied.texts[0])
    }
}
