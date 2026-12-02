import SwiftUI

/// The commit description in a larger editor, for longer messages. Edits go straight to the
/// composer's description, so closing the sheet keeps them.
struct ExpandedDescriptionSheet: View {
    @Binding var text: String
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Extended description")
                .font(.system(size: 13, weight: .semibold))
            TextEditor(text: $text)
                .font(.system(size: 13))
                .scrollContentBackground(.hidden)
                .padding(6)
                .inputFieldBox()
            HStack {
                Spacer()
                Button("Done") { dismiss() }
                    .keyboardShortcut(.defaultAction)
                    .controlSize(.large)
            }
        }
        .padding(20)
        .frame(width: 560, height: 420)
    }
}

struct InspectorView: View {
    @ObservedObject var tab: RepoTab
    @ObservedObject private var reviews: ReviewTabModel
    @AppStorage(BottomPanelDefaults.collapsedKey) private var isCollapsed = false
    @AppStorage(BottomPanelDefaults.maximizedKey) private var isMaximized = false

    init(tab: RepoTab) {
        self.tab = tab
        _reviews = ObservedObject(wrappedValue: tab.reviewTab)
    }

    private var paneContext: BottomPaneContext {
        if tab.compareState.isActive || !tab.selectedCommits.isEmpty {
            return .other
        }
        return tab.selectedCommit == nil ? .workingChanges : .singleCommit
    }

    private var isSingleCommit: Bool {
        paneContext == .singleCommit
    }

    private var isWorkingChanges: Bool {
        paneContext == .workingChanges
    }

    private var tabs: [BottomPaneTab] {
        BottomPaneTab.tabs(context: paneContext, hasReviews: reviews.hasReviews)
    }

    private var selection: Binding<BottomPaneTab> {
        Binding(
            get: {
                if reviews.isSelected && reviews.hasReviews { return .review }
                if tab.isTerminalTabSelected && isWorkingChanges { return .terminal }
                return isSingleCommit ? tab.commitPane : .changes
            },
            set: { chosen in
                switch chosen {
                case .review:
                    tab.leaveTerminalTab()
                    reviews.beginNavigation()
                    reviews.isSelected = true
                case .terminal:
                    guard isWorkingChanges else { return }
                    reviews.leave()
                    tab.isTerminalTabSelected = true
                    tab.requestTerminalFocus()
                case .commit, .changes:
                    reviews.leave()
                    tab.leaveTerminalTab()
                    if isSingleCommit { tab.commitPane = chosen }
                }
            })
    }

    var body: some View {
        VStack(spacing: 0) {
            if !tabs.isEmpty {
                BottomPaneBar(tabs: tabs, selection: selection)
                Divider()
            }
            if reviews.isSelected && reviews.hasReviews {
                ReviewPaneView(tab: tab)
            } else if tab.isTerminalTabSelected && isWorkingChanges {
                GhosttyTerminalView(tab: tab)
            } else {
                selectionView
            }
        }
        .onChange(of: reviews.hasReviews) {
            // Without the bar there is nothing to reopen or restore the pane with.
            if tabs.isEmpty {
                isCollapsed = false
                isMaximized = false
            }
        }
    }

    @ViewBuilder private var selectionView: some View {
        if tab.compareState.isActive {
            CompareInspectorView(tab: tab)
        } else if !tab.selectedCommits.isEmpty {
            MultiCommitInspectorView(tab: tab)
        } else if let commit = tab.selectedCommit {
            CommitInspectorView(tab: tab, commit: commit)
        } else {
            WorkingChangesInspectorView(tab: tab)
        }
    }
}

private struct WorkingChangesInspectorView: View {
    @ObservedObject var tab: RepoTab
    @ObservedObject private var reviews: ReviewTabModel
    @AppStorage(GitPreferences.autoStageOnCommitKey) private var autoStageOnCommit = true
    /// Set by clicking a file, so the arrow keys move through the file lists.
    @FocusState private var fileListFocused: Bool
    /// Each list's folders open and close on their own. They start expanded.
    @State private var collapsedStagedFolders: Set<String> = []
    @State private var collapsedUnstagedFolders: Set<String> = []
    @State private var isCommentPopoverPresented = false
    @State private var workingCommentLine = ""
    @State private var workingCommentBody = ""
    @State private var workingCommentError: String?

