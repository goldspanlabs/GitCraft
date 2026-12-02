/// A comment as its card shows it.
struct ReviewCardModel: Hashable, Identifiable {
    let id: String
    /// "line 42", "lines 4–9", or "whole file", with the path for one outside the diff.
    let place: String
    let severity: ReviewSeverity
    let title: String
    let body: String
    let suggestion: String?
    /// Raised by the latest review.
    let isNew: Bool
    let resolvedBy: ReviewResolver?
    /// Why the reviewer reported it fixed.
    let resolvedReason: String?
    /// Why it is not under its line.
    let note: String?
    /// Its thread, oldest first.
    var replies: [ReviewReplyModel] = []
    /// The reply still waiting for an answer: the thread's last message, if it is the person's
    /// and the reviewer has not had it.
    var unanswered: String? = nil
    /// What the reviewer suggests doing to this comment, not yet answered.
    var proposals: [ReviewProposalModel] = []

    /// As on GitHub: only a resolved comment is put away.
    var startsCollapsed: Bool { resolvedBy != nil }

    /// What the card's button does to the comment, and what it says.
    var statusChange: ReviewCommentStatus { resolvedBy == nil ? .resolved : .open }
    var statusTitle: String {
        resolvedBy == nil ? "Resolve conversation" : "Unresolve conversation"
    }
}

/// A suggested change to a comment, from the reviewer.
struct ReviewProposalModel: Hashable, Identifiable {
    let id: String
    /// Withdrawing the comment, else revising it.
    let isWithdrawal: Bool
    let title: String?
    let explanation: String?
    let severity: ReviewSeverity?
}

/// The changes since the commit last reviewed.
enum ReviewSince: Equatable {
    case off
    case loading
    /// The diff from `from`, the commit last reviewed, to `to`, the branch as it is now.
    case shown(from: String, to: String, files: [ReviewViewFile])
    /// Why it cannot be made.
    case unavailable(String)
}

/// Which export a copy was.
enum ReviewCopyKind { case prompt, markdown }

/// What the person decided about the review, and said.
struct ReviewDecisionModel: Equatable {
    let decision: ReviewDecision
    let summary: String
}

/// What one review of the branch said.
struct ReviewSummaryModel: Equatable, Identifiable {
    /// The run's id.
    let id: String
    let text: String
    let counts: String
    let isEmpty: Bool
}

/// A review's results, worked out from what the core gives.
enum ReviewResults {
    /// The file list's entry for comments whose file is not in the diff. No path starts so.
    static let outsidePath = "\u{0}outside"

    static let nothingFound = "No findings. The reviewer found nothing to raise."

    /// The person's decision on the latest successful review. A newer review makes an earlier
    /// decision stop counting.
    static func currentDecision(_ detail: ReviewDetail) -> ReviewDecisionModel? {
        guard let latest = reviews(detail).last,
              let last = detail.review.finished.last, last.runId == latest.id
        else { return nil }
        return ReviewDecisionModel(decision: last.decision, summary: last.summary)
    }

    /// Whether the review has something to finish: a successful review run.
    static func canFinish(_ detail: ReviewDetail) -> Bool {
        !reviews(detail).isEmpty
    }

    /// What each successful review said, newest first.
    static func summaries(_ detail: ReviewDetail) -> [ReviewSummaryModel] {
        reviews(detail).reversed().map { run in
            let counts = run.counts
            let rawParts: [(UInt32, String)] = [
                (counts?.new ?? 0, "new"),
                (counts?.fixed ?? 0, "fixed"),
                (counts?.stillOpen ?? 0, "still open"),
            ]
            let parts = rawParts.filter { $0.0 > 0 }.map { "\($0.0) \($0.1)" }
            return ReviewSummaryModel(
                id: run.id, text: run.summary ?? "",
                counts: parts.isEmpty ? nothingFound : parts.joined(separator: " · "),
                isEmpty: parts.isEmpty)
        }
    }

