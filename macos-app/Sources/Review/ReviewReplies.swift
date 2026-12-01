import Foundation

/// What is typed in a card's reply box. An object of its own, so that typing redraws only the
/// box, and kept by the tab, so that it survives the card.
@MainActor
final class ReviewDraft: ObservableObject {
    @Published var text = ""
}

/// One message of a comment's thread, as its card shows it.
struct ReviewReplyModel: Hashable, Identifiable {
    let id: String
    /// Written by the person, else by the reviewer.
    let isUser: Bool
    let text: String
}

/// Whether a comment's thread can ask the reviewer now.
enum ReviewReplyGate {
    /// Why a reply cannot be sent. A run of this GitCraft does not stop one: the reply waits
    /// for it. Another GitCraft's does, since its end cannot be seen, and so does an agent that
    /// is not ready, and a reply of the comment's own that is still waiting for its answer.
    static func reason(
        status: ReviewRunStatus?, agentProblem: String?, ownReplyPending: Bool
    ) -> String? {
        if status == .runningElsewhere { return "Another GitCraft is working on this review." }
        if let agentProblem { return agentProblem }
        // Another reply on the comment would come before the answer to this one.
        return ownReplyPending ? "Waiting for the reviewer to answer your reply." : nil
    }
}
