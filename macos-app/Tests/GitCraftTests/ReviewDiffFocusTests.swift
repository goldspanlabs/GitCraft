import XCTest
@testable import GitCraft

final class ReviewDiffFocusTests: XCTestCase {
    private func rows(_ count: Int) -> [DiffRow] {
        (0..<count).map {
            DiffRow(kind: "addition", text: "\($0)", oldLine: nil, newLine: UInt32($0 + 1), spans: [])
        }
    }

    /// A comment on rows `first` to `last`.
    private func entry(_ id: String, _ first: Int, _ last: Int) -> ReviewCardEntry {
        ReviewCardEntry(
            afterRow: last,
            card: ReviewCardModel(
                id: id, place: "", severity: .high, title: "", body: "", suggestion: nil, isNew: false,
                resolvedBy: nil, resolvedReason: nil, note: nil),
            firstRow: first >= 0 ? first : nil)
    }

    private func focus(
        _ count: Int, _ entries: [ReviewCardEntry], revealed: IndexSet = [], full: Bool = false
    ) -> ReviewDiffFocus {
        ReviewDiffFocus.of(rows: rows(count), entries: entries, revealed: revealed, full: full)
    }

    private func texts(_ focus: ReviewDiffFocus) -> [String] { focus.rows.map(\.text) }

    private func numbers(_ ranges: [ClosedRange<Int>]) -> [String] {
        ranges.flatMap { $0.map(String.init) }
    }

    func testWithoutACommentOnALineTheWholeDiffShows() {
        for entries in [[], [entry("top", -1, -1)]] {
            let shown = focus(50, entries)

            XCTAssertEqual(shown.rows.count, 50)
            XCTAssertEqual(shown.gaps, [])
            XCTAssertEqual(shown.entries, entries)
        }
    }

    func testACommentShowsItsLinesWithFiveAboveAndThreeBelow() {
        let shown = focus(100, [entry("c", 40, 42), entry("top", -1, -1)])

        XCTAssertEqual(texts(shown), numbers([35...45]))
        XCTAssertEqual(shown.entries.map(\.afterRow), [7, -1])
        XCTAssertEqual(shown.gaps.map(\.hidden), [0..<35, 46..<100])
        XCTAssertEqual(shown.gaps.map(\.afterRow), [-1, 10])
    }

    func testNearbyCommentsShareABlockAndShortGapsAreNotHidden() {
        // The blocks end at 13 and start at 17: three lines between, too few to hide.
        let near = focus(60, [entry("a", 10, 10), entry("b", 22, 22)])
        XCTAssertEqual(texts(near), numbers([5...25]))
        XCTAssertEqual(near.gaps.map(\.hidden), [0..<5, 26..<60])

        let apart = focus(60, [entry("a", 10, 10), entry("b", 40, 40)])
        XCTAssertEqual(texts(apart), numbers([5...13, 35...43]))
        XCTAssertEqual(apart.gaps.map(\.hidden), [0..<5, 14..<35, 44..<60])
        XCTAssertEqual(apart.entries.map(\.afterRow), [5, 14])
    }

    func testAFewLinesAtAnEdgeAreShown() {
        let shown = focus(16, [entry("c", 8, 10)])

        XCTAssertEqual(shown.rows.count, 16)
        XCTAssertEqual(shown.gaps, [])
    }

    func testOpeningAGapShowsTheLinesNextToWhatIsShown() {
        let shown = focus(200, [entry("a", 60, 60), entry("b", 130, 130)])
        let gaps = shown.gaps

        XCTAssertEqual(gaps[0].opened, IndexSet(35..<55), "above the first block: upwards")
        XCTAssertEqual(gaps[1].opened, IndexSet(64..<84), "between: on from the block above")
        XCTAssertEqual(gaps[2].opened, IndexSet(134..<154), "below the last: downwards")

        let opened = focus(
            200, [entry("a", 60, 60), entry("b", 130, 130)], revealed: gaps[2].opened)
        XCTAssertEqual(opened.gaps.last?.hidden, 154..<200)
    }

    func testAShortGapOpensWhole() {
        let gap = focus(30, [entry("c", 20, 20)]).gaps[0]

        XCTAssertEqual(gap.opened, IndexSet(0..<15))
        XCTAssertEqual(gap.title, "Show 15 hidden lines")
        XCTAssertEqual(focus(100, [entry("c", 90, 90)]).gaps[0].title, "Show 20 of 85 hidden lines")
    }

    func testTheFullDiffHidesNothing() {
        let shown = focus(100, [entry("c", 50, 50)], full: true)

        XCTAssertEqual(shown.rows.count, 100)
        XCTAssertEqual(shown.entries.map(\.afterRow), [50])
        XCTAssertEqual(shown.gaps, [])
    }
}