    init(tab: RepoTab) {
        self.tab = tab
        _reviews = ObservedObject(wrappedValue: tab.reviewTab)
    }

    private var activeBranchReviewID: String? {
        guard !tab.currentBranch.isEmpty else { return nil }
        return reviews.summaries.first {
            $0.state == .active && $0.branch == tab.currentBranch
        }?.id
    }

    private var canCommit: Bool {
        tab.canCommit(autoStage: autoStageOnCommit)
    }

    @AppStorage(BottomPanelDefaults.collapsedKey) private var isCollapsed = false
    @AppStorage(BottomPanelDefaults.maximizedKey) private var isMaximized = false

    private var skipHooksToggle: some View {
        Toggle("Skip Hooks", isOn: $tab.skipHooks)
            .toggleStyle(.checkbox)
            .font(.system(size: 12))
            .lineLimit(1)
            .fixedSize()
    }

    private var amendToggle: some View {
        Toggle("Amend", isOn: Binding(
            get: { tab.amendCommit },
            set: { tab.setAmend($0) }
        ))
        .toggleStyle(.checkbox)
        .font(.system(size: 12))
        .lineLimit(1)
        .fixedSize()
    }

    private func stashButton(fillWidth: Bool) -> some View {
        Button {
            tab.presentNewStash()
        } label: {
            Text("Stash…")
                .lineLimit(1)
                .frame(maxWidth: fillWidth ? .infinity : nil)
        }
        .fixedSize(horizontal: !fillWidth, vertical: true)
        .disabled(tab.totalChangesCount == 0 || tab.isBusy)
    }

