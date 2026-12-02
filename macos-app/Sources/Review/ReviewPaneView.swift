import SwiftUI

/// The Review tab: which review shows, its files, and the saved diff of one of them.
struct ReviewPaneView: View {
    private let tab: RepoTab
    @ObservedObject private var reviews: ReviewTabModel
    @ObservedObject private var runner: ReviewRunner
    @ObservedObject private var agents: AgentModel
    @AppStorage(BottomPanelDefaults.maximizedKey) private var isMaximized = false
    @AppStorage(BottomPanelDefaults.collapsedKey) private var isCollapsed = false
    @FocusState private var fileListFocused: Bool
    /// The selected file's rows, made once for each change of file or diff.
    @State private var rows: [DiffRow] = []
    @State private var revision = UUID()
    @State private var rowsPath: String?
    /// The selected file's comments, and those whose file is not in the diff.
    @State private var entries: [ReviewCardEntry] = []
    @State private var outside: [ReviewCardModel] = []
    @State private var cardState = ReviewCardState()
    /// Where the diff was last asked to scroll.
    @State private var jump: DiffJump?
    /// The part of the file that shows, and what has been opened of the rest.
    @State private var focus = ReviewDiffFocus(rows: [], entries: [], gaps: [])
    @State private var revealed = IndexSet()
    @State private var showsFullDiff = false
    @State private var showsFinishSheet = false
    /// The review the Finish sheet was opened on.
    @State private var finishReviewID: String?
    @State private var showsInstructions = false
    /// The review the instructions sheet was opened on.
    @State private var instructionsReviewID: String?
    /// Folders start open.
    @State private var collapsedFolderPaths: Set<String> = []

    init(tab: RepoTab, agents: AgentModel? = nil) {
        self.tab = tab
        _reviews = ObservedObject(wrappedValue: tab.reviewTab)
        _runner = ObservedObject(wrappedValue: tab.reviewRunner)
        _agents = ObservedObject(wrappedValue: agents ?? .shared)
    }

    private var runKey: ReviewRunner.Key? {
        reviews.shownID.map { ReviewRunner.Key(repository: tab.commonDir, reviewID: $0) }
    }

    /// Where the shown review stands with its agent. Nil until something is known.
    private var runStatus: ReviewRunStatus? {
        guard let key = runKey else { return nil }
        let active = runner.active[key]
        guard view != nil || active != nil else { return nil }
        return ReviewRunStatus.of(
            runs: view?.detail.runs ?? [], active: active, outcome: runner.outcomes[key],
            outcomeRun: runner.outcomeRuns[key], ownRuns: runner.ownRuns)
    }

    /// The run of the shown review under way here, a reply's included.
    private var activeRun: ReviewRunner.Active? { runKey.flatMap { runner.active[$0] } }

    /// The agent the shown review was set up with.
    private var adapter: AgentAdapter? {
        reviews.shown.flatMap { $0.problem == nil ? ReviewRunner.adapter(named: $0.agentAdapter) : nil }
    }

    /// Why a run cannot be started now.
    private var blocked: String? {
        guard agents.isEnabled, let status = runStatus else { return nil }
        if case .running = status { return nil }
        if activeRun?.reply != nil { return "The reviewer is answering a reply." }
        return agentProblem
    }

    /// Why the review's agent cannot be asked anything.
    private var agentProblem: String? {
        guard let adapter else { return nil }
        let name = agentDisplayName(adapter: adapter)
        guard let probe = agents.probe(for: adapter) else { return "Checking \(name)…" }
        return ReviewStartModel.agentProblem(probe: probe, agent: name)
    }

    private var view: ReviewView? {
        if case let .loaded(view) = reviews.content { return view }
        return nil
    }

    /// The changes since the last review, while they are the ones looked at.
    private var sinceFiles: [ReviewViewFile]? {
        if case let .shown(_, _, files) = reviews.since { return files }
        return nil
    }

    private var isLookingAtChanges: Bool {
        switch reviews.since {
        case .loading, .shown: return true
        case .off, .unavailable: return false
        }
    }

    /// The files of what is shown: the review's, or the changes since it.
    private var activeFiles: [ReviewViewFile] {
        sinceFiles ?? (isLookingAtChanges ? [] : view?.files ?? [])
    }