    /// The cards of one file, each with the row of `ReviewText.rows` it goes under, or -1 for
    /// the top of the file. In the order they show.
    static func cards(
        in view: ReviewView, path: String
    ) -> [(afterRow: Int, card: ReviewCardModel, firstRow: Int?)] {
        guard let file = view.files.first(where: { $0.path == path }) else { return [] }
        // Where each of the file's rows ends up once header lines are left out.
        var shown: [Int: Int] = [:]
        for (index, original) in ReviewText.shownRows(file.rows).enumerated() {
            shown[original] = index
        }
        return placedComments(view)
            .filter { $0.place.path == path }
            .map { entry in
                let row = entry.place.rowIndex.flatMap { shown[Int($0)] }
                // A comment on the whole file sits on a header row, which is not drawn.
                let note: String?
                if entry.place.outdated {
                    note = "Outdated"
                } else if entry.place.rowIndex == nil {
                    note = "Not in the shown lines"
                } else {
                    note = nil
                }
                return (row ?? -1, entry, note)
            }
            .sorted { first, second in
                if first.0 != second.0 { return first.0 < second.0 }
                return ordered(first.1.comment, second.1.comment)
            }
            .map { entry in
                let place = entry.1.place
                // The first drawn row of the lines the card sits under.
                let firstRow = entry.0 < 0 ? nil : ReviewText.shownRows(file.rows)
                    .firstIndex { index in
                        file.rows[index].newLine.map { (place.lineStart...max(place.lineStart, place.lineEnd)).contains($0) }
                            ?? false
                    }
                return (entry.0, card(entry.1, note: entry.2, in: view, withPath: false), firstRow)
            }
    }

    /// How many of these comments are still unresolved.
    static func openCount(_ cards: [ReviewCardModel]) -> Int {
        cards.filter { $0.resolvedBy == nil }.count
    }

    /// The comments whose file is not in the diff.
    static func outsideDiff(_ view: ReviewView) -> [ReviewCardModel] {
        let paths = Set(view.files.map(\.path))
        return placedComments(view)
            .filter { !paths.contains($0.place.path) }
            .sorted { ($0.place.path, $0.place.lineStart) < ($1.place.path, $1.place.lineStart) }
            .map { card($0, note: $0.place.outdated ? "Outdated" : "Not in the shown lines", in: view, withPath: true) }
    }

    private struct Placed {
        let comment: ReviewComment
        let place: ReviewPlacedComment
    }

    private static func placedComments(_ view: ReviewView) -> [Placed] {
        let comments = Dictionary(
            view.detail.comments.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        return view.comments.compactMap { place in
            comments[place.commentId].map { Placed(comment: $0, place: place) }
        }
    }

    /// Reviews that succeeded, oldest first.
    private static func reviews(_ detail: ReviewDetail) -> [ReviewRun] {
        detail.runs.filter { $0.kind == .review && $0.state == .succeeded }
    }

    private static func rank(_ severity: ReviewSeverity) -> Int {
        switch severity {
        case .high: return 0
        case .medium: return 1
        case .low: return 2
        case .info: return 3
        }
    }

    private static func ordered(_ first: ReviewComment, _ second: ReviewComment) -> Bool {
        (rank(first.severity), first.createdAtMs, first.id)
            < (rank(second.severity), second.createdAtMs, second.id)
    }

    private static func card(
        _ placed: Placed, note: String?, in view: ReviewView, withPath: Bool
    ) -> ReviewCardModel {
        let comment = placed.comment
        let place = placed.place
        var lines = "whole file"
        if place.lineStart > 0 {
            lines = place.lineEnd > place.lineStart
                ? "lines \(place.lineStart)–\(place.lineEnd)" : "line \(place.lineStart)"
        }
        let resolvedBy = comment.status == .resolved ? comment.resolvedBy ?? .user : nil
        let thread = view.detail.conversation.messages.filter { message in
            message.pointer?.commentId == comment.id && message.role != .system
                && [.text, .pointer, .answer].contains(message.kind)
        }
        let unanswered = thread.last.flatMap { last in
            last.role == .user && last.state != .delivered ? last.id : nil
        }
        let proposals = view.detail.conversation.proposals.filter {
            $0.state == .pending && $0.targetCommentId == comment.id
        }
        return ReviewCardModel(
            id: comment.id,
            place: withPath ? "\(place.path), \(lines)" : lines,
            severity: comment.severity,
            title: comment.title,
            body: comment.rationale,
            suggestion: comment.suggestedPatch,
            isNew: resolvedBy == nil && comment.runId != nil && comment.runId == reviews(view.detail).last?.id,
            resolvedBy: resolvedBy,
            resolvedReason: resolvedBy == .agent
                ? comment.checks.last { $0.report == .fixed }?.reason : nil,
            note: note,
            replies: thread.map { ReviewReplyModel(id: $0.id, isUser: $0.role == .user, text: $0.text) },
            unanswered: unanswered,
            proposals: proposals.map {
                ReviewProposalModel(
                    id: $0.id, isWithdrawal: $0.kind == .withdraw, title: $0.newTitle,
                    explanation: $0.newRationale, severity: $0.newSeverity)
            })
    }
}