    /// One combo control, always drawn with both halves. When committing isn't possible it turns
    /// grey and both halves are inert. With `fillWidth` the Commit half stretches to the row.
    @ViewBuilder
    private func commitControl(fillWidth: Bool) -> some View {
        let combo = HStack(spacing: 0) {
            // Padding and the hit shape live inside the label, so the whole
            // half is clickable, not just the text.
            Button {
                tab.commitChanges()
            } label: {
                Text("Commit")
                    .padding(.horizontal, 14)
                    .frame(maxWidth: fillWidth ? .infinity : nil, maxHeight: .infinity)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .keyboardShortcut(.return, modifiers: .command)
            .disabled(!canCommit)
            .accessibilityIdentifier("commit-button")

            Rectangle()
                .fill((canCommit ? Color.white : Color.secondary).opacity(0.35))
                .frame(width: 1)
                .padding(.vertical, 4)

            Menu {
                Button("Commit and Push") {
                    tab.commitChanges(pushAfter: true)
                }
            } label: {
                Image(systemName: "chevron.down")
                    .font(.system(size: 9, weight: .bold))
                    .padding(.horizontal, 9)
                    .frame(maxHeight: .infinity)
                    .contentShape(Rectangle())
            }
            .menuStyle(.button)
            .menuIndicator(.hidden)
            .buttonStyle(.plain)
            .fixedSize()
            .disabled(!canCommit)
            .help("More commit options")
            .accessibilityIdentifier("commit-menu")
        }
            .foregroundStyle(canCommit ? Color.white : Color.secondary)
            .frame(height: 23)
            .background(
                canCommit ? Color.accentColor : Color.secondary.opacity(0.15),
                in: RoundedRectangle(cornerRadius: 6)
            )
        if fillWidth {
            combo
        } else {
            combo.fixedSize()
        }
    }

    private func select(_ file: FileChange) {
        fileListFocused = true
        tab.selectWorkingFile(file)
    }

    private func scrollToSelection(_ proxy: ScrollViewProxy) {
        guard let path = tab.selectedFilePath else { return }
        proxy.scrollTo(FileChange.listRowID(path: path, staged: tab.selectedFileStaged))
    }

    var body: some View {
        HSplitView {
            // Left: Staged & Unstaged lists + Commit Composer
            VStack(spacing: 0) {
                ScrollViewReader { proxy in
                    ScrollView {
                        // Lazy, and flat down to the file rows, so thousands of changed files
                        // only cost the ones on screen.
                        LazyVStack(alignment: .leading, spacing: 2) {
                            WorkingFileSection(
                                title: "STAGED CHANGES",
                                files: tab.stagedFiles,
                                staged: true,
                                collapsedFolderPaths: $collapsedStagedFolders,
                                actionTitle: "Unstage All",
                                emptyMessage: "No staged changes",
                                onAction: { tab.unstageAll() },
                                onToggleFolder: { tab.unstagePath($0) }
                            ) { file, name, depth in
                                WorkingFileRow(
                                    file: file,
                                    name: name,
                                    depth: depth,
                                    isSelected: tab.selectedFilePath == file.path && tab.selectedFileStaged,
                                    isStaged: true,
                                    onSelect: { select(file) },
                                    onToggleStaged: { tab.unstagePath(file.path) }
                                )
                            }

                            Divider()
                                .padding(.vertical, 8)

                            WorkingFileSection(
                                title: "UNSTAGED CHANGES",
                                files: tab.unstagedFiles,
                                staged: false,
                                collapsedFolderPaths: $collapsedUnstagedFolders,
                                actionTitle: "Stage All",
                                emptyMessage: "Working tree clean",
                                onAction: { tab.stageAll() },
                                onToggleFolder: { tab.stagePath($0) }
                            ) { file, name, depth in
                                WorkingFileRow(
                                    file: file,
                                    name: name,
                                    depth: depth,
                                    isSelected: tab.selectedFilePath == file.path && !tab.selectedFileStaged,
                                    isStaged: false,
                                    onSelect: { select(file) },
                                    onToggleStaged: { tab.stagePath(file.path) }
                                )
                                .contextMenu {
                                    Button("Stage File") { tab.stagePath(file.path) }
                                    if file.status == "?" {
                                        Divider()
                                        Button("Add to .gitignore") {
                                            tab.ignorePath(file.path, localOnly: false)
                                        }
                                        Button("Add to .git/info/exclude (local only)") {
                                            tab.ignorePath(file.path, localOnly: true)
                                        }
                                        Divider()
                                    }
                                    Button("Discard Changes…", role: .destructive) {
                                        tab.pendingConfirmation = .discardFile(path: file.path)
                                    }
                                }
                            }
                        }
                        .padding(.vertical, 10)
                    }
                    .focusable()
                    .focused($fileListFocused)
                    .focusEffectDisabled()
                    .arrowKeySelection {
                        tab.moveWorkingFileSelection(
                            by: $0,
                            collapsedStagedFolders: collapsedStagedFolders,
                            collapsedUnstagedFolders: collapsedUnstagedFolders
                        )
                    }
                    .onChange(of: tab.selectedFilePath) { scrollToSelection(proxy) }
                    .onChange(of: tab.selectedFileStaged) { scrollToSelection(proxy) }
                }

                Divider()

                // Commit Composer
                VStack(alignment: .leading, spacing: 8) {
                    CommitMessageFields(
                        tab: tab, draft: tab.commitDraft, hasStagedChanges: !tab.stagedFiles.isEmpty)

                    // Wide: everything on one row. Narrow: options on top, actions below, so
                    // labels never wrap and the Commit button keeps its size.
                    ViewThatFits(in: .horizontal) {
                        HStack {
                            skipHooksToggle
                            amendToggle
                            Spacer()
                            stashButton(fillWidth: false)
                            commitControl(fillWidth: false)
                        }
                        // Two equal columns, so each row's items line up with the one above.
                        VStack(spacing: 8) {
                            HStack(spacing: 8) {
                                skipHooksToggle.frame(maxWidth: .infinity, alignment: .leading)
                                amendToggle.frame(maxWidth: .infinity, alignment: .leading)
                            }
                            HStack(spacing: 8) {
                                stashButton(fillWidth: true)
                                commitControl(fillWidth: true)
                            }
                        }
                    }
                }
                .padding(10)
                .background(Color(nsColor: .controlBackgroundColor).opacity(0.5))
            }
            .frame(minWidth: 260, idealWidth: 310, maxWidth: 420)

            // Right: Diff Viewer
            VStack(spacing: 0) {
                if let filePath = tab.selectedFilePath, let reviewID = activeBranchReviewID {
                    HStack(spacing: 8) {
                        Spacer()
                        Button {
                            isCommentPopoverPresented = true
                        } label: {
                            Label("Add Review Comment", systemImage: "text.bubble")
                                .font(.system(size: 11))
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                        .popover(isPresented: $isCommentPopoverPresented, arrowEdge: .bottom) {
                            VStack(alignment: .leading, spacing: 8) {
                                Text("Working-tree comment on \(filePath)")
                                    .font(.system(size: 12, weight: .semibold))
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                                HStack(spacing: 6) {
                                    Text("Line (optional):")
                                        .font(.system(size: 11))
                                        .foregroundStyle(.secondary)
                                    TextField("0", text: $workingCommentLine)
                                        .textFieldStyle(.roundedBorder)
                                        .font(.system(size: 11, design: .monospaced))
                                        .frame(width: 64)
                                }
                                TextEditor(text: $workingCommentBody)
                                    .font(.system(size: 12))
                                    .frame(width: 300, height: 80)
                                    .overlay(
                                        RoundedRectangle(cornerRadius: 4)
                                            .stroke(Color(nsColor: .separatorColor), lineWidth: 1)
                                    )
                                if let err = workingCommentError {
                                    Text(err)
                                        .font(.system(size: 11))
                                        .foregroundStyle(.red)
                                }
                                HStack {
                                    Spacer()
                                    Button("Cancel") {
                                        workingCommentError = nil
                                        isCommentPopoverPresented = false
                                    }
                                    Button("Save Comment") {
                                        let body = workingCommentBody.trimmingCharacters(in: .whitespacesAndNewlines)
                                        guard !body.isEmpty else { return }
                                        let lineText = workingCommentLine.trimmingCharacters(in: .whitespaces)
                                        let line: UInt32
                                        if lineText.isEmpty {
                                            line = 0
                                        } else if let parsed = UInt32(lineText) {
                                            line = parsed
                                        } else {
                                            workingCommentError = "Line must be a positive number (or blank for whole file)."
                                            return
                                        }
                                        workingCommentError = nil
                                        Task {
                                            let saved = await reviews.addWorkingTreeComment(
                                                reviewID: reviewID,
                                                path: filePath,
                                                lineStart: line,
                                                lineEnd: line,
                                                body: body
                                            )
                                            if saved {
                                                workingCommentLine = ""
                                                workingCommentBody = ""
                                                workingCommentError = nil
                                                isCommentPopoverPresented = false
                                            } else {
                                                workingCommentError = reviews.failure ?? "Could not save comment."
                                            }
                                        }
                                    }
                                    .disabled(workingCommentBody.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                                }
                            }
                            .padding(12)
                        }
                        .accessibilityIdentifier("working-tree-add-comment")
                    }
                    .padding(.horizontal, 10)
                    .padding(.vertical, 5)
                    .background(Color(nsColor: .controlBackgroundColor))
                    Divider()
                }
                DiffPaneContainer(
                    filePath: tab.selectedFilePath,
                    badgeText: tab.selectedFilePath == nil ? nil : (tab.selectedFileStaged ? "Staged" : "Unstaged"),
                    badgeColor: tab.selectedFileStaged ? .green : .orange,
                    diffRows: tab.diffRows,
                    diffRevision: tab.diffRevision,
                    emptyMessage: tab.totalChangesCount == 0
                        ? "Working tree is clean"
                        : "Select a changed file to inspect its diff",
                    canPreviewMarkdown: RepoTab.isMarkdownPath(tab.selectedFilePath),
                    isMarkdownPreview: tab.isMarkdownPreview,
                    markdownPreviewState: tab.markdownPreviewState,
                    repoRootPath: tab.activeCheckoutPath,
                    previewSession: tab.session,
                    previewStaged: tab.selectedFileStaged,
                    onToggleMarkdownPreview: { tab.toggleMarkdownPreview() }
                )
            }
        }
        .onChange(of: tab.activeCheckoutPath) {
            collapsedStagedFolders = []
            collapsedUnstagedFolders = []
        }
    }
}

/// The summary and description fields. They watch the draft, so typing redraws only them.
private struct CommitMessageFields: View {
    let tab: RepoTab
    @ObservedObject var draft: CommitDraft
    let hasStagedChanges: Bool
    @State private var isExpandingDescription = false

    /// Writes go through the tab, which tracks whether there is a summary to commit.
    private var summary: Binding<String> {
        Binding(get: { draft.summary }, set: { tab.commitSummary = $0 })
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                TextField("Commit summary…", text: summary)
                    .textFieldStyle(.plain)
                    .lineLimit(1)
                    .onChange(of: draft.summary) { _, newValue in
                        // Pasted text can carry line breaks; a summary is one line.
                        if newValue.contains(where: \.isNewline) {
                            tab.commitSummary = newValue.joinedOntoOneLine
                        }
                    }
                    .font(.system(size: 12))
                    .padding(.horizontal, 9)
                    .padding(.vertical, 6)
                    .inputFieldBox()
                    .accessibilityIdentifier("commit-summary")
                GenerateCommitMessageControls(tab: tab, draft: draft, hasStagedChanges: hasStagedChanges)
            }

            ZStack(alignment: .topLeading) {
                CommitBodyTextEditor(text: $draft.body)
                    .padding(4)
                if draft.body.isEmpty {
                    Text("Extended description (optional)…")
                        .font(.system(size: 12))
                        .foregroundStyle(.tertiary)
                        .padding(.horizontal, 9)
                        .padding(.vertical, 8)
                        .allowsHitTesting(false)
                }
            }
            .frame(height: 96)
            .overlay(alignment: .topTrailing) {
                Button {
                    isExpandingDescription = true
                } label: {
                    Image(systemName: "arrow.up.left.and.arrow.down.right")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(.secondary)
                        .padding(5)
                }
                .buttonStyle(.plain)
                .help("Expand description")
                .accessibilityIdentifier("expand-description")
                .padding(3)
            }
            .sheet(isPresented: $isExpandingDescription) {
                ExpandedDescriptionSheet(text: $draft.body)
            }
            .inputFieldBox()
        }
    }
}

/// The Generate button and its style menu. Shown disabled, saying why, when a message can't
/// be written.
private struct GenerateCommitMessageControls: View {
    let tab: RepoTab
    @ObservedObject var draft: CommitDraft
    let hasStagedChanges: Bool
    @ObservedObject private var model = AgentModel.shared
    @ObservedObject private var generation: CommitMessageGeneration
    @State private var confirmReplace = false
    @State private var pendingPreset: String?

