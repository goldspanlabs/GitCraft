/// Where a review stands with its agent, from its records and from the run under way here.
enum ReviewRunStatus: Equatable {
    case neverRun
    case running(ReviewRunner.Active)
    /// Another running GitCraft has a run of this review.
    case runningElsewhere
    /// Why the latest run, or the latest attempt to start one, came to nothing.
    case problem(String)
    /// The latest run was cancelled. `reviewed` says whether an earlier one succeeded.
    case cancelled(reviewed: Bool)
    case reviewed

    private static let tampered = "The agent changed files, so nothing it found was kept."

    /// `outcomeRun` is the run `outcome` is about, if one was recorded.
    static func of(
        runs: [ReviewRun], active: ReviewRunner.Active?, outcome: ReviewRunner.Outcome?,
        outcomeRun: String? = nil
    ) -> ReviewRunStatus {
        if let active { return .running(active) }
        let latest = runs.last { $0.kind == .review }
        // A run under way that is not the one that ended here belongs to another GitCraft,
        // and is newer than anything that happened here.
        if let latest, latest.state == .queued || latest.state == .running, latest.id != outcomeRun {
            return .runningElsewhere
        }
        let cancelled = ReviewRunStatus.cancelled(
            reviewed: runs.contains { $0.kind == .review && $0.state == .succeeded })
        // A start that failed leaves no record, so what happened here comes first.
        switch outcome {
        case let .failed(why): return .problem(why)
        case let .tampered(failures): return .problem(([tampered] + failures).joined(separator: " "))
        case .cancelled: return cancelled
        case .saved, nil: break
        }
        guard let latest else { return .neverRun }
        switch latest.state {
        case .queued, .running:
            // One saved here is only waiting for its record to be read again.
            return outcome == .saved ? .reviewed : .runningElsewhere
        case .succeeded:
            return .reviewed
        case .failed:
            return .problem(latest.error ?? "The run failed.")
        case .cancelled:
            return cancelled
        case .timedOut:
            return .problem("The agent took too long and was stopped.")
        case .tampered:
            return .problem([tampered, latest.error].compactMap { $0 }.joined(separator: " "))
        }
    }

    /// The header's button, if there is anything to do.
    var button: String? {
        switch self {
        case .neverRun: return "Start Review"
        case let .running(active): return active.stage == .cancelling ? "Cancelling…" : "Cancel"
        case .runningElsewhere: return nil
        case .problem: return "Try again"
        case .reviewed: return "Re-request review"
        case let .cancelled(reviewed): return reviewed ? "Re-request review" : "Start Review"
        }
    }

    /// Whether the button does anything. Cancel does not once cancelling has begun, or once the
    /// agent has answered and its findings are being saved.
    var canPress: Bool {
        guard case let .running(active) = self else { return true }
        return active.stage != .cancelling && active.stage != .saving
    }
}