    private var selectedFile: ReviewViewFile? {
        activeFiles.first { $0.path == reviews.selectedPath }
    }

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider()
            if let status = runStatus {
                ReviewRunBanner(
                    status: status, agent: adapter.map { agentDisplayName(adapter: $0) } ?? "The agent",
                    blocked: blocked)
            }
            leftoverNotice
            notes
            content
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("review-pane")
        // The branch may have moved, or the review gone, since the tab was last looked at.
        .task { await reviews.reload(force: true) }
        // So the button can say that the agent is missing before it is pressed. Again when the
        // agent's setup changes and drops the result.
        .task(id: "\(String(describing: adapter)) \(agents.isEnabled) \(adapter.map { agents.probe(for: $0) == nil } ?? false)") {
            if agents.isEnabled, let adapter { _ = await agents.ensureProbe(for: adapter) }
        }
        .onAppear {
            if isMaximized { DispatchQueue.main.async { fileListFocused = true } }
        }
        .onChange(of: isMaximized) { updateKeyboardFocus() }
        .onChange(of: isCollapsed) {
            // A collapsed pane is clipped, so the arrow keys go back to the commit list.
            if isCollapsed { releaseKeyboard() }
        }
        .onChange(of: view, initial: true) { readView() }
        .onChange(of: reviews.selectedPath) { readView() }
        .onChange(of: reviews.since) { readView() }
        .onChange(of: reviews.shownID) { collapsedFolderPaths = [] }
        .sheet(isPresented: $showsFinishSheet) {
            ReviewFinishSheet(
                initial: view.flatMap { ReviewResults.currentDecision($0.detail) },
                isFinishing: reviews.isFinishing, failure: reviews.finishFailure,
                onFinish: { decision, summary in
                    Task {
                        let saved = await reviews.finish(decision, summary: summary, reviewID: finishReviewID)
                        if saved { showsFinishSheet = false }
                    }
                },
                onCancel: { showsFinishSheet = false })
        }
        .sheet(isPresented: $showsInstructions) {
            ReviewInstructionsSheet(
                instructions: view?.detail.instructions ?? [],
                changing: reviews.changingInstructions, failure: reviews.instructionFailure,
                onAdd: { await reviews.addInstruction($0, reviewID: instructionsReviewID) },
                onRemove: { id in
                    Task { await reviews.removeInstruction(id, reviewID: instructionsReviewID) }
                },
                onDone: { showsInstructions = false })
        }
        // The sheets are about the review they were opened on.
        .onChange(of: reviews.shownID) {
            showsFinishSheet = false
            showsInstructions = false
        }
        .confirmationDialog(
            ReviewText.deleteTitle(branch: reviews.pendingDelete?.branch ?? ""),
            isPresented: Binding(
                get: { reviews.pendingDelete != nil },
                set: { if !$0 { reviews.cancelDelete() } }),
            presenting: reviews.pendingDelete
        ) { asked in
            Button("Delete Review", role: .destructive) {
                Task { await reviews.delete(asked.id) }
            }
            Button("Cancel", role: .cancel) {}
        } message: { _ in
            Text("Its comments and history will be lost. This cannot be undone.")
        }
    }

    @ViewBuilder private var leftoverNotice: some View {
        if !reviews.leftovers.isEmpty {
            HStack(spacing: 8) {
                Label(ReviewText.leftovers(reviews.leftovers.count), systemImage: "folder.badge.questionmark")
                    .foregroundStyle(.secondary)
                Button("Remove…") { reviews.askToRemoveLeftovers() }
                    .accessibilityIdentifier("review-leftovers")
                Spacer()
            }
            .font(.system(size: 12))
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            // On a view of its own, so that it does not displace the delete question.
            .confirmationDialog(
                "Remove the left-over copies?",
                isPresented: Binding(
                    get: { reviews.leftoversAsked != nil },
                    set: { if !$0 { reviews.cancelRemovingLeftovers() } }),
                presenting: reviews.leftoversAsked
            ) { asked in
                Button("Remove", role: .destructive) {
                    Task { await reviews.removeLeftovers(asked.map(\.runId)) }
                }
                Button("Cancel", role: .cancel) {}
            } message: { asked in
                Text("These folders and any changes in them will be deleted:\n"
                    + asked.map(\.path).joined(separator: "\n"))
            }
            Divider()
        }
    }

    private var header: some View {
        HStack(spacing: 10) {
            if reviews.summaries.count > 1 {
                switcher
            } else {
                Text(title(of: reviews.shown))
                    .font(.headline)
                    .lineLimit(1)
            }
            if let shown = reviews.shown, shown.problem == nil {
                Text("→ \(ReviewText.shortRef(shown.baseRef))")
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .help("The base this review compares against")
            }
            if let view {
                Text(ReviewText.stats(view.files))
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(.secondary)
                Text(ReviewText.phase(view.detail.phase))
                    .font(.caption.weight(.semibold))
                    .padding(.horizontal, 7)
                    .padding(.vertical, 2)
                    .background(Capsule().fill(Color.primary.opacity(0.1)))
            }
            Spacer()
            if let view, view.detail.comments.contains(where: { $0.status == .open }) {
                sendToTerminalButton(view)
            }
            if let view, !view.detail.comments.isEmpty || ReviewResults.currentDecision(view.detail) != nil {
                copyButton(view)
                copyMarkdownButton(view)
            }
            if let view, view.branch == .moved || isLookingAtChanges || sinceReason != nil {
                sinceButton
            }
            if let view, ReviewResults.canFinish(view.detail) {
                if view.detail.review.branchKind == .local {
                    localMarkReadyButton(view)
                } else {
                    Button("Finish Review…") { openFinishSheet() }
                        .help("Submit review decision (Approve, Request changes, or Comment)")
                        .accessibilityIdentifier("review-finish")
                }
            }
            if let status = runStatus, let key = runKey {
                ReviewRunButton(
                    status: status, blocked: blocked, aiEnabled: agents.isEnabled,
                    onStart: { tab.startReviewRun(key.reviewID, agents: agents) },
                    onCancel: { runner.cancel(key) })
            }
            Menu {
                if let view, ReviewResults.canFinish(view.detail), view.detail.review.branchKind == .local {
                    Button("Finish Review…") { openFinishSheet() }
                        .accessibilityIdentifier("review-finish")
                }
                Button("Standing Instructions…") { openInstructionsSheet() }
                    .disabled(view == nil)
                    .accessibilityIdentifier("review-instructions")
                Divider()
                Button("Delete Review…", role: .destructive) { reviews.askToDelete() }
            } label: {
                Image(systemName: "ellipsis.circle")
            }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .fixedSize()
            .accessibilityLabel("Review Actions")
            .accessibilityIdentifier("review-actions")
        }
        .paneHeaderBar()
    }

    private var sinceTo: String? {
        if case let .shown(_, to, _) = reviews.since { return String(to.prefix(7)) }
        return nil
    }

    /// Why the changes since the last review cannot be shown.
    private var sinceReason: String? {
        if case let .unavailable(reason) = reviews.since { return reason }
        return nil
    }

    private var sinceButton: some View {
        Button(isLookingAtChanges ? "Back to review" : "Changes since last review") {
            Task { await reviews.showChangesSinceLast(!isLookingAtChanges) }
        }
        .disabled(sinceReason != nil)
        .help(sinceReason ?? "Only what changed since the commit last reviewed")
        .accessibilityIdentifier("review-since")
    }

    @ViewBuilder private var sinceLine: some View {
        if case let .shown(from, to, _) = reviews.since {
            Text(ReviewText.sinceLine(from: from, to: to))
                .font(.system(size: 12))
                .foregroundStyle(.secondary)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
                .accessibilityIdentifier("review-since-line")
            Divider()
        } else if let reason = sinceReason {
            Label("Changes since the last review are not available: \(reason)", systemImage: "info.circle")
                .font(.system(size: 12))
                .foregroundStyle(.secondary)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
                .accessibilityIdentifier("review-since-line")
            Divider()
        }
    }

    private func openInstructionsSheet() {
        reviews.clearInstructionFailure()
        instructionsReviewID = reviews.shownID
        showsInstructions = true
    }

    private func openFinishSheet() {
        reviews.clearFinishFailure()
        finishReviewID = reviews.shownID
        showsFinishSheet = true
    }

    private func sendToTerminalButton(_ view: ReviewView) -> some View {
        Button {
            let reviewID = view.detail.review.id
            let reviewedBranch = view.detail.review.branch
            let session = tab.session
            Task {
                // Resolve the review's checkout via the shared ref-kind-aware Rust API (handling
                // both local branch reviews and unambiguous remote-tracking checkouts) BEFORE
                // preparing the payload so switching workspaces mid-flight never misroutes.
                let resolvedPath: String?
                do {
                    resolvedPath = try await Task.detached(priority: .userInitiated) {
                        try session.resolveReviewWorkspacePath(reviewId: reviewID)
                    }.value
                } catch {
                    tab.showError(error)
                    return
                }
                guard let targetPath = resolvedPath else {
                    tab.showError(
                        GitCraftError.Message(
                            msg: "Branch \"\(reviewedBranch)\" has no unambiguous workspace checkout. Switch to or create a workspace tracking it before sending comments to Terminal."
                        )
                    )
                    return
                }
                guard let payload = await reviews.prepareTerminalPayload(reviewID: reviewID) else { return }
                if tab.activeCheckoutPath != targetPath {
                    tab.switchCheckout(to: targetPath)
                }
                tab.openTerminalTab()
                let result = await WorkspaceTerminalStore.shared.sendToTerminal(
                    payload.pasteText,
                    for: targetPath,
                    in: tab,
                    pressEnter: false
                )
                if result == false {
                    tab.showError(
                        GitCraftError.Message(
                            msg: "Could not paste multiline review comments because the active shell has not enabled bracketed paste mode (CSI ?2004h). Use Copy as Prompt or switch to a shell/agent that supports bracketed paste."
                        )
                    )
                }
            }
        } label: {
            Label("Send to Terminal", systemImage: "terminal")
        }
        .keyboardShortcut(.return, modifiers: .command)
        .help("Bracketed-paste open review comments into the reviewed branch's workspace terminal (⌘↩)")
        .accessibilityIdentifier("review-send-to-terminal")
    }

    private func localMarkReadyButton(_ view: ReviewView) -> some View {
        let isReady = view.detail.phase == .ready
        return Button {
            Task { _ = await reviews.markLocalReady(reviewID: view.detail.review.id) }
        } label: {
            Label(isReady ? "Ready" : "Mark Ready", systemImage: isReady ? "checkmark.circle.fill" : "checkmark.circle")
        }
        .disabled(reviews.isFinishing || isReady)
        .help(isReady ? "This local review is marked ready" : "Mark this local review ready")
        .accessibilityIdentifier("review-mark-ready")
    }

    private func copyButton(_ view: ReviewView) -> some View {
        let anyOpen = view.detail.comments.contains { $0.status == .open }
        let copied = reviews.copiedID == view.detail.review.id && reviews.copiedKind == .prompt
        return Button(copied ? "Copied" : "Copy as Prompt") {
            Task { await reviews.copyPrompt() }
        }
        .disabled(!anyOpen)
        .help(anyOpen
            ? "Copies the unresolved comments as instructions for a coding agent"
            : "Every comment is resolved.")
        .accessibilityIdentifier("review-copy-prompt")
    }

    private func copyMarkdownButton(_ view: ReviewView) -> some View {
        let anyOpen = view.detail.comments.contains { $0.status == .open }
        let decided = ReviewResults.currentDecision(view.detail) != nil
        let copied = reviews.copiedID == view.detail.review.id && reviews.copiedKind == .markdown
        return Button(copied ? "Copied" : "Copy as Markdown") {
            Task { await reviews.copyMarkdown() }
        }
        .disabled(!anyOpen && !decided)
        .help(anyOpen || decided
            ? "Copies the unresolved comments and your decision as Markdown"
            : "Every comment is resolved.")
        .accessibilityIdentifier("review-copy-markdown")
    }

    @ViewBuilder private func decisionLine(_ view: ReviewView) -> some View {
        if let decided = ReviewResults.currentDecision(view.detail) {
            HStack(spacing: 8) {
                Image(systemName: "checkmark.seal")
                Text(ReviewText.decisionLine(decided))
                    .lineLimit(3)
                    .textSelection(.enabled)
                Button("Edit…") { openFinishSheet() }
                    .buttonStyle(.link)
                    .accessibilityIdentifier("review-edit-decision")
                Spacer(minLength: 0)
            }
            .font(.system(size: 12))
            .foregroundStyle(.secondary)
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .accessibilityIdentifier("review-decision")
            Divider()
        }
    }

    private var switcher: some View {
        Menu {
            ForEach(reviews.summaries, id: \.id) { summary in
                Toggle(title(of: summary), isOn: Binding(
                    get: { summary.id == reviews.shownID },
                    set: { _ in Task { await reviews.show(summary.id) } }))
            }
        } label: {
            Text(title(of: reviews.shown))
                .font(.headline)
        }
        .menuStyle(.borderlessButton)
        .fixedSize()
        .accessibilityIdentifier("review-switcher")
    }

    private func title(of summary: ReviewSummary?) -> String {
        guard let summary else { return "Review" }
        return summary.problem == nil ? summary.branch : "Unreadable review"
    }

    @ViewBuilder private var notes: some View {
        let note = view.flatMap { ReviewText.branchNote($0.branch) }
        if note != nil || reviews.failure != nil {
            VStack(alignment: .leading, spacing: 4) {
                if let note {
                    Label(note, systemImage: "info.circle")
                        .foregroundStyle(.secondary)
                }
                if let failure = reviews.failure {
                    Text(failure)
                        .foregroundStyle(.red)
                        .textSelection(.enabled)
                }
            }
            .font(.system(size: 12))
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            Divider()
        }
    }

    @ViewBuilder private var content: some View {
        switch reviews.content {
        case .none, .loading:
            ProgressView().controlSize(.small)
        case let .unreadable(why):
            EmptyDiffView(message: why)
        case let .loaded(view):
            VStack(spacing: 0) {
                if isLookingAtChanges {
                    sinceLine
                    if case .loading = reviews.since {
                        ProgressView().controlSize(.small).frame(maxWidth: .infinity, maxHeight: .infinity)
                    } else if activeFiles.isEmpty {
                        EmptyDiffView(message: "No changes since the last review.")
                    } else {
                        files(view)
                    }
                } else {
                    sinceLine
                    decisionLine(view)
                    ReviewSummaryList(summaries: ReviewResults.summaries(view.detail))
                    files(view)
                }
            }
        }
    }

    private func files(_ view: ReviewView) -> some View {
        let listed = ReviewFileTree.shown(activeFiles, hasOutside: !outside.isEmpty)
        return HSplitView {
            ReviewFileList(
                files: listed, outsideCount: outside.count,
                outsideOpen: ReviewResults.openCount(outside), selection: $reviews.selectedPath,
                collapsedFolderPaths: $collapsedFolderPaths,
                // A file clicked again goes back to its comment. Another file does so once
                // its rows are read.
                onClick: { path in
                    if path == rowsPath { jumpToComment() }
                })
                .focusable()
                .focused($fileListFocused)
                .focusEffectDisabled()
                .arrowKeySelection { moveSelection(by: $0, in: listed) }
                .frame(minWidth: 220, idealWidth: 280, maxWidth: 420)
                .accessibilityElement(children: .contain)
                .accessibilityIdentifier("review-files")

            diff(view)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    @ViewBuilder private func diff(_ view: ReviewView) -> some View {
        if reviews.selectedPath == ReviewResults.outsidePath {
            cardList(outside, message: "Comments on files that are not in this diff.")
        } else if rows.isEmpty, !entries.isEmpty {
            // A file whose changes are not shown still shows what was said about it.
            cardList(entries.map(\.card), message: ReviewText.emptyDiff(selectedFile))
        } else {
            DiffPaneContainer(
                filePath: reviews.selectedPath,
                badgeText: sinceTo ?? String(view.headOid.prefix(7)),
                badgeColor: .blue,
                diffRows: focus.rows,
                diffRevision: revision,
                emptyMessage: ReviewText.emptyDiff(selectedFile),
                cards: cardState.diffCards(
                    focus.entries,
                    saving: reviews.changing,
                    touched: reviews.touchedCommentIDs,
                    state: { reply(to: $0).state }
                )
                    + focus.gaps.map { DiffCard(id: $0.id, afterRow: $0.afterRow, revision: $0.hidden.count) },
                cardView: { id in
                    if let gap = focus.gaps.first(where: { $0.id == id }) {
                        return AnyView(ReviewGapRow(
                            title: gap.title,
                            onOpen: {
                                revealed.formUnion(gap.opened)
                                layOut()
                            },
                            onShowAll: {
                                showsFullDiff = true
                                layOut()
                            }))
                    }
                    guard let card = entries.first(where: { $0.card.id == id })?.card else {
                        return AnyView(EmptyView())
                    }
                    return AnyView(commentCard(card))
                },
                jump: jump
            )
        }
    }

    private func cardList(_ cards: [ReviewCardModel], message: String) -> some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                Text(message)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .padding(12)
                ForEach(cards) { commentCard($0) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .background(Color(nsColor: .textBackgroundColor))
    }

    private func commentCard(_ card: ReviewCardModel) -> ReviewCommentCard {
        ReviewCommentCard(
            card: card, isOpen: cardState.isOpen(card), isSaving: reviews.changing.contains(card.id),
            reply: reply(to: card),
            isModifiedSinceComment: reviews.touchedCommentIDs.contains(card.id),
            onToggle: { cardState.toggle(card) },
            onSetStatus: {
                Task {
                    // A card opened or closed by hand goes back to how its new status starts.
                    if await reviews.setStatus(card.statusChange, of: card.id) { cardState.reset(card.id) }
                }
            })
    }

    private func reply(to card: ReviewCardModel) -> ReviewCardReply {
        let active = activeRun
        let key = runKey
        return ReviewCardReply(
            draft: reviews.draft(for: card.id),
            agentName: adapter.map { agentDisplayName(adapter: $0) } ?? "The agent",
            aiEnabled: agents.isEnabled,
            blocked: ReviewReplyGate.reason(
                status: runStatus, agentProblem: agentProblem,
                ownReplyPending: active?.reply?.commentID == card.id
                    || (card.unanswered.map { runner.queued.contains($0) } ?? false)),
            isPosting: reviews.posting.contains(card.id),
            answering: active?.reply?.commentID == card.id ? active : nil,
            failure: card.unanswered.flatMap { runner.replyFailures[$0] },
            isQueued: card.unanswered.map { runner.queued.contains($0) } ?? false,
            isBusy: active != nil,
            deciding: reviews.deciding,
            onDecide: { id, accept in
                Task {
                    // A comment withdrawn or changed goes back to how its status starts.
                    if await reviews.decide(id, accept: accept) { cardState.reset(card.id) }
                }
            },
            onPost: { Task { await tab.postReply(card.id, agents: agents) } },
            onAskAgain: {
                guard let message = card.unanswered else { return }
                tab.askAgain(card.id, messageID: message, agents: agents)
            },
            onCancel: {
                if let key { runner.cancel(key) }
            })
    }

    /// Takes the selected file's rows and comments from the view. The rows are replaced only
    /// when they differ, so that reading the review again leaves the diff where it is.
    private func readView() {
        let next = ReviewText.rows(selectedFile?.rows ?? [])
        let isAnotherFile = rowsPath != reviews.selectedPath
        if next != rows || isAnotherFile {
            rows = next
            rowsPath = reviews.selectedPath
            // What was opened belongs to the rows it was opened in.
            revealed = []
            showsFullDiff = false
            focus = ReviewDiffFocus(rows: [], entries: [], gaps: [])
        }
        if isLookingAtChanges {
            // The changes carry no comments: those stay in the review.
            entries = []
            outside = []
        } else if let view {
            entries = reviews.selectedPath.map { path in
                ReviewResults.cards(in: view, path: path).map {
                    ReviewCardEntry(afterRow: $0.afterRow, card: $0.card, firstRow: $0.firstRow)
                }
            } ?? []
            outside = ReviewResults.outsideDiff(view)
        } else {
            entries = []
            outside = []
        }
        layOut()
        // A diff read again stays where it is scrolled.
        if isAnotherFile { jumpToComment() }
    }

    /// Works out what of the file shows. The diff is replaced only when its lines differ.
    private func layOut() {
        let next = ReviewDiffFocus.of(
            rows: rows, entries: entries, revealed: revealed, full: showsFullDiff)
        if next.rows != focus.rows { revision = UUID() }
        focus = next
    }

    private func jumpToComment() {
        jump = ReviewCardEntry.jumpTarget(entries).map { DiffJump(cardID: $0, token: UUID()) }
    }

    private func moveSelection(by delta: Int, in files: [ReviewViewFile]) {
        if let next = ReviewFileTree.path(
            movingBy: delta, from: reviews.selectedPath, in: files, hasOutside: !outside.isEmpty,
            collapsed: collapsedFolderPaths)
        {
            reviews.selectedPath = next
        }
    }

    private func updateKeyboardFocus() {
        if isMaximized {
            fileListFocused = true
        } else {
            releaseKeyboard()
        }
    }

    private func releaseKeyboard() {
        fileListFocused = false
        NotificationCenter.default.post(name: .focusCommitTable, object: nil)
    }
}
