import Foundation

/// What the Review tab shows. A repository has one review per branch, one of them shows at a
/// time, and the tab is there for as long as any is saved.
@MainActor
final class ReviewTabModel: ObservableObject {
    enum Content: Equatable {
        /// Nothing has been read.
        case none
        case loading
        case loaded(ReviewView)
        /// Why the review cannot be shown.
        case unreadable(String)
    }

    typealias Loader = @Sendable (_ session: RepoSession, _ reviewID: String) throws -> ReviewView

    /// The review shown last, for each repository.
    static let shownKey = "shownReviews"

    /// The saved reviews, newest first.
    @Published private(set) var summaries: [ReviewSummary] = []
    @Published private(set) var shownID: String?
    @Published private(set) var content = Content.none
    /// Why the last delete was refused.
    @Published private(set) var failure: String?
    /// The review the delete question is about. It stays that one whatever shows meanwhile.
    @Published private(set) var pendingDelete: ReviewSummary?
    @Published var selectedPath: String?
    /// Whether the bottom pane shows the review. Diffs are only read while it does.
    @Published var isSelected = false
    /// Counts what the person asks to see, so that a review still being opened does not take
    /// over from something chosen since.
    private(set) var navigation = 0

    private var session: RepoSession
    private let defaults: UserDefaults
    private let loader: Loader
    /// Bumped by every change to what shows, so that a late read of a diff changes nothing.
    private var generation = 0
    /// Lists are numbered as they are asked for, and none replaces a later one. One that a
    /// newer request has overtaken still counts if it arrives first, so that whoever awaited
    /// it sees the reviews.
    private var listsAsked = 0
    private var listApplied = 0

    init(session: RepoSession, defaults: UserDefaults = .standard, loader: Loader? = nil) {
        self.session = session
        self.defaults = defaults
        self.loader = loader ?? { try $0.reviewView(reviewId: $1) }
    }

    /// Notes a new request for something to show, and returns its number.
    @discardableResult
    func beginNavigation() -> Int {
        navigation += 1
        return navigation
    }

    /// The person asked for something else than the review.
    func leave() {
        beginNavigation()
        if isSelected { isSelected = false }
    }

    var hasReviews: Bool { !summaries.isEmpty }

    var shown: ReviewSummary? { summaries.first { $0.id == shownID } }

    /// Another checkout of the repository. Its reviews are the same ones, but a branch may
    /// stand elsewhere, so the diff is read again.
    func attach(_ session: RepoSession) {
        generation += 1
        self.session = session
        content = .none
    }

    /// Reads which reviews there are, and the shown one while the tab is selected.
    func reload() async {
        listsAsked += 1
        let asked = listsAsked
        let session = self.session
        let listed = await Task.detached { try? session.listReviews() }.value
        // A list that cannot be read says nothing about which reviews there are.
        guard asked > listApplied, let listed else { return }
        listApplied = asked
        summaries = listed
        guard !listed.isEmpty else {
            generation += 1
            shownID = nil
            selectedPath = nil
            content = .none
            isSelected = false
            return
        }
        let remembered = defaults.dictionary(forKey: Self.shownKey)?[session.commonDir()] as? String
        let next = [shownID, remembered].compactMap { $0 }.first { id in
            listed.contains { $0.id == id }
        } ?? listed[0].id
        if next != shownID {
            generation += 1
            shownID = next
            selectedPath = nil
            content = .none
        }
        if isSelected { await load() }
    }

    func show(_ id: String) async {
        guard summaries.contains(where: { $0.id == id }) else { return }
        beginNavigation()
        generation += 1
        failure = nil
        if id != shownID {
            shownID = id
            selectedPath = nil
            content = .none
        }
        var all = defaults.dictionary(forKey: Self.shownKey) ?? [:]
        all[session.commonDir()] = id
        defaults.set(all, forKey: Self.shownKey)
        if isSelected { await load() }
    }

    /// Reads the shown review's diff. One already showing stays until the new one is read.
    func load() async {
        generation += 1
        let asked = generation
        guard let summary = shown else {
            content = .none
            return
        }
        if let problem = summary.problem {
            content = .unreadable(ReviewText.problem(problem))
            selectedPath = nil
            return
        }
        if case let .loaded(view) = content, view.detail.review.id == summary.id {} else {
            content = .loading
        }
        let session = self.session
        let loader = self.loader
        do {
            let view = try await Task.detached { try loader(session, summary.id) }.value
            guard asked == generation else { return }
            content = .loaded(view)
            if !view.files.contains(where: { $0.path == selectedPath }) {
                selectedPath = view.files.first?.path
            }
        } catch {
            guard asked == generation else { return }
            content = .unreadable(error.displayMessage)
            selectedPath = nil
        }
    }

    /// The review of `branch`, the newest if it has several.
    func reviewID(for branch: ReviewRefChoice) async -> String? {
        let kind: ReviewBranchKind
        switch branch.kind {
        case .local: kind = .local
        case .remote: kind = .remote
        case .tag: return nil
        }
        let session = self.session
        let listed = await Task.detached { (try? session.listReviews()) ?? [] }.value
        return listed.first {
            $0.problem == nil && $0.branch == branch.name && $0.branchKind == kind
        }?.id
    }

    func askToDelete() {
        pendingDelete = shown
    }

    func cancelDelete() {
        pendingDelete = nil
    }

    func delete(_ id: String) async {
        failure = nil
        let session = self.session
        do {
            try await Task.detached { try session.deleteReview(reviewId: id) }.value
        } catch {
            failure = error.displayMessage
        }
        await reload()
    }
}