    init(tab: RepoTab, draft: CommitDraft, hasStagedChanges: Bool) {
        self.tab = tab
        self.draft = draft
        self.hasStagedChanges = hasStagedChanges
        _generation = ObservedObject(wrappedValue: tab.commitMessageGeneration)
    }

    private var adapter: AgentAdapter {
        AgentSettings.adapter(forKey: model.settings.commitMessageAdapter)
    }

    private var unavailableReason: String? {
        GenerateAvailability.unavailableReason(
            enabled: model.isEnabled, hasStagedChanges: hasStagedChanges,
            probe: model.probe(for: adapter), agent: agentDisplayName(adapter: adapter))
    }

    var body: some View {
        HStack(spacing: 2) {
            // A draft already being made keeps its Cancel button even if AI features are turned off.
            if generation.isActive {
                ProgressView().controlSize(.small)
                Button("Cancel") { tab.cancelCommitMessageGeneration() }
                    .buttonStyle(.link)
                    .font(.caption)
                    .accessibilityIdentifier("cancel-commit-message")
            } else {
                Button {
                    start(preset: nil)
                } label: {
                    Image(systemName: "sparkles")
                }
                .buttonStyle(.plain)
                .disabled(unavailableReason != nil)
                .accessibilityLabel("Generate commit message")
                .accessibilityIdentifier("generate-commit-message")

                Menu {
                    ForEach(commitMessagePresets(), id: \.id) { preset in
                        Button(preset.title) { start(preset: preset.id) }
                    }
                    if !model.settings.customPrompt.trimmed.isEmpty {
                        Button("Custom prompt") { start(preset: AgentSettings.customPresetID) }
                    }
                } label: {
                    Image(systemName: "chevron.down")
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
                .disabled(unavailableReason != nil)
                .accessibilityLabel("Commit message style")
                .accessibilityIdentifier("commit-message-preset")
            }
        }
        // On the row, since a disabled control shows no tooltip of its own.
        .contentShape(Rectangle())
        .help(unavailableReason ?? "Write a commit message from the staged changes")
        // So the button can say that the agent is missing or signed out before it is pressed.
        // Only with AI features on: checking runs the program.
        .task(id: "\(model.isEnabled) \(model.settings.commitMessageAdapter)") {
            if model.isEnabled { _ = await model.ensureProbe(for: adapter) }
        }
        .confirmationDialog(
            "Replace the message you have typed?", isPresented: $confirmReplace
        ) {
            Button("Replace", role: .destructive) { tab.generateCommitMessage(presetID: pendingPreset) }
            Button("Cancel", role: .cancel) {}
        }
    }

    private func start(preset: String?) {
        if draft.summary.trimmed.isEmpty && draft.body.trimmed.isEmpty {
            tab.generateCommitMessage(presetID: preset)
        } else {
            pendingPreset = preset
            confirmReplace = true
        }
    }
}

private extension FileChange {
    /// A partly staged file is in both lists, so a row is identified by its list and path.
    static func listRowID(path: String, staged: Bool) -> String {
        "\(staged ? "staged" : "unstaged"):\(path)"
    }
}

private struct WorkingFileSection<RowContent: View>: View {
    let title: String
    let files: [FileChange]
    let staged: Bool
    @Binding var collapsedFolderPaths: Set<String>
    let actionTitle: String
    let emptyMessage: String
    let onAction: () -> Void
    /// Stages or unstages everything in the folder at the path.
    let onToggleFolder: (String) -> Void
    /// Draws a file, given its name within its folder and its depth in the tree.
    @ViewBuilder let row: (FileChange, String, Int) -> RowContent

