import XCTest
@testable import GitCraft

final class ReviewFileTreeTests: XCTestCase {
    private func file(_ path: String, headers: [String] = []) -> ReviewViewFile {
        ReviewViewFile(
            path: path, additions: 1, deletions: 0, stored: true, notStoredReason: nil,
            rows: headers.map {
                ReviewDiffRow(kind: "header", text: $0, path: path, oldLine: nil, newLine: nil, spans: [])
            },
            diffHash: "h", viewed: false, openComments: 0, totalComments: 0, focusReasons: [])
    }

    /// In the core's reading order, which a tree does not keep.
    private func commented(_ path: String, total: UInt32, open: UInt32) -> ReviewViewFile {
        var made = file(path)
        made.totalComments = total
        made.openComments = open
        return made
    }

    func testOnlyFilesWithCommentsShowOnceThereAreComments() {
        let files = [
            file("quiet.txt"), commented("open.txt", total: 1, open: 1),
            commented("resolved.txt", total: 2, open: 0),
        ]

        XCTAssertEqual(
            ReviewFileTree.shown(files, hasOutside: false).map(\.path), ["open.txt", "resolved.txt"])
    }

    /// Before a review, or after one that raised nothing, the whole diff stays readable.
    func testWithNoCommentsAtAllEveryFileShows() {
        XCTAssertEqual(
            ReviewFileTree.shown(files, hasOutside: false).map(\.path), files.map(\.path))
    }

    func testCommentsOnlyOutsideTheDiffLeaveNoFiles() {
        XCTAssertEqual(ReviewFileTree.shown(files, hasOutside: true), [])
        XCTAssertEqual(
            ReviewFileTree.path(
                movingBy: 1, from: nil, in: [], hasOutside: true, collapsed: []),
            outside)
    }

    private var files: [ReviewViewFile] {
        [file("z.txt"), file("src/b.swift"), file("docs/a.md"), file("src/a.swift")]
    }

    private let outside = ReviewResults.outsidePath

    private func move(
        _ delta: Int, from selected: String?, hasOutside: Bool = false, collapsed: Set<String> = []
    ) -> String? {
        ReviewFileTree.path(
            movingBy: delta, from: selected, in: files, hasOutside: hasOutside, collapsed: collapsed)
    }

    func testAFileIsMarkedAddedDeletedOrModified() {
        let changes = ReviewFileTree.changes([
            file("new", headers: ["diff --git a/new b/new", "new file mode 100644"]),
            file("gone", headers: ["diff --git a/gone b/gone", "deleted file mode 100644"]),
            file("same", headers: ["diff --git a/same b/same", "index 1..2 100644"]),
        ])

        XCTAssertEqual(changes.map(\.status), ["A", "D", "M"])
        XCTAssertEqual(changes.map(\.path), ["new", "gone", "same"])
    }

    func testTheFirstFileIsTheTopOfTheTree() {
        XCTAssertEqual(ReviewFileTree.firstPath(files), "docs/a.md")
        XCTAssertNil(ReviewFileTree.firstPath([]))
    }

    func testArrowsFollowTheTreeAsItIsDrawn() {
        XCTAssertEqual(move(1, from: "docs/a.md"), "src/a.swift")
        XCTAssertEqual(move(1, from: "src/b.swift"), "z.txt")
        XCTAssertEqual(move(-1, from: "src/a.swift"), "docs/a.md")
        XCTAssertNil(move(-1, from: "docs/a.md"))
        XCTAssertNil(move(1, from: "z.txt"))
        XCTAssertEqual(move(1, from: nil), "docs/a.md")
    }

    func testArrowsSkipFilesInAClosedFolder() {
        XCTAssertEqual(move(1, from: "docs/a.md", collapsed: ["src"]), "z.txt")
    }

    func testTheEntryOutsideTheDiffComesLast() {
        XCTAssertEqual(move(1, from: "z.txt", hasOutside: true), outside)
        XCTAssertNil(move(1, from: outside, hasOutside: true))
        XCTAssertEqual(move(-1, from: outside, hasOutside: true), "z.txt")
    }
}
