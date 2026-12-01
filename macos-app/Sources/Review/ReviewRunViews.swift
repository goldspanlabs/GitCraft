import SwiftUI

/// The header's button for a review's run: start, cancel, try again, or re-request.
struct ReviewRunButton: View {
    let status: ReviewRunStatus
    /// Why a run cannot be started now.
    let blocked: String?
    let aiEnabled: Bool
    let onStart: () -> Void
    let onCancel: () -> Void

    var body: some View {
        if let title = status.button {
            if case .running = status {
                // Stopping a run stays possible with AI features off.
                Button(title, action: onCancel)
                    .disabled(!status.canPress)
                    .accessibilityIdentifier("review-cancel")
            } else if aiEnabled {
                Button(title, action: onStart)
                    .disabled(blocked != nil)
                    .help(blocked ?? "Ask the agent to review the branch as it is now")
                    .accessibilityIdentifier("review-start")
            }
        }
    }
}

/// What a run is doing, or why the last one came to nothing.
struct ReviewRunBanner: View {
    let status: ReviewRunStatus
    let agent: String
    /// Why a new run cannot be started now.
    let blocked: String?

    /// How many of the latest activity lines show.
    private static let shownLines = 3

    var body: some View {
        if isShown {
            VStack(alignment: .leading, spacing: 4) {
                switch status {
                case let .running(active):
                    running(active)
                case .runningElsewhere:
                    Label("A review is running in another GitCraft.", systemImage: "info.circle")
                        .foregroundStyle(.secondary)
                case let .problem(why):
                    Label(why, systemImage: "exclamationmark.triangle")
                        .foregroundStyle(.red)
                        .textSelection(.enabled)
                        .accessibilityIdentifier("review-problem")
                case .cancelled:
                    Label("Review cancelled.", systemImage: "xmark.circle")
                        .foregroundStyle(.secondary)
                        .accessibilityIdentifier("review-cancelled")
                case .neverRun, .reviewed:
                    EmptyView()
                }
                if let blocked, status.button != nil {
                    Text(blocked)
                        .foregroundStyle(.secondary)
                }
            }
            .font(.system(size: 12))
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            Divider()
        }
    }

    private var isShown: Bool {
        switch status {
        case .running, .runningElsewhere, .problem, .cancelled: return true
        case .neverRun, .reviewed: return blocked != nil
        }
    }

    @ViewBuilder private func running(_ active: ReviewRunner.Active) -> some View {
        HStack(spacing: 6) {
            ProgressView().controlSize(.small)
            Text(Self.title(of: active.stage, agent: agent))
            TimelineView(.periodic(from: active.startedAt, by: 1)) { context in
                Text(Self.elapsed(context.date.timeIntervalSince(active.startedAt)))
                    .monospacedDigit()
                    .foregroundStyle(.secondary)
            }
        }
        // What the agent was doing no longer matters once it is being stopped.
        if active.stage != .cancelling { activity(active) }
    }

    private func activity(_ active: ReviewRunner.Active) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            ForEach(Array(active.activity.suffix(Self.shownLines).enumerated()), id: \.offset) { line in
                Text(line.element)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
        }
        .foregroundStyle(.secondary)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("review-activity")
    }

    static func title(of stage: ReviewRunner.Stage, agent: String) -> String {
        switch stage {
        case .preparing: return "Preparing a copy of the code…"
        case .queued: return "Waiting for a free agent…"
        case .running: return "\(agent) is reviewing…"
        case .saving: return "Saving what it found…"
        case .cancelling: return "Cancelling…"
        }
    }

    static func elapsed(_ seconds: TimeInterval) -> String {
        let whole = max(0, Int(seconds))
        return whole < 60 ? "\(whole)s" : "\(whole / 60)m \(whole % 60)s"
    }
}