    /// A header and rows for the enclosing lazy stack, not a stack of its own: that would
    /// build every row at once.
    var body: some View {
        Group {
            HStack {
                Text("\(title) (\(files.count))")
                    .sectionTitleStyle()
                Spacer()
                if !files.isEmpty {
                    Button(actionTitle, action: onAction)
                        .buttonStyle(.link)
                        .font(.caption)
                        // A link-style button isn't reported as a button, so tests find it by id.
                        .accessibilityIdentifier(actionTitle.lowercased().replacingOccurrences(of: " ", with: "-"))
                }
            }
            .padding(.horizontal, 10)

            if files.isEmpty {
                Text(emptyMessage)
                    .font(.caption)
                    .foregroundStyle(.tertiary)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 4)
            } else {
                // The row's id is what the list scrolls to, including rows not built yet.
                FileTreeRows(
                    changes: files,
                    collapsedFolderPaths: $collapsedFolderPaths,
                    idPrefix: FileChange.listRowID(path: "", staged: staged),
                    folderControl: { path in
                        StagingCheckbox(isStaged: staged, subject: "folder", path: path) {
                            onToggleFolder(path)
                        }
                        .accessibilityIdentifier("\(staged ? "staged" : "unstaged")-folder:\(path)")
                    },
                    fileRow: row
                )
            }
        }
    }
}

private struct WorkingFileRow: View {
    let file: FileChange
    let name: String
    let depth: Int
    let isSelected: Bool
    let isStaged: Bool
    let onSelect: () -> Void
    let onToggleStaged: () -> Void

