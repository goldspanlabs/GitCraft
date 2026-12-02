import SwiftUI

/// Where the person says how the review went: a decision and a few words. Nothing is posted.
struct ReviewFinishSheet: View {
    let initial: ReviewDecisionModel?
    let isFinishing: Bool
    let failure: String?
    let onFinish: (ReviewDecision, String) -> Void
    let onCancel: () -> Void

    @State private var decision: ReviewDecision
    @State private var summary: String

    init(
        initial: ReviewDecisionModel?, isFinishing: Bool, failure: String?,
        onFinish: @escaping (ReviewDecision, String) -> Void, onCancel: @escaping () -> Void
    ) {
        self.initial = initial
        self.isFinishing = isFinishing
        self.failure = failure
        self.onFinish = onFinish
        self.onCancel = onCancel
        let start = Self.start(from: initial)
        _decision = State(initialValue: start.decision)
        _summary = State(initialValue: start.summary)
    }

    /// Where the sheet starts: the current decision, else a plain comment.
    static func start(from current: ReviewDecisionModel?) -> (decision: ReviewDecision, summary: String) {
        (current?.decision ?? .comment, current?.summary ?? "")
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Finish Review").font(.headline)
            TextEditor(text: $summary)
                .font(.system(size: 12))
                .frame(height: 90)
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.primary.opacity(0.2)))
                .overlay(alignment: .topLeading) {
                    if summary.isEmpty {
                        Text("Leave a comment (optional)")
                            .foregroundStyle(.tertiary)
                            .padding(.horizontal, 5)
                            .padding(.vertical, 8)
                            .allowsHitTesting(false)
                    }
                }
                .accessibilityLabel("Summary")
                .accessibilityIdentifier("review-finish-summary")
            Picker("", selection: $decision) {
                Text("Comment").tag(ReviewDecision.comment)
                Text("Approve").tag(ReviewDecision.approve)
                Text("Request changes").tag(ReviewDecision.requestChanges)
            }
            .pickerStyle(.radioGroup)
            .labelsHidden()
            .accessibilityIdentifier("review-finish-decision")
            Text("This is kept with the review. Nothing is posted anywhere.")
                .font(.caption)
                .foregroundStyle(.secondary)
            if let failure {
                Text(failure)
                    .foregroundStyle(.red)
                    .font(.system(size: 12))
                    .textSelection(.enabled)
                    .accessibilityIdentifier("review-finish-failure")
            }
            HStack {
                Spacer()
                Button("Cancel", role: .cancel, action: onCancel)
                    .keyboardShortcut(.cancelAction)
                    .disabled(isFinishing)
                Button("Finish") { onFinish(decision, summary) }
                    .keyboardShortcut(.defaultAction)
                    .disabled(isFinishing)
                    .accessibilityIdentifier("review-finish-confirm")
            }
        }
        .padding(16)
        .frame(width: 420)
        .interactiveDismissDisabled(isFinishing)
    }
}
