@testable import GitCraft
import XCTest

@MainActor
final class ReviewTerminalLoopTests: XCTestCase {
    func testWorkingTreeCommentTouchedDetectionAndTerminalPayloadThroughUniFFI() async throws {
        let temp = FileManager.default.temporaryDirectory
            .appendingPathComponent("gitcraft-m4-test-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: temp) }

        try initRepository(path: temp.path, initialBranch: "main")
        let session = try RepoSession(path: temp.path)

        let fileA = temp.appendingPathComponent("hello.txt")
        try "line 1\n".write(to: fileA, atomically: true, encoding: .utf8)
        try session.stage(path: "hello.txt")
        _ = try session.commitWithOptions(message: "initial", skipHooks: true, amend: false)

        _ = try session.createBranch(branchName: "feat/m4", startPoint: nil, checkout: true)
        try "line 1\nline 2\n".write(to: fileA, atomically: true, encoding: .utf8)
        try session.stage(path: "hello.txt")
        _ = try session.commitWithOptions(message: "feat change", skipHooks: true, amend: false)

        let settings = ReviewSettings(
            agent: ReviewAgent(
                adapter: "claude-code",
                profileId: nil,
                model: nil,
                effort: nil,
                depth: .standard
            ),
            focus: ReviewFocusToggles(security: false, tests: false, api: false, scope: false),
            contextText: ""
        )
        let review = try session.createReview(
            branch: ReviewRefChoice(name: "feat/m4", kind: .local),
            base: ReviewRefChoice(name: "main", kind: .local),
            settings: settings
        )

        let comment = try session.addWorkingTreeComment(
            reviewId: review.id,
            comment: NewReviewComment(
                path: "hello.txt",
                lineStart: 2,
                lineEnd: 2,
                body: "Tighten this wording."
            )
        )
        XCTAssertEqual(comment.origin, .human)
        XCTAssertEqual(comment.path, "hello.txt")

        // Before modifying hello.txt, touched list is empty.
        XCTAssertEqual(try session.touchedReviewCommentIds(reviewId: review.id), [])

        // Modify hello.txt in working tree -> touched list includes comment.id.
        try "line 1\nline 2 revised\n".write(to: fileA, atomically: true, encoding: .utf8)
        XCTAssertEqual(try session.touchedReviewCommentIds(reviewId: review.id), [comment.id])

        // Short review -> inline paste payload without written file or trailing newline.
        let payload = try session.prepareReviewTerminalPayload(reviewId: review.id, commentIds: nil)
        XCTAssertEqual(payload.commentCount, 1)
        XCTAssertNil(payload.writtenFilePath)
        XCTAssertTrue(payload.pasteText.contains("Tighten this wording."))
        XCTAssertFalse(payload.pasteText.hasSuffix("\n"))
    }
}
