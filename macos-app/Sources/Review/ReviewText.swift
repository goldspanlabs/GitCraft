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
}
