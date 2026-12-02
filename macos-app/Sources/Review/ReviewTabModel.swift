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

    typealias Saver = @Sendable (
        _ session: RepoSession, _ reviewID: String, _ commentID: String, _ status: ReviewCommentStatus
    ) throws -> Void

    typealias Exporter = @Sendable (_ session: RepoSession, _ reviewID: String) throws -> String

    /// Saves the person's decision on a review.
    typealias Finisher = @Sendable (
        _ session: RepoSession, _ reviewID: String, _ decision: ReviewDecision, _ summary: String
    ) throws -> Void

    /// Accepts or rejects a proposal.
    typealias Decider = @Sendable (
        _ session: RepoSession, _ reviewID: String, _ proposalID: String, _ accept: Bool
    ) throws -> Void

    /// Saves a reply and returns its id.
    typealias Poster = @Sendable (
        _ session: RepoSession, _ reviewID: String, _ commentID: String, _ text: String
    ) throws -> String

    /// The review shown last, for each repository.
    static let shownKey = "shownReviews"
    /// For each repository, the checkout each review was opened from, by review, when that
    /// was not the checkout's own branch.
    static let originsKey = "reviewOrigins"

    /// The saved reviews this checkout shows, newest first.
    @Published private(set) var summaries: [ReviewSummary] = []
    /// All of the repository's saved reviews, whichever checkout they belong to, newest first.
    @Published private(set) var allSummaries: [ReviewSummary] = []
    @Published private(set) var shownID: String?
    @Published private(set) var content = Content.none
    /// Why the last change was refused.
    @Published private(set) var failure: String?
    /// The review the delete question is about. It stays that one whatever shows meanwhile.
    @Published private(set) var pendingDelete: ReviewSummary?
    /// Review worktrees that no run accounts for.
    @Published private(set) var leftovers: [ReviewLeftoverWorktree] = []
    /// The copies the removal question lists, and the only ones it removes.
    @Published private(set) var leftoversAsked: [ReviewLeftoverWorktree]?
    /// The comments whose resolution is being saved.
    @Published private(set) var changing: Set<String> = []
    /// What the changes since the last review are, while that is being looked at.
    @Published private(set) var since = ReviewSince.off
    /// A decision is being saved.
    @Published private(set) var isFinishing = false
    /// Why the last decision could not be saved, for the sheet that asked.
    @Published private(set) var finishFailure: String?
    /// What was last copied, for the review in `copiedID`.
    @Published private(set) var copiedKind: ReviewCopyKind?
    /// The standing instructions being saved: each id being removed, and "" while one is added.
    @Published private(set) var changingInstructions: Set<String> = []
    /// Why the last change to the instructions could not be saved, for the sheet that asked.
    @Published private(set) var instructionFailure: String?
    /// The proposals being decided.
    @Published private(set) var deciding: Set<String> = []
    /// The comments whose reply is being saved.
    @Published private(set) var posting: Set<String> = []
    /// The review whose prompt was just copied.
    @Published private(set) var copiedID: String?
    /// Open comment IDs whose target file has been modified since the comment was created.
    @Published private(set) var touchedCommentIDs: Set<String> = []
    /// Active review IDs whose authoritative `ReviewPhase` is `.ready`.
    @Published private(set) var readyReviewIDs: Set<String> = []
    @Published var selectedPath: String?
    /// Whether the bottom pane shows the review. Diffs are only read while it does.
    @Published var isSelected = false
    /// Counts what the person asks to see, so that a review still being opened does not take
    /// over from something chosen since.
    private(set) var navigation = 0

    /// Which reviews `summaries` holds. Nil holds them all.
    private(set) var scope: ReviewScope?
    private var session: RepoSession
    private let defaults: UserDefaults
    private let loader: Loader
    private let saver: Saver
    private let exporter: Exporter
    /// The writes under way, by comment, which a copy waits for.
    private var saves: [String: Task<Void, Error>] = [:]
    private var sinceWanted = false
    /// Counts the requests for the changes, so that only the last is taken.
    private var sinceToken = 0
    private var pathBeforeSince: String?
    private let poster: Poster
    private let finisher: Finisher
    private let markdownExporter: Exporter
    private var finishing: Task<Void, Error>?
    private let decider: Decider
    private var decisions: [String: Task<Void, Error>] = [:]
    private var posts: [String: Task<String, Error>] = [:]
    /// What is typed under each comment, kept for as long as the tab is.
    private var drafts: [String: ReviewDraft] = [:]
    private let copy: @MainActor (String) -> Void
    private let copiedFor: Duration
    /// Counts copies, so that an earlier one neither overwrites a later one nor cuts its
    /// notice short.
    private var copies = 0
    /// Bumped by every change to what shows, so that a late read of a diff changes nothing.
    private var generation = 0
    /// The reload under way. Requests made meanwhile are answered by one more pass of it.
    private var reading: Task<Void, Never>?
    private var readAgain = false
    private var forced = false
    /// Where each branch stands, by full ref name, as last told.
    private var branchTips: [String: String] = [:]
    /// What the shown diff was read from, to tell whether it would read differently now.
    private var readFrom: Stamp?

    private struct Stamp: Equatable {
        let reviewID: String
        let updatedAtMs: UInt64
        let branchTip: String?
    }

    init(
        session: RepoSession, defaults: UserDefaults = .standard, loader: Loader? = nil,
        saver: Saver? = nil, exporter: Exporter? = nil, poster: Poster? = nil,
        finisher: Finisher? = nil, markdownExporter: Exporter? = nil, decider: Decider? = nil,
        copy: @escaping @MainActor (String) -> Void = { Clipboard.copy($0) },
        copiedFor: Duration = .seconds(2)
    ) {
        self.session = session
        self.defaults = defaults
        self.loader = loader ?? { try $0.reviewView(reviewId: $1) }
        self.saver = saver ?? {
            _ = try $0.setReviewCommentStatus(reviewId: $1, commentId: $2, status: $3)
        }
        self.exporter = exporter ?? { try $0.exportReviewPrompt(reviewId: $1, commentIds: nil) }
        self.poster = poster ?? {
            try $0.addReviewMessage(reviewId: $1, commentId: $2, text: $3).id
        }
        self.decider = decider ?? {
            try $0.resolveReviewProposal(reviewId: $1, proposalId: $2, accept: $3)
        }
        self.finisher = finisher ?? {
            _ = try $0.finishReview(reviewId: $1, decision: $2, summary: $3)
        }
        self.markdownExporter = markdownExporter ?? {
            try $0.exportReviewMarkdown(reviewId: $1, commentIds: nil)
        }
        self.copy = copy
        self.copiedFor = copiedFor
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
        endSince(restoring: false)
        generation += 1
        self.session = session
        content = .none
    }

    /// Shows only the reviews of `scope`, the workspace and branch the tab is on.
    func setScope(_ scope: ReviewScope?) {
        guard scope != self.scope else { return }
        self.scope = scope
        // At once, so that another workspace's review never shows while the list is read again.
        if applyScope(), isSelected {
            // The shown review may be another one now.
            Task { await load() }
        }
    }

    /// The workspace and branch each review was opened from, for this repository.
    private var origins: [String: ReviewOrigin] {
        let raw = defaults.dictionary(forKey: Self.originsKey)?[session.commonDir()]
            as? [String: [String: String]] ?? [:]
        var parsed: [String: ReviewOrigin] = [:]
        for (id, entry) in raw {
            if let origin = ReviewOrigin(dictionary: entry) {
                parsed[id] = origin
            }
        }
        return parsed
    }

    private func setOrigins(_ origins: [String: ReviewOrigin]) {
        var all = defaults.dictionary(forKey: Self.originsKey) ?? [:]
        all[session.commonDir()] = origins.isEmpty ? nil : origins.mapValues(\.dictionary)
        defaults.set(all, forKey: Self.originsKey)
    }

    /// Makes a review opened here belong to this workspace and branch, unless it is of the branch
    /// checked out here, which it already belongs to.
    func claim(_ id: String) {
        guard let scope, let summary = allSummaries.first(where: { $0.id == id }) else { return }
        var origins = self.origins
        if scope.isOnBranch(summary) {
            guard origins[id] != nil else { return }
            origins[id] = nil
        } else {
            let origin = ReviewOrigin(checkout: scope.checkout, branch: scope.branch)
            guard origins[id] != origin else { return }
            origins[id] = origin
        }
        setOrigins(origins)
        _ = applyScope()
    }

    /// Narrows the list to the scope and picks what shows from it. False when nothing does.
    private func applyScope() -> Bool {
        let origins = self.origins
        let scoped = scope.map { scope in allSummaries.filter { scope.includes($0, origins: origins) } }
            ?? allSummaries
        if scoped != summaries { summaries = scoped }
        guard !scoped.isEmpty else {
            endSince(restoring: false)
            generation += 1
            readFrom = nil
            if shownID != nil { shownID = nil }
            if selectedPath != nil { selectedPath = nil }
            if content != .none { content = .none }
            if isSelected { isSelected = false }
            return false
        }
        let remembered = defaults.dictionary(forKey: Self.shownKey)?[session.commonDir()] as? String
        let next = [shownID, remembered].compactMap { $0 }.first { id in
            scoped.contains { $0.id == id }
        } ?? scoped[0].id
        if next != shownID {
            endSince(restoring: false)
            generation += 1
            shownID = next
            selectedPath = nil
            touchedCommentIDs = []
            content = .none
        }
        return true
    }

    /// Reads which reviews there are, and the shown one while the tab is selected, if it or
    /// its branch changed since it was last read. `force` reads it whatever the records say.
    func reload(branchTips: [String: String]? = nil, force: Bool = false) async {
        if let branchTips { self.branchTips = branchTips }
        if force { forced = true }
        if let reading {
            readAgain = true
            await reading.value
            return
        }
        let task = Task {
            repeat {
                readAgain = false
                await readOnce()
            } while readAgain
            // In the same step as the check above, so that no request falls between them.
            reading = nil
        }
        reading = task
        await task.value
    }

    private func readOnce() async {
        let session = self.session
        let listed = await Task.detached { try? session.listReviews() }.value
        // A list that cannot be read says nothing about which reviews there are.
        guard let listed else { return }
        // One that cannot be listed is looked for again at the next reload.
        let left = await Task.detached(operation: { try? session.abandonedReviewWorktrees() }).value
        if listed != allSummaries { allSummaries = listed }
        if let left, left != leftovers { leftovers = left }
        // Forget where deleted reviews were opened from.
        let origins = self.origins
        let kept = origins.filter { id, _ in listed.contains { $0.id == id } }
        if kept.count != origins.count { setOrigins(kept) }
        // Refresh authoritative `.ready` phases for active reviews independently of whether the
        // review pane is currently open, so Ready badges survive relaunch and clear if a branch moves.
        let candidateIDs = listed
            .filter { $0.state == .active && $0.problem == nil && $0.openComments == 0 }
            .map(\.id)
        let refreshedReady = await Task.detached { () -> Set<String> in
            var ready: Set<String> = []
            for id in candidateIDs {
                if let detail = try? session.readReview(reviewId: id), detail.phase == .ready {
                    ready.insert(id)
                }
            }
            return ready
        }.value
        if refreshedReady != readyReviewIDs { readyReviewIDs = refreshedReady }
        // The list and the shown review change in one step, so the list is never seen
        // without it.
        guard applyScope() else { return }
        let force = forced
        forced = false
        guard isSelected else {
            // So that selecting the tab later reads it, whatever changed meanwhile.
            if force { readFrom = nil }
            return
        }
        if case .loaded = content, !force, readFrom == shown.map(stamp) { return }
        await load()
    }

    private func stamp(of summary: ReviewSummary) -> Stamp {
        let prefix = summary.branchKind == .remote ? "refs/remotes/" : "refs/heads/"
        return Stamp(
            reviewID: summary.id, updatedAtMs: summary.updatedAtMs,
            branchTip: branchTips[prefix + summary.branch])
    }

    func show(_ id: String) async {
        guard summaries.contains(where: { $0.id == id }) else { return }
        beginNavigation()
        generation += 1
        failure = nil
        if id != shownID {
            endSince(restoring: false)
            shownID = id
            selectedPath = nil
            touchedCommentIDs = []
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
        let from = stamp(of: summary)
        do {
            let view = try await Task.detached { try loader(session, summary.id) }.value
            guard asked == generation else { return }
            readFrom = from
            if content != .loaded(view) { content = .loaded(view) }
            if view.detail.phase == .ready {
                readyReviewIDs.insert(summary.id)
            } else {
                readyReviewIDs.remove(summary.id)
            }
            await refreshTouchedComments(reviewID: summary.id)
            // Recheck generation after the async touch detection before modifying `since` or selection.
            guard asked == generation else { return }
            // Whatever kept it from being made may be over.
            if case .unavailable = since { since = .off }
            if sinceWanted {
                // The files shown are the changes', which are read again for the new head.
                await loadSince()
                return
            }
            validateSelection(of: view)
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

    /// Resolves or reopens a comment of the shown review. True once that is saved.
    @discardableResult
    func setStatus(_ status: ReviewCommentStatus, of commentID: String) async -> Bool {
        guard let reviewID = shownID, !changing.contains(commentID) else { return false }
        changing.insert(commentID)
        defer { changing.remove(commentID) }
        failure = nil
        let session = self.session
        let saver = self.saver
        var saved = true
        let save = Task.detached { try saver(session, reviewID, commentID, status) }
        saves[commentID] = save
        defer { saves[commentID] = nil }
        do {
            try await save.value
        } catch {
            saved = false
            if shownID == reviewID { failure = error.displayMessage }
        }
        await reload(force: true)
        return saved
    }

    /// Accepts or rejects a suggested change to a comment of the shown review. True once that
    /// is saved.
    @discardableResult
    func decide(_ proposalID: String, accept: Bool) async -> Bool {
        guard let reviewID = shownID, !deciding.contains(proposalID) else { return false }
        deciding.insert(proposalID)
        defer { deciding.remove(proposalID) }
        failure = nil
        let session = self.session
        var decided = true
        let decider = self.decider
        let write = Task.detached { try decider(session, reviewID, proposalID, accept) }
        decisions[proposalID] = write
        defer { decisions[proposalID] = nil }
        do {
            try await write.value
        } catch {
            decided = false
            if shownID == reviewID { failure = error.displayMessage }
        }
        await reload(force: true)
        return decided
    }

    /// The reply box of a comment. Always the same one, and not published, so that asking for
    /// it changes nothing.
    func draft(for commentID: String) -> ReviewDraft {
        if let draft = drafts[commentID] { return draft }
        let draft = ReviewDraft()
        drafts[commentID] = draft
        return draft
    }

    /// Saves what is typed under a comment of the shown review as a reply, and empties the box.
    /// Nil if there was nothing to send or it could not be saved, which leaves the box as it is.
    func post(_ commentID: String) async -> String? {
        let draft = draft(for: commentID)
        let text = draft.text
        guard let reviewID = shownID, !posting.contains(commentID),
              !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        else { return nil }
        posting.insert(commentID)
        defer { posting.remove(commentID) }
        failure = nil
        let session = self.session
        let poster = self.poster
        let write = Task.detached { try poster(session, reviewID, commentID, text) }
        posts[commentID] = write
        defer { posts[commentID] = nil }
        let messageID: String
        do {
            messageID = try await write.value
        } catch {
            if shownID == reviewID { failure = error.displayMessage }
            return nil
        }
        // Anything typed since is the next reply.
        if draft.text == text { draft.text = "" }
        await reload(force: true)
        return messageID
    }

    /// Keeps the selected file to one the review's list shows, else the first of them.
    private func validateSelection(of view: ReviewView) {
        let hasOutside = !ReviewResults.outsideDiff(view).isEmpty
        let shown = ReviewFileTree.shown(view.files, hasOutside: hasOutside)
        let keeps = selectedPath == ReviewResults.outsidePath
            ? hasOutside : shown.contains { $0.path == selectedPath }
        if !keeps {
            selectedPath = ReviewFileTree.firstPath(shown)
                ?? (hasOutside ? ReviewResults.outsidePath : nil)
        }
    }

    /// The review being shown, if it is loaded.
    private var loadedView: ReviewView? {
        if case let .loaded(view) = content { return view }
        return nil
    }

    /// Starts or ends looking at what changed since the commit last reviewed.
    func showChangesSinceLast(_ on: Bool) async {
        guard on else {
            endSince(restoring: true)
            return
        }
        guard !sinceWanted else { return }
        sinceWanted = true
        pathBeforeSince = selectedPath
        await loadSince()
    }

    private func endSince(restoring: Bool) {
        guard sinceWanted || since != .off else { return }
        // Whatever is still being read is not wanted.
        sinceToken += 1
        sinceWanted = false
        since = .off
        if restoring {
            selectedPath = pathBeforeSince
            // The review may have changed meanwhile, so its list may not show that file.
            if let view = loadedView { validateSelection(of: view) }
        }
        pathBeforeSince = nil
    }

    private func restoreSelection() {
        selectedPath = pathBeforeSince
        pathBeforeSince = nil
        if let view = loadedView { validateSelection(of: view) }
    }

    private func loadSince() async {
        guard let reviewID = shownID else {
            endSince(restoring: false)
            return
        }
        sinceToken += 1
        let token = sinceToken
        if case .shown = since {} else { since = .loading }
        let session = self.session
        let result = await Task.detached {
            Result { try session.reviewChangesSinceLast(reviewId: reviewID) }
        }.value
        guard token == sinceToken, shownID == reviewID, sinceWanted else { return }
        switch result {
        case let .failure(error):
            since = .unavailable(error.displayMessage)
            sinceWanted = false
            restoreSelection()
        case let .success(.unavailable(reason)):
            since = .unavailable(reason)
            // Not wanted once it is known to be impossible; asking again is possible once
            // something changes.
            sinceWanted = false
            restoreSelection()
        case let .success(.changed(from, to, files)):
            // A new review run moves where the changes start from, so it is another view.
            if case let .shown(before, _, _) = since, before != from {
                endSince(restoring: true)
                return
            }
            since = .shown(from: from, to: to, files: files)
            if !files.contains(where: { $0.path == selectedPath }) {
                selectedPath = ReviewFileTree.firstPath(files)
            }
        }
    }

    func clearInstructionFailure() {
        instructionFailure = nil
    }

    /// Adds a standing instruction to a review, the shown one unless the sheet that asked was
    /// opened on another. True once that is saved. A blank one is not added.
    @discardableResult
    func addInstruction(_ text: String, reviewID: String? = nil) async -> Bool {
        let said = text.trimmingCharacters(in: .whitespacesAndNewlines)
        return await changeInstructions(key: "", reviewID: reviewID, skip: said.isEmpty) {
            _ = try $0.addReviewInstruction(reviewId: $1, text: said)
        }
    }

    @discardableResult
    func removeInstruction(_ id: String, reviewID: String? = nil) async -> Bool {
        await changeInstructions(key: id, reviewID: reviewID, skip: false) {
            try $0.removeReviewInstruction(reviewId: $1, instructionId: id)
        }
    }

    private func changeInstructions(
        key: String, reviewID: String?, skip: Bool,
        _ change: @escaping @Sendable (RepoSession, String) throws -> Void
    ) async -> Bool {
        guard !skip, let reviewID = reviewID ?? shownID, !changingInstructions.contains(key)
        else { return false }
        changingInstructions.insert(key)
        defer { changingInstructions.remove(key) }
        instructionFailure = nil
        let session = self.session
        var saved = true
        do {
            try await Task.detached { try change(session, reviewID) }.value
        } catch {
            saved = false
            instructionFailure = error.displayMessage
        }
        await reload(force: true)
        return saved
    }

    func clearFinishFailure() {
        finishFailure = nil
    }

    /// Saves a decision and summary for a review, the shown one unless the sheet that asked was
    /// opened on another. True once that is saved.
    @discardableResult
    func finish(_ decision: ReviewDecision, summary: String, reviewID: String? = nil) async -> Bool {
        guard let reviewID = reviewID ?? shownID, !isFinishing else { return false }
        isFinishing = true
        defer { isFinishing = false }
        finishFailure = nil
        let session = self.session
        let finisher = self.finisher
        let write = Task.detached { try finisher(session, reviewID, decision, summary) }
        finishing = write
        defer { finishing = nil }
        var saved = true
        do {
            try await write.value
        } catch {
            saved = false
            finishFailure = error.displayMessage
        }
        await reload(force: true)
        return saved
    }

    /// Puts the shown review's unresolved comments on the clipboard, as a prompt for a coding
    /// agent.
    func copyPrompt() async {
        await copyExport(.prompt, using: exporter)
    }

    /// The same, as Markdown, with the decision and summary if the review is finished.
    func copyMarkdown() async {
        await copyExport(.markdown, using: markdownExporter)
    }

    private func copyExport(_ kind: ReviewCopyKind, using exporter: @escaping Exporter) async {
        guard let reviewID = shownID else { return }
        failure = nil
        copiedID = nil
        copiedKind = nil
        // Numbered before anything is awaited: the latest press wins.
        copies += 1
        let this = copies
        // A comment just resolved must not go out as unresolved.
        for save in Array(saves.values) { _ = await save.result }
        // Nor may a reply just sent be left behind.
        for post in Array(posts.values) { _ = await post.result }
        // Nor a decision just made.
        if let finishing { _ = await finishing.result }
        for decision in Array(decisions.values) { _ = await decision.result }
        let session = self.session
        do {
            let prompt = try await Task.detached { try exporter(session, reviewID) }.value
            guard copies == this else { return }
            copy(prompt)
        } catch {
            if copies == this, shownID == reviewID { failure = error.displayMessage }
            return
        }
        copiedID = reviewID
        copiedKind = kind
        let wait = copiedFor
        Task {
            try? await Task.sleep(for: wait)
            if copies == this {
                copiedID = nil
                copiedKind = nil
            }
        }
    }

    func askToDelete() {
        pendingDelete = shown
    }

    func cancelDelete() {
        pendingDelete = nil
    }

    func askToRemoveLeftovers() {
        leftoversAsked = leftovers.isEmpty ? nil : leftovers
    }

    func cancelRemovingLeftovers() {
        leftoversAsked = nil
    }

    /// Removes the left-over worktrees of these runs. The core refuses one that is in use.
    func removeLeftovers(_ runIDs: [String]) async {
        failure = nil
        leftoversAsked = nil
        let session = self.session
        let errors = await Task.detached {
            runIDs.compactMap { id -> String? in
                do {
                    try session.removeAbandonedReviewWorktree(runId: id)
                    return nil
                } catch {
                    return error.displayMessage
                }
            }
        }.value
        failure = errors.first
        await reload()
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

    /// Refreshes Git-native "Modified since comment" touch detection for `reviewID`.
    func refreshTouchedComments(reviewID: String? = nil) async {
        guard let target = reviewID ?? shownID else {
            touchedCommentIDs = []
            return
        }
        let session = self.session
        let ids = (try? await Task.detached {
            try session.touchedReviewCommentIds(reviewId: target)
        }.value) ?? []
        if target == shownID {
            touchedCommentIDs = Set(ids)
        }
    }

    /// Prepares the Zero-MCP Send to Terminal (`⌘↩`) payload (inline for short reviews, or
    /// `<git-common-dir>/gitcraft/reviews/<id>/open-comments.md` + 1-line instruction for larger ones).
    func prepareTerminalPayload(reviewID: String? = nil, commentIDs: [String]? = nil) async -> ReviewTerminalPayload? {
        guard let id = reviewID ?? shownID else { return nil }
        failure = nil
        // Ensure any in-flight comment status changes, replies, or decisions are persisted first.
        for save in Array(saves.values) { _ = await save.result }
        for post in Array(posts.values) { _ = await post.result }
        if let finishing { _ = await finishing.result }
        for decision in Array(decisions.values) { _ = await decision.result }
        let session = self.session
        do {
            return try await Task.detached {
                try session.prepareReviewTerminalPayload(reviewId: id, commentIds: commentIDs)
            }.value
        } catch {
            failure = error.displayMessage
            return nil
        }
    }

    /// Adds a human inline comment on a working-tree file for `reviewID` (defaults to `shownID`).
    @discardableResult
    func addWorkingTreeComment(
        reviewID: String? = nil,
        path: String,
        lineStart: UInt32 = 0,
        lineEnd: UInt32 = 0,
        body: String
    ) async -> Bool {
        guard let target = reviewID ?? shownID else { return false }
        let session = self.session
        let payload = NewReviewComment(path: path, lineStart: lineStart, lineEnd: lineEnd, body: body)
        do {
            _ = try await Task.detached {
                try session.addWorkingTreeComment(reviewId: target, comment: payload)
            }.value
            await reload(force: true)
            if target == shownID {
                await load()
            }
            return true
        } catch {
            failure = error.displayMessage
            return false
        }
    }

    /// Lightweight local-review "Mark Ready" toggle (reserves the full Finish Review sheet for
    /// GitHub PR reviews).
    @discardableResult
    func markLocalReady(reviewID: String? = nil) async -> Bool {
        let saved = await finish(.approve, summary: "Marked ready", reviewID: reviewID)
        if !saved, let err = finishFailure {
            failure = err
        }
        return saved
    }
}
