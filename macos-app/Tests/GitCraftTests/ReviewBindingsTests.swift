import Foundation
import XCTest
@testable import GitCraft

/// One pass through the review calls of the core, to check that the generated bindings carry
/// them. The rules behind them are tested in Rust.
final class ReviewBindingsTests: XCTestCase {
    func testAReviewCanBeMadeShownRunAndDeletedFromSwift() throws {
        let repo = try makeTestRepository(at: temporaryFolderURL("review"))
        defer { try? FileManager.default.removeItem(at: repo) }
        try git(["switch", "-c", "topic"], in: repo)
        try "bravo\n".write(to: repo.appendingPathComponent("b.txt"), atomically: true, encoding: .utf8)
        try git(["add", "b.txt"], in: repo)
        try git(["commit", "-m", "topic"], in: repo)
        try git(["switch", "main"], in: repo)

        let session = try RepoSession(path: repo.path)
        let branch = ReviewRefChoice(name: "topic", kind: .local)
        let base = ReviewRefChoice(name: "main", kind: .local)
        let settings = ReviewSettings(
            agent: ReviewAgent(
                adapter: "claude_code", profileId: nil, model: nil, effort: nil, depth: .standard),
            focus: ReviewFocusToggles(security: false, tests: false, api: false, scope: false),
            contextText: "")

        XCTAssertNil(try session.planReview(branch: branch, base: base).problem)
        let review = try session.createReview(branch: branch, base: base, settings: settings)
        XCTAssertEqual(try session.listReviews().map(\.id), [review.id])
        XCTAssertEqual(try session.readReview(reviewId: review.id).phase, .needsReview)

        let view = try session.reviewView(reviewId: review.id)
        XCTAssertEqual(view.branch, .current)
        XCTAssertEqual(view.files.map(\.path), ["b.txt"])
        XCTAssertTrue(view.files[0].rows.contains { $0.text == "+bravo" })
        XCTAssertNil(view.files[0].notStoredReason)

        let comment = try session.addReviewComment(
            reviewId: review.id,
            comment: NewReviewComment(path: "b.txt", lineStart: 1, lineEnd: 1, body: "Spell it out"))
        XCTAssertEqual(comment.origin, .human)
        let markdown = try session.exportReviewMarkdown(reviewId: review.id, commentIds: nil)
        XCTAssertTrue(markdown.contains("Spell it out"))
        guard case let .unavailable(reason) = try session.reviewChangesSinceLast(reviewId: review.id) else {
            return XCTFail("Nothing has been reviewed yet")
        }
        XCTAssertFalse(reason.isEmpty)

        // Prepared and given up: no agent is started.
        let prepared = try session.prepareReviewRun(
            reviewId: review.id,
            options: ReviewRunOptions(
                adapter: .claudeCode, binaryPath: "/bin/sh", binaryVersion: nil, depth: .quick,
                model: nil, effort: nil, profileEnv: [], secretEnv: []))
        XCTAssertNotNil(prepared.request.workDir)
        try session.discardReviewRun(reviewId: review.id, runId: prepared.runId)
        XCTAssertEqual(try session.readReview(reviewId: review.id).runs.map(\.state), [.cancelled])
        XCTAssertTrue(try session.abandonedReviewWorktrees().isEmpty)

        try session.deleteReview(reviewId: review.id)
        XCTAssertTrue(try session.listReviews().isEmpty)
    }
}
