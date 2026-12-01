import Foundation

/// The part of a file's diff that shows: the lines around its comments, as GitHub shows a
/// comment with the code it is about, with the rest a click away. Only lines of the saved diff
/// can be shown.
struct ReviewDiffFocus: Equatable {
    /// Lines kept above a comment's first line and below its last.
    static let above = 5
    static let below = 3
    /// How many hidden lines one click opens.
    static let step = 20
    /// A shorter stretch is not worth hiding.
    static let smallestGap = 4

    /// A stretch of hidden lines.
    struct Gap: Equatable, Identifiable {
        /// The hidden rows, by their place in the whole diff.
        let hidden: Range<Int>
        /// The shown row it comes after, or -1 for the top.
        let afterRow: Int
        /// The rows one click opens: those next to what is shown above, or below at the top.
        let opened: IndexSet

        var id: String { "gap:\(hidden.lowerBound)" }

        var title: String {
            let count = hidden.count
            if count > ReviewDiffFocus.step { return "Show \(ReviewDiffFocus.step) of \(count) hidden lines" }
            return "Show \(count) hidden line\(count == 1 ? "" : "s")"
        }
    }

    let rows: [DiffRow]
    /// The comments, placed among `rows`.
    let entries: [ReviewCardEntry]
    let gaps: [Gap]

    /// With no comment on a line, or when asked for `full`, the whole diff shows.
    static func of(
        rows: [DiffRow], entries: [ReviewCardEntry], revealed: IndexSet, full: Bool
    ) -> ReviewDiffFocus {
        let whole = ReviewDiffFocus(rows: rows, entries: entries, gaps: [])
        var shown = IndexSet()
        for entry in entries where entry.afterRow >= 0 {
            let first = max(0, (entry.firstRow ?? entry.afterRow) - above)
            let end = min(rows.count, entry.afterRow + below + 1)
            if first < end { shown.insert(integersIn: first..<end) }
        }
        guard !full, !shown.isEmpty else { return whole }
        shown.formUnion(revealed.filteredIndexSet { $0 < rows.count })
        for hidden in IndexSet(integersIn: 0..<rows.count).subtracting(shown).rangeView
        where hidden.count < smallestGap {
            shown.insert(integersIn: hidden)
        }

        // Where each shown row ends up.
        var places: [Int: Int] = [:]
        for (place, row) in shown.enumerated() {
            places[row] = place
        }
        let gaps = IndexSet(integersIn: 0..<rows.count).subtracting(shown).rangeView.map { hidden in
            let count = min(step, hidden.count)
            let opened = hidden.lowerBound == 0
                ? (hidden.upperBound - count)..<hidden.upperBound
                : hidden.lowerBound..<(hidden.lowerBound + count)
            return Gap(
                hidden: hidden, afterRow: hidden.lowerBound == 0 ? -1 : places[hidden.lowerBound - 1] ?? -1,
                opened: IndexSet(integersIn: opened))
        }
        return ReviewDiffFocus(
            rows: shown.map { rows[$0] },
            entries: entries.map { entry in
                // A comment's own lines are always shown. One at the top stays there.
                ReviewCardEntry(
                    afterRow: places[entry.afterRow] ?? -1, card: entry.card,
                    firstRow: entry.firstRow.flatMap { places[$0] })
            },
            gaps: gaps)
    }
}
