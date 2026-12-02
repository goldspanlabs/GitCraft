import XCTest
@testable import GitCraft

final class ReviewTextTests: XCTestCase {
    private func file(
        _ path: String, added: UInt32 = 0, deleted: UInt32 = 0, stored: Bool = true, reason: String? = nil
    ) -> ReviewViewFile {
        ReviewViewFile(
            path: path, additions: added, deletions: deleted, stored: stored, notStoredReason: reason,
            rows: [], diffHash: "hash", viewed: false, openComments: 0, totalComments: 0, focusReasons: [])
    }

    func testPhaseTitles() {
        let phases: [ReviewPhase] = [.needsReview, .reviewing, .toTriage, .changesRequested, .ready]

        XCTAssertEqual(
            phases.map(ReviewText.phase),
            ["Needs review", "Reviewing", "Comments open", "Changes requested", "Approved"])
    }

    func testBranchNotes() {
        XCTAssertNil(ReviewText.branchNote(.current))
        XCTAssertEqual(
            ReviewText.branchNote(.moved), "This branch has new commits since this diff was saved.")
        XCTAssertEqual(ReviewText.branchNote(.missing), "This branch no longer exists.")
    }

    func testStatsCountFilesAndLines() {
        XCTAssertEqual(ReviewText.stats([file("a", added: 3, deleted: 1)]), "1 file · +3 −1")
        XCTAssertEqual(
            ReviewText.stats([file("a", added: 3), file("b", added: 2, deleted: 4)]),
            "2 files · +5 −4")
    }

    func testRowsKeepEverythingTheDiffViewDraws() {
        let spans = [StyleSpan]()
        let rows = ReviewText.rows([
            ReviewDiffRow(
                kind: "addition", text: "+bravo", path: "b.txt", oldLine: nil, newLine: 1, spans: spans)
        ])

        XCTAssertEqual(
            rows, [DiffRow(kind: "addition", text: "+bravo", oldLine: nil, newLine: 1, spans: spans)])
    }

    /// As every other diff in the app does.
    func testRowsLeaveOutGitsHeaderLines() {
        let lines = [
            "diff --git a/b.txt b/b.txt", "new file mode 100644", "index 0000000..80e619c",
            "--- /dev/null", "+++ b/b.txt",
        ]
        var rows = lines.map {
            ReviewDiffRow(kind: "header", text: $0, path: "b.txt", oldLine: nil, newLine: nil, spans: [])
        }
        rows.append(ReviewDiffRow(
            kind: "addition", text: "+bravo", path: "b.txt", oldLine: nil, newLine: 1, spans: []))

        XCTAssertEqual(ReviewText.rows(rows).map(\.text), ["+bravo"])
    }

    func testAnEmptyDiffSaysWhy() {
        XCTAssertEqual(ReviewText.emptyDiff(nil), "Select a file.")
        XCTAssertEqual(
            ReviewText.emptyDiff(file(".env", stored: false, reason: "looks like a secret")),
            "Changes not shown: looks like a secret")
        XCTAssertEqual(ReviewText.emptyDiff(file("big", stored: false)), "Changes not shown.")
        XCTAssertEqual(ReviewText.emptyDiff(file("mode")), "No diff content for this file.")
    }

    func testRefNamesAreShortened() {
        XCTAssertEqual(ReviewText.shortRef("refs/heads/feature/x"), "feature/x")
        XCTAssertEqual(ReviewText.shortRef("refs/remotes/origin/main"), "origin/main")
        XCTAssertEqual(ReviewText.shortRef("refs/tags/v1.0"), "v1.0")
    }

    func testTheDeleteQuestionNamesTheBranch() {
        XCTAssertEqual(ReviewText.deleteTitle(branch: "topic"), "Delete the review of 'topic'?")
        XCTAssertEqual(ReviewText.deleteTitle(branch: ""), "Delete this review?")
    }
}
