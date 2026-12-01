import SwiftUI

/// What a card needs to show a thread's reply box, and how the reviewer's answer is going.
struct ReviewCardReply {
    let draft: ReviewDraft
    let agentName: String
    let aiEnabled: Bool
    /// Why a reply cannot be sent now.
    let blocked: String?
    let isPosting: Bool
    /// The run answering this card's reply, while there is one.
    let answering: ReviewRunner.Active?
    /// Why the unanswered reply got no answer here.
    let failure: String?
    let onPost: () -> Void
    let onAskAgain: () -> Void
    let onCancel: () -> Void

    /// What the card draws differently for. Not the draft or the agent's activity, which the
    /// card follows without being drawn again.
    var state: AnyHashable {
        [
            aiEnabled ? "on" : "off", agentName, blocked ?? "", isPosting ? "posting" : "",
            answering.map { "\($0.stage) \($0.startedAt.timeIntervalSince1970)" } ?? "",
            failure ?? "",
        ]
    }
}

/// A comment's thread under it, with what is left to answer and the box to reply in.
struct ReviewThreadView: View {
    let card: ReviewCardModel
    let reply: ReviewCardReply?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            ForEach(card.replies) { message in
                VStack(alignment: .leading, spacing: 2) {
                    Text(message.isUser ? "You" : "Reviewer").fontWeight(.semibold)
                    Text(message.text).textSelection(.enabled)
                }
                .fixedSize(horizontal: false, vertical: true)
            }
            if let reply {
                if let answering = reply.answering {
                    progress(answering, reply: reply)
                } else if card.unanswered != nil {
                    unanswered(reply)
                }
                if reply.aiEnabled { ReviewReplyBox(draft: reply.draft) }
            }
        }
    }

    private func progress(_ answering: ReviewRunner.Active, reply: ReviewCardReply) -> some View {
        HStack(spacing: 6) {
            ProgressView().controlSize(.small)
            Text(answering.stage == .running
                ? "\(reply.agentName) is answering…"
                : ReviewRunBanner.title(of: answering.stage, agent: reply.agentName))
            TimelineView(.periodic(from: answering.startedAt, by: 1)) { context in
                Text(ReviewRunBanner.elapsed(context.date.timeIntervalSince(answering.startedAt)))
                    .monospacedDigit()
                    .foregroundStyle(.secondary)
            }
            // Stopping stays possible with AI features off.
            Button("Cancel", action: reply.onCancel)
                .controlSize(.small)
                .disabled(answering.stage == .cancelling || answering.stage == .saving)
                .accessibilityIdentifier("review-reply-cancel:\(card.id)")
        }
    }

    private func unanswered(_ reply: ReviewCardReply) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(spacing: 6) {
                Text("Not answered").foregroundStyle(.secondary)
                if reply.aiEnabled {
                    Button("Ask again", action: reply.onAskAgain)
                        .buttonStyle(.link)
                        .disabled(reply.blocked != nil)
                        .accessibilityIdentifier("review-ask-again:\(card.id)")
                }
            }
            if let failure = reply.failure {
                Text(failure)
                    .foregroundStyle(.red)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }
}

/// Where a reply is typed. Its height is fixed and it scrolls inside, so that typing changes
/// no row of the diff.
private struct ReviewReplyBox: View {
    @ObservedObject var draft: ReviewDraft

    var body: some View {
        TextEditor(text: $draft.text)
            .font(.system(size: 12))
            .scrollContentBackground(.hidden)
            .padding(.vertical, 4)
            .frame(height: 56)
            .overlay(alignment: .topLeading) {
                if draft.text.isEmpty {
                    Text("Reply…")
                        .foregroundStyle(.tertiary)
                        .padding(.horizontal, 5)
                        .padding(.vertical, 4)
                        .allowsHitTesting(false)
                }
            }
            .padding(.horizontal, 3)
            .background(RoundedRectangle(cornerRadius: 6).fill(Color(nsColor: .textBackgroundColor)))
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.primary.opacity(0.14)))
            .accessibilityLabel("Reply")
            .accessibilityIdentifier("review-reply")
    }
}

/// The button that sends a reply. It follows the draft, to be off while there is nothing to send.
struct ReviewCommentButton: View {
    let id: String
    @ObservedObject var draft: ReviewDraft
    let reply: ReviewCardReply

    var body: some View {
        Button("Comment", action: reply.onPost)
            .controlSize(.small)
            .disabled(
                reply.blocked != nil || reply.isPosting || reply.answering != nil
                    || draft.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            .help(reply.blocked ?? "Reply, and ask the reviewer")
            .accessibilityIdentifier("review-comment-send:\(id)")
    }
}