    var body: some View {
        FileTreeFileLabel(change: file, name: name, depth: depth, isSelected: isSelected) {
            StagingCheckbox(isStaged: isStaged, subject: "file", path: file.path, onToggle: onToggleStaged)
        }
        .help(file.path)
        // One accessibility element per row, so UI tests can tell the file list apart from the
        // diff header, which shows the same path.
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("\(isStaged ? "staged" : "unstaged")-file:\(file.path)")
        .onTapGesture(perform: onSelect)
    }
}

/// Checked means staged; clicking stages or unstages what's at the path.
private struct StagingCheckbox: View {
    let isStaged: Bool
    /// "file" or "folder", for the tooltip.
    let subject: String
    let path: String
    let onToggle: () -> Void

    var body: some View {
        Toggle(isOn: Binding(get: { isStaged }, set: { _ in onToggle() })) {
            EmptyView()
        }
        .toggleStyle(.checkbox)
        .labelsHidden()
        .help(isStaged ? "Unstage \(subject)" : "Stage \(subject)")
        .accessibilityLabel(isStaged ? "Unstage \(path)" : "Stage \(path)")
    }
}

struct StatusBadge: View {
    let status: String

    private var color: Color {
        switch status {
        case "A", "?": return .green
        case "D": return .red
        case "R": return .purple
        default: return .orange
        }
    }

