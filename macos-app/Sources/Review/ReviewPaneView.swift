import SwiftUI

/// The Review tab: which review shows, its files, and the saved diff of one of them.
struct ReviewPaneView: View {
    @ObservedObject private var reviews: ReviewTabModel
    @AppStorage(BottomPanelDefaults.maximizedKey) private var isMaximized = false
    @AppStorage(BottomPanelDefaults.collapsedKey) private var isCollapsed = false
    @FocusState private var fileListFocused: Bool
    /// The selected file's rows, made once for each change of file or diff.
    @State private var rows: [DiffRow] = []
    @State private var revision = UUID()

    init(tab: RepoTab) {
        _reviews = ObservedObject(wrappedValue: tab.reviewTab)
    }

    private var view: ReviewView? {
        if case let .loaded(view) = reviews.content { return view }
        return nil
    }

    private var selectedFile: ReviewViewFile? {
        view?.files.first { $0.path == reviews.selectedPath }
    }

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider()
            notes
            content
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("review-pane")
        // The branch may have moved, or the review gone, since the tab was last looked at.
        .task { await reviews.reload() }
        .onAppear {
            if isMaximized { DispatchQueue.main.async { fileListFocused = true } }
        }
        .onChange(of: isMaximized) { updateKeyboardFocus() }
        .onChange(of: isCollapsed) {
            // A collapsed pane is clipped, so the arrow keys go back to the commit list.
            if isCollapsed { releaseKeyboard() }
        }
        .onChange(of: selectedFile, initial: true) {
            rows = ReviewText.rows(selectedFile?.rows ?? [])
            revision = UUID()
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
            Menu {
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
            HSplitView {
                ReviewFileList(files: view.files, selection: $reviews.selectedPath)
                    .focusable()
                    .focused($fileListFocused)
                    .focusEffectDisabled()
                    .arrowKeySelection { moveSelection(by: $0, in: view.files) }
                    .frame(minWidth: 220, idealWidth: 280, maxWidth: 420)
                    .accessibilityElement(children: .contain)
                    .accessibilityIdentifier("review-files")

                DiffPaneContainer(
                    filePath: reviews.selectedPath,
                    badgeText: String(view.headOid.prefix(7)),
                    badgeColor: .blue,
                    diffRows: rows,
                    diffRevision: revision,
                    emptyMessage: ReviewText.emptyDiff(selectedFile)
                )
            }
        }
    }

    private func moveSelection(by delta: Int, in files: [ReviewViewFile]) {
        guard let current = files.firstIndex(where: { $0.path == reviews.selectedPath }) else {
            reviews.selectedPath = files.first?.path
            return
        }
        let next = min(max(current + delta, 0), files.count - 1)
        if next != current { reviews.selectedPath = files[next].path }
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
