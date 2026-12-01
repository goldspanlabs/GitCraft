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
    /// Why a reply on `commentID` cannot be sent. Nil when it can, and also while that
    /// comment's own reply is under way, which its card shows instead. `posting` are the
    /// comments whose reply is being saved, each about to be asked about.
    static func reason(
        commentID: String, status: ReviewRunStatus?, active: ReviewRunner.Active?,
        posting: Set<String>, agentProblem: String?
    ) -> String? {
        if let active {
            guard let reply = active.reply else { return "Wait for the review to finish." }
            return reply.commentID == commentID ? nil : "The reviewer is answering another reply."
        }
        if !posting.subtracting([commentID]).isEmpty { return "The reviewer is answering another reply." }
        if status == .runningElsewhere { return "Another GitCraft is working on this review." }
        return agentProblem
    }
}
