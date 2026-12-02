/// The words and rows the Review tab shows.
enum ReviewText {
    static func problem(_ problem: ReviewProblem) -> String {
        switch problem {
        case .newerVersion:
            return "This review can't be read. A newer version of GitCraft made it."
        case let .damaged(reason):
            return "This review can't be read: \(reason)"
        }
    }

    static func phase(_ phase: ReviewPhase) -> String {
        switch phase {
        case .needsReview: return "Needs review"
        case .reviewing: return "Reviewing"
        case .toTriage: return "Comments open"
        case .changesRequested: return "Changes requested"
        case .ready: return "Approved"
        }
    }

    /// Which commits the changes since the last review are between.
    static func sinceLine(from: String, to: String) -> String {
        "Changes since the last review (\(from.prefix(7)) → \(to.prefix(7)))"
    }

    /// What was decided, with the summary after it.
    static func decisionLine(_ decided: ReviewDecisionModel) -> String {
        let said = decided.summary.trimmingCharacters(in: .whitespacesAndNewlines)
        switch decided.decision {
        case .approve: return said.isEmpty ? "You approved this review" : "You approved this review: \(said)"
        case .requestChanges: return said.isEmpty ? "You requested changes" : "You requested changes: \(said)"
        case .comment: return said.isEmpty ? "You commented" : "You commented: \(said)"
        }
    }

    static func branchNote(_ state: ReviewBranchState) -> String? {
        switch state {
        case .current: return nil
        case .moved: return "This branch has new commits since this diff was saved."
        case .missing: return "This branch no longer exists."
        }
    }

    static func stats(_ files: [ReviewViewFile]) -> String {
        let added = files.reduce(0) { $0 + Int($1.additions) }
        let deleted = files.reduce(0) { $0 + Int($1.deletions) }
        return "\(files.count) file\(files.count == 1 ? "" : "s") · +\(added) −\(deleted)"
    }

    /// The rows to draw, without the header lines other diffs leave out too.
    static func rows(_ rows: [ReviewDiffRow]) -> [DiffRow] {
        RepoTab.displayRows(rows.map {
            DiffRow(kind: $0.kind, text: $0.text, oldLine: $0.oldLine, newLine: $0.newLine, spans: $0.spans)
        })
    }

    /// Which of a file's rows `rows` keeps, by their place among them, in order. It follows
    /// the rule other diffs use for header lines.
    static func shownRows(_ rows: [ReviewDiffRow]) -> [Int] {
        let files = rows.filter { $0.kind == "header" && $0.text.hasPrefix("diff --git ") }.count
        return rows.indices.filter { index in
            let row = rows[index]
            return row.kind != "header" || (files > 1 && row.text.hasPrefix("diff --git "))
        }
    }

    /// What stands in place of a diff with no rows.
    static func emptyDiff(_ file: ReviewViewFile?) -> String {
        guard let file else { return "Select a file." }
        guard !file.stored else { return "No diff content for this file." }
        guard let reason = file.notStoredReason else { return "Changes not shown." }
        return "Changes not shown: \(reason)"
    }

    /// A branch or tag's name without its `refs/` prefix.
    static func shortRef(_ ref: String) -> String {
        for prefix in ["refs/heads/", "refs/remotes/", "refs/tags/"] where ref.hasPrefix(prefix) {
            return String(ref.dropFirst(prefix.count))
        }
        return ref
    }

    static func leftovers(_ count: Int) -> String {
        count == 1
            ? "A temporary copy of the code from an earlier review was left behind."
            : "\(count) temporary copies of the code from earlier reviews were left behind."
    }

    /// A review that cannot be read has no branch to name.
    static func deleteTitle(branch: String) -> String {
        branch.isEmpty ? "Delete this review?" : "Delete the review of '\(branch)'?"
    }
}
