import XCTest
@testable import GitCraft

/// Reviews are the repository's: they run and read the same from its main folder and from a
/// linked worktree.
@MainActor
final class ReviewWorktreeTests: XCTestCase {
    private var stand: ReviewAgentStandIn!
    private var main: RepoSession!
    private var runner: ReviewRunner!
    private var linked: URL!

    override func setUp() async throws {
        stand = try ReviewAgentStandIn()
        main = try RepoSession(path: stand.repo.path)
        runner = ReviewRunner()
        linked = stand.root.appendingPathComponent("linked", isDirectory: true)
    }

    override func tearDown() async throws {
        runner.shutdown()
        stand.remove()
    }

    /// A linked worktree on a branch of its own, or on `branch`.
    private func addWorktree(on branch: String? = nil) throws -> RepoSession {
        if let branch {
            try git(["worktree", "add", "-q", linked.path, branch], in: stand.repo)
        } else {
            try git(["worktree", "add", "-q", "-b", "work", linked.path, "main"], in: stand.repo)
        }
        return try RepoSession(path: linked.path)
    }

    private func key(_ review: Review) -> ReviewRunner.Key {
        ReviewRunner.Key(repository: main.commonDir(), reviewID: review.id)
    }

    private func status(_ folder: URL) throws -> String {
        try git(["status", "--porcelain"], in: folder)
    }

    private func run(_ review: Review, from session: RepoSession) async throws {
        try stand.letTheAgentAnswer()
        runner.start(reviewID: review.id, session: session, agents: try stand.agents())
        await runner.wait(for: ReviewRunner.Key(repository: session.commonDir(), reviewID: review.id))
    }

    /// Creates, runs, and replies from `session`, and reads the result from `other`.
    private func reviewAndReply(
        from session: RepoSession, readBy other: RepoSession,
        file: StaticString = #filePath, line: UInt = #line
    ) async throws {
        XCTAssertEqual(session.commonDir(), other.commonDir(), file: file, line: line)
        let review = try stand.createReview(in: session)
        try await run(review, from: session)
        XCTAssertEqual(runner.outcomes[key(review)], .saved, file: file, line: line)
        let comment = try XCTUnwrap(other.readReview(reviewId: review.id).comments.first)
        let message = try session.addReviewMessage(
            reviewId: review.id, commentId: comment.id, text: "Why?")

        runner.startReply(
            ReviewRunner.Reply(commentID: comment.id, messageID: message.id), reviewID: review.id,
            session: session, agents: try stand.agents(answer: ReviewAgentStandIn.reply))
        await runner.wait(for: key(review))

        XCTAssertEqual(runner.replyFailures, [:], file: file, line: line)
        for reader in [session, other] {
            let view = try reader.reviewView(reviewId: review.id)
            XCTAssertEqual(view.detail.comments.map(\.title), ["Check this"], file: file, line: line)
            XCTAssertEqual(
                view.detail.conversation.messages.map(\.text), ["Why?", "Because."],
                file: file, line: line)
            XCTAssertEqual(view.files.map(\.path), ["b.txt"], file: file, line: line)
        }
        XCTAssertEqual(stand.worktrees(), [], file: file, line: line)
        XCTAssertEqual(try status(stand.repo), "", file: file, line: line)
    }

    func testAReviewAndReplyRunTheSameFromTheMainFolder() async throws {
        let other = try addWorktree()

        try await reviewAndReply(from: main, readBy: other)

        XCTAssertEqual(try status(linked), "")
    }

    func testAReviewAndReplyRunTheSameFromALinkedWorktree() async throws {
        let session = try addWorktree()

        try await reviewAndReply(from: session, readBy: main)

        XCTAssertEqual(try status(linked), "")
    }

    func testAResolutionInOneWorktreeShowsInAnother() async throws {
        let session = try addWorktree()
        let review = try stand.createReview(in: session)
        try await run(review, from: session)
        let comment = try XCTUnwrap(main.readReview(reviewId: review.id).comments.first)

        _ = try session.setReviewCommentStatus(
            reviewId: review.id, commentId: comment.id, status: .resolved)

        XCTAssertEqual(try main.readReview(reviewId: review.id).comments.map(\.status), [.resolved])
        XCTAssertEqual(try main.listReviews().map(\.resolvedComments), [1])
    }

    func testOnlyCommitsAreReviewedOfABranchCheckedOutElsewhere() async throws {
        _ = try addWorktree(on: "topic")
        let edited = linked.appendingPathComponent("b.txt")
        let added = linked.appendingPathComponent("new.txt")
        try "not committed\n".write(to: edited, atomically: true, encoding: .utf8)
        try "untracked\n".write(to: added, atomically: true, encoding: .utf8)
        let before = try status(linked)

        let review = try stand.createReview(in: main)
        try await run(review, from: main)

        XCTAssertEqual(runner.outcomes[key(review)], .saved)
        let view = try main.reviewView(reviewId: review.id)
        XCTAssertEqual(view.files.map(\.path), ["b.txt"])
        let text = view.files.flatMap(\.rows).map(\.text).joined(separator: "\n")
        XCTAssertTrue(text.contains("bravo"), text)
        XCTAssertFalse(text.contains("not committed"), text)
        XCTAssertEqual(try String(contentsOf: edited, encoding: .utf8), "not committed\n")
        XCTAssertEqual(try String(contentsOf: added, encoding: .utf8), "untracked\n")
        XCTAssertEqual(try status(linked), before)
    }

    func testAReviewOutlivesTheWorktreeItWasRunFrom() async throws {
        let session = try addWorktree()
        let review = try stand.createReview(in: session)
        try await run(review, from: session)

        try git(["worktree", "remove", linked.path], in: stand.repo)

        XCTAssertFalse(FileManager.default.fileExists(atPath: linked.path))
        let view = try main.reviewView(reviewId: review.id)
        XCTAssertEqual(view.detail.comments.map(\.title), ["Check this"])
        try await run(review, from: main)
        XCTAssertEqual(runner.outcomes[key(review)], .saved)
    }

    /// Open item C5.
    func testAWorktreeRemovedDuringARun() async throws {
        let session = try addWorktree()
        let review = try stand.createReview(in: session)
        runner.start(reviewID: review.id, session: session, agents: try stand.agents())
        try await stand.waitFor("the agent") { stand.agentStarted }

        try git(["worktree", "remove", linked.path], in: stand.repo)
        try stand.letTheAgentAnswer()
        await runner.wait(for: key(review))

        XCTAssertNil(runner.active[key(review)])
        let detail = try main.readReview(reviewId: review.id)
        XCTAssertFalse(detail.runs.contains { $0.state == .queued || $0.state == .running })
        XCTAssertEqual(runner.outcomes[key(review)], .saved)
        XCTAssertEqual(detail.comments.map(\.title), ["Check this"])
        XCTAssertEqual(stand.worktrees(), [])

        try await run(review, from: main)
        XCTAssertEqual(runner.outcomes[key(review)], .saved)
    }
}