    /// What the letter stands for, for VoiceOver and the tooltip.
    var statusName: String {
        switch status {
        case "A": return "Added"
        case "?": return "Untracked"
        case "D": return "Deleted"
        case "R": return "Renamed"
        case "C": return "Copied"
        case "M": return "Modified"
        case "U": return "Conflicted"
        case "T": return "Type changed"
        default: return "Changed"
        }
    }

    var body: some View {
        Text(status)
            .font(.system(size: 10, weight: .bold, design: .monospaced))
            .foregroundStyle(color)
            .frame(width: 14, height: 14)
            .background(color.opacity(0.15))
            .cornerRadius(3)
            .help(statusName)
            .accessibilityLabel(statusName)
    }
}

struct DiffPaneContainer: View {
    let filePath: String?
    let badgeText: String?
    let badgeColor: Color
    let diffRows: [DiffRow]
    var diffRevision: UUID? = nil
    let emptyMessage: String
    var canPreviewMarkdown: Bool = false
    var isMarkdownPreview: Bool = false
    var markdownPreviewState: RepoTab.MarkdownPreviewState = .idle
    var repoRootPath: String? = nil
    var previewSession: RepoSession? = nil
    var previewCommitOid: String? = nil
    var previewBaseOid: String? = nil
    var previewStaged: Bool = false
    var onToggleMarkdownPreview: (() -> Void)? = nil
    /// Cards between the diff's lines.
    var cards: [DiffCard] = []
    var cardView: ((String) -> AnyView)? = nil
    var jump: DiffJump? = nil

    var body: some View {
        VStack(spacing: 0) {
            DiffHeaderBar(
                filePath: filePath,
                badgeText: badgeText,
                badgeColor: badgeColor,
                // A multi-file diff heads each file with the same icon.
                showsIcon: !diffRows.contains { $0.kind == "header" },
                canPreviewMarkdown: canPreviewMarkdown,
                isMarkdownPreview: isMarkdownPreview,
                onToggleMarkdownPreview: onToggleMarkdownPreview
            )
            Divider()
            if canPreviewMarkdown && isMarkdownPreview {
                switch markdownPreviewState {
                case .loaded(let html):
                    MarkdownPreviewView(
                        html: html,
                        repoRootPath: repoRootPath,
                        filePath: filePath,
                        session: previewSession,
                        commitOid: previewCommitOid,
                        compareBaseOid: previewBaseOid,
                        staged: previewStaged
                    )
                    .background(Color(nsColor: .textBackgroundColor))
                case .idle, .loading:
                    ProgressView()
                        .controlSize(.small)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                        .background(Color(nsColor: .textBackgroundColor))
                case .deleted:
                    EmptyDiffView(message: "File was deleted")
                case .unavailable(let reason):
                    EmptyDiffView(message: reason)
                }
            } else if diffRows.isEmpty {
                EmptyDiffView(message: emptyMessage)
            } else {
                DiffTableView(
                    rows: diffRows, revision: diffRevision, cards: cards, cardView: cardView, jump: jump)
            }
        }
    }
}

private struct DiffHeaderBar: View {
    let filePath: String?
    let badgeText: String?
    let badgeColor: Color
    let showsIcon: Bool
    let canPreviewMarkdown: Bool
    let isMarkdownPreview: Bool
    let onToggleMarkdownPreview: (() -> Void)?

    var body: some View {
        HStack(spacing: 8) {
            if showsIcon {
                Image(systemName: "doc.text")
                    .foregroundStyle(.secondary)
                    .font(.caption)
            }
            Text(filePath ?? "No file selected")
                .font(.system(size: 12, weight: .medium, design: .monospaced))
                .lineLimit(1)
                .truncationMode(.head)
                .accessibilityIdentifier("diff-path")
            if canPreviewMarkdown, let onToggleMarkdownPreview {
                Button(action: onToggleMarkdownPreview) {
                    HStack(spacing: 4) {
                        Image(systemName: isMarkdownPreview ? "eye.fill" : "eye")
                            .font(.system(size: 11, weight: .medium))
                        Text("Preview")
                            .font(.system(size: 11, weight: isMarkdownPreview ? .semibold : .medium))
                    }
                    .foregroundStyle(isMarkdownPreview ? Color.accentColor : Color.secondary)
                    .padding(.horizontal, 7)
                    .padding(.vertical, 3)
                    .background(
                        RoundedRectangle(cornerRadius: 5)
                            .fill(isMarkdownPreview ? Color.accentColor.opacity(0.14) : Color.primary.opacity(0.06))
                    )
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .fixedSize()
                .help(isMarkdownPreview ? "Show diff" : "Preview Markdown")
                .accessibilityValue(isMarkdownPreview ? "On" : "Off")
                .accessibilityIdentifier("markdown-preview-toggle")
            }
            Spacer()
            if let badgeText {
                Text(badgeText)
                    .font(.caption2.weight(.medium))
                    .foregroundStyle(badgeColor)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(badgeColor.opacity(0.15))
                    .clipShape(Capsule())
            }
        }
        .paneHeaderBar()
    }
}

struct EmptyDiffView: View {
    let message: String

    var body: some View {
        VStack(spacing: 8) {
            Image(systemName: "doc.text.magnifyingglass")
                .font(.system(size: 26))
                .foregroundStyle(.tertiary)
            Text(message)
                .font(.callout)
                .foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color(nsColor: .textBackgroundColor))
    }
}

private struct CommitBodyTextEditor: NSViewRepresentable {
    @Binding var text: String

    func makeCoordinator() -> Coordinator {
        Coordinator(text: $text)
    }

    func makeNSView(context: Context) -> NSScrollView {
        let scrollView = NSScrollView()
        scrollView.hasVerticalScroller = false
        scrollView.hasHorizontalScroller = false
        scrollView.drawsBackground = false

        let textView = LineJoiningTextView()
        textView.delegate = context.coordinator
        textView.font = .systemFont(ofSize: 12)
        textView.drawsBackground = false
        textView.isRichText = false
        // Off by default for a text view made in code, which left ⌘Z doing nothing here.
        textView.allowsUndo = true
        textView.setAccessibilityIdentifier("commit-description")
        textView.isVerticallyResizable = true
        textView.isHorizontallyResizable = false
        textView.autoresizingMask = [.width]
        textView.textContainer?.widthTracksTextView = true
        textView.string = text

        scrollView.documentView = textView
        return scrollView
    }

    func updateNSView(_ scrollView: NSScrollView, context: Context) {
        guard let textView = scrollView.documentView as? NSTextView else { return }
        if textView.string != text {
            textView.string = text
            // A replacement from outside (cleared after a commit, filled for amend) isn't an
            // edit to undo, and the typing recorded before it no longer matches the text.
            textView.undoManager?.removeAllActions()
        }
    }

    final class Coordinator: NSObject, NSTextViewDelegate {
        @Binding var text: String

        init(text: Binding<String>) {
            _text = text
        }

        func textDidChange(_ notification: Notification) {
            guard let textView = notification.object as? NSTextView else { return }
            text = textView.string
        }
    }
}

/// The description's text view. Pasted text goes in on one line, as in the summary; Return
/// still starts a new line, for descriptions of several paragraphs.
private final class LineJoiningTextView: NSTextView {
    override func paste(_ sender: Any?) {
        if !pasteJoined() { super.paste(sender) }
    }

    override func pasteAsPlainText(_ sender: Any?) {
        if !pasteJoined() { super.pasteAsPlainText(sender) }
    }

    /// Inserts the pasteboard's text on one line, through the usual editing path so it can be
    /// undone. False when there is no text to paste, so the caller falls back.
    private func pasteJoined() -> Bool {
        guard let pasted = NSPasteboard.general.string(forType: .string) else { return false }
        insertText(pasted.joinedOntoOneLine, replacementRange: selectedRange())
        return true
    }
}
