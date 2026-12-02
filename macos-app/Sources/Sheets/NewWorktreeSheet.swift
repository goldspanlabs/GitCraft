import AppKit
import SwiftUI

struct NewWorktreeSheet: View {
    enum Mode: String, Hashable {
        case newBranch
        case existingBranch
        case detached
    }

    struct BranchChoice: Hashable, Identifiable {
        let ref: String
        let isRemote: Bool
        var id: String { "\(isRemote ? "remote" : "local"):\(ref)" }
    }

    @ObservedObject var tab: RepoTab
    let source: RepoTab.WorktreeSource
    @Environment(\.dismiss) private var dismiss

    @State private var mode: Mode = .newBranch
    @State private var selectedExistingChoice: BranchChoice?
    @State private var selectedBaseRef = ""
    @State private var branchName = ""
    @State private var folderPath = ""
    @State private var hasEditedPath = false
    @AppStorage("createWorktreeSwitch") private var switchAfterCreate = true
    @FocusState private var isBranchNameFocused: Bool

    /// Suggests a sibling directory next to `repoPath` named `<repo>-<suffix>`, replacing
    /// path separators and whitespace in `suffix` with `-`.
    static func suggestedPath(repoPath: String, suffix: String) -> String {
        let repoURL = URL(fileURLWithPath: repoPath)
        let parent = repoURL.deletingLastPathComponent()
        let repoName = repoURL.lastPathComponent
        let folderName = suggestedFolderName(repoName: repoName, suffix: suffix)
        return parent.appendingPathComponent(folderName).path
    }

    private static func suggestedFolderName(repoName: String, suffix: String) -> String {
        let cleaned = suffix
            .trimmed
            .components(separatedBy: CharacterSet(charactersIn: "/\\ \t\n"))
            .filter { !$0.isEmpty }
            .joined(separator: "-")
        return cleaned.isEmpty ? "\(repoName)-workspace" : "\(repoName)-\(cleaned)"
    }

    /// Strips the remote name prefix from a remote tracking ref such as `origin/feature/x` -> `feature/x`.
    /// Matches configured `remoteNames` (longest first) before falling back to the first `/`.
    static func localBranchName(forRemoteRef remoteRef: String, remoteNames: [String] = []) -> String {
        for remote in remoteNames.sorted(by: { $0.count > $1.count }) {
            let prefix = "\(remote)/"
            if remoteRef.hasPrefix(prefix) {
                let suffix = String(remoteRef.dropFirst(prefix.count))
                if !suffix.isEmpty { return suffix }
            }
        }
        guard let slash = remoteRef.firstIndex(of: "/") else { return remoteRef }
        let suffix = String(remoteRef[remoteRef.index(after: slash)...])
        return suffix.isEmpty ? remoteRef : suffix
    }

    private var availableLocalBranches: [BranchChoice] {
        let checkedOut = Set(tab.worktrees.compactMap(\.branch))
        return tab.branches
            .filter { !$0.isRemote && !checkedOut.contains($0.name) }
            .map { BranchChoice(ref: $0.name, isRemote: false) }
    }

    private var availableRemoteBranches: [BranchChoice] {
        tab.branches
            .filter { $0.isRemote && !$0.name.hasSuffix("/HEAD") }
            .map { BranchChoice(ref: $0.name, isRemote: true) }
    }

    private var allExistingChoices: [BranchChoice] {
        availableLocalBranches + availableRemoteBranches
    }

    private var remoteNames: [String] {
        tab.remotes.map(\.name)
    }

    private var baseRefChoices: [String] {
        guard tab.headCommitOid != nil else { return [] }
        var refs: [String] = []
        let localNames = Set(tab.branches.filter { !$0.isRemote }.map(\.name))
        if localNames.contains(tab.currentBranch) {
            refs.append(tab.currentBranch)
        } else {
            refs.append("HEAD")
        }
        for branch in tab.branches where !branch.isRemote && !refs.contains(branch.name) {
            refs.append(branch.name)
        }
        for branch in tab.branches where branch.isRemote && !branch.name.hasSuffix("/HEAD") && !refs.contains(branch.name) {
            refs.append(branch.name)
        }
        return refs
    }

    /// True when the chosen remote branch has a local branch of the same name, so we will check
    /// out the exact remote ref detached rather than silently substituting a potentially stale local branch.
    private var existingRemoteWillDetach: String? {
        guard mode == .existingBranch, let choice = selectedExistingChoice, choice.isRemote else {
            return nil
        }
        let localName = Self.localBranchName(forRemoteRef: choice.ref, remoteNames: remoteNames)
        let localExists = tab.branches.contains { !$0.isRemote && $0.name == localName }
        return localExists ? localName : nil
    }

    private var canUseExistingBranchMode: Bool {
        switch source {
        case .head:
            return !allExistingChoices.isEmpty
        case let .localBranch(_, isCheckedOut):
            return !isCheckedOut
        case .remoteBranch:
            return true
        case .commit:
            return false
        }
    }

    /// Opened from a local branch that no worktree has checked out: there's nothing to choose,
    /// the branch is simply checked out in a new folder.
    private var isPlainBranchCheckout: Bool {
        if case .localBranch(_, false) = source { return true }
        return false
    }

    private var startPoint: String? {
        switch source {
        case .head:
            let trimmed = selectedBaseRef.trimmed
            return trimmed.isEmpty ? nil : trimmed
        case let .localBranch(name, _), let .remoteBranch(name):
            return name
        case let .commit(oid):
            return oid
        }
    }

    private var startPointDisplay: String {
        if let start = startPoint {
            if start.count == 40, start.allSatisfy(\.isHexDigit) {
                return start.shortOid
            }
            return start
        }
        return tab.currentBranchLabel
    }

    private var activeSuffix: String {
        switch mode {
        case .existingBranch:
            guard let choice = selectedExistingChoice else { return startPointDisplay }
            return choice.isRemote
                ? Self.localBranchName(forRemoteRef: choice.ref, remoteNames: remoteNames)
                : choice.ref
        case .newBranch:
            return branchName.trimmed.isEmpty ? startPointDisplay : branchName
        case .detached:
            return startPointDisplay
        }
    }

    private var confirmDisabled: Bool {
        if tab.headCommitOid == nil || folderPath.trimmed.isEmpty {
            return true
        }
        switch mode {
        case .existingBranch:
            return selectedExistingChoice == nil
        case .newBranch:
            return branchName.trimmed.isEmpty
        case .detached:
            return false
        }
    }

    var body: some View {
        ActionSheetLayout(
            title: "New Workspace",
            subtitle: isPlainBranchCheckout
                ? "Check out this branch in an isolated workspace directory."
                : "Create a new branch or check out an existing local or remote branch in its own workspace.",
            confirmLabel: switchAfterCreate ? "Create and Switch" : "Create",
            confirmDisabled: confirmDisabled,
            onCancel: { dismiss() },
            onConfirm: createWorktreeNow
        ) {
            Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: 10, verticalSpacing: 10) {
                if !isPlainBranchCheckout {
                    GridRow {
                        Text("Mode:")
                            .font(.system(size: 13))
                            .lineLimit(1)
                            .fixedSize(horizontal: true, vertical: false)
                            .gridColumnAlignment(.trailing)

                        Picker("", selection: $mode) {
                            Text("New Branch").tag(Mode.newBranch)
                            if canUseExistingBranchMode {
                                Text("Existing Branch").tag(Mode.existingBranch)
                            }
                            if case .commit = source {
                                Text("Detached HEAD").tag(Mode.detached)
                            }
                        }
                        .pickerStyle(.segmented)
                        .labelsHidden()
                        .frame(width: 440)
                    }
                }

                if mode != .existingBranch {
                    GridRow {
                        Text("Base:")
                            .font(.system(size: 13))
                            .lineLimit(1)
                            .fixedSize(horizontal: true, vertical: false)

                        if case let .commit(oid) = source {
                            CommitPreviewRow(
                                oid: oid,
                                commit: tab.commits.first { $0.oidHex == oid }
                            )
                        } else if case .head = source, !baseRefChoices.isEmpty {
                            Picker("", selection: $selectedBaseRef) {
                                ForEach(baseRefChoices, id: \.self) { ref in
                                    Text(ref).tag(ref)
                                }
                            }
                            .labelsHidden()
                            .frame(width: 440)
                        } else {
                            HStack(spacing: 5) {
                                PhosphorIcon(glyph: .branch)
                                    .foregroundStyle(.secondary)
                                MiddleTruncatedText(startPointDisplay)
                                    .font(.system(size: 13))
                            }
                        }
                    }
                }

                if mode == .existingBranch {
                    GridRow {
                        Text("Branch:")
                            .font(.system(size: 13))
                            .lineLimit(1)
                            .fixedSize(horizontal: true, vertical: false)

                        if case let .localBranch(name, false) = source {
                            HStack(spacing: 5) {
                                PhosphorIcon(glyph: .branch)
                                    .foregroundStyle(.secondary)
                                MiddleTruncatedText(name)
                                    .font(.system(size: 13))
                            }
                        } else {
                            VStack(alignment: .leading, spacing: 4) {
                                Picker("", selection: $selectedExistingChoice) {
                                    if !availableLocalBranches.isEmpty {
                                        Section("Local Branches") {
                                            ForEach(availableLocalBranches) { choice in
                                                Text(choice.ref).tag(Optional(choice))
                                            }
                                        }
                                    }
                                    if !availableRemoteBranches.isEmpty {
                                        Section("Remote Branches") {
                                            ForEach(availableRemoteBranches) { choice in
                                                Text(choice.ref).tag(Optional(choice))
                                            }
                                        }
                                    }
                                }
                                .labelsHidden()
                                .frame(width: 440)
                                .accessibilityIdentifier("new-workspace-existing-branch")

                                if let localCollision = existingRemoteWillDetach, let choice = selectedExistingChoice {
                                    Text("Local branch \"\(localCollision)\" already exists — this workspace will check out \"\(choice.ref)\" detached so your local branch is untouched.")
                                        .font(.system(size: 11))
                                        .foregroundStyle(.secondary)
                                        .frame(width: 440, alignment: .leading)
                                }
                            }
                        }
                    }
                } else if mode == .newBranch {
                    GridRow {
                        Text("Branch name:")
                            .font(.system(size: 13))
                            .lineLimit(1)
                            .fixedSize(horizontal: true, vertical: false)

                        HStack(spacing: 6) {
                            PhosphorIcon(glyph: .branch)
                                .foregroundStyle(.secondary)
                            TextField("Enter Branch Name", text: $branchName)
                                .textFieldStyle(.plain)
                                .font(.system(size: 13))
                                .focused($isBranchNameFocused)
                                .accessibilityIdentifier("new-worktree-branch")
                                .onChange(of: branchName) { _, newValue in
                                    if let replacement = BranchSpaceReplacement.current.replacement,
                                       newValue.contains(" ")
                                    {
                                        branchName = newValue.replacingOccurrences(of: " ", with: replacement)
                                    }
                                    syncSuggestedPathIfNeeded()
                                }
                        }
                        .padding(.horizontal, 8)
                        .padding(.vertical, 4)
                        .frame(width: 440)
                        .background(
                            RoundedRectangle(cornerRadius: 6)
                                .fill(Color(nsColor: .textBackgroundColor))
                        )
                        .overlay(
                            RoundedRectangle(cornerRadius: 6)
                                .stroke(
                                    isBranchNameFocused
                                        ? Color.accentColor.opacity(0.65)
                                        : Color(nsColor: .separatorColor),
                                    lineWidth: isBranchNameFocused ? 2.5 : 1
                                )
                        )
                    }
                }

                GridRow {
                    Text("Folder:")
                        .font(.system(size: 13))
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                        .gridColumnAlignment(.trailing)

                    VStack(alignment: .leading, spacing: 8) {
                        HStack(spacing: 6) {
                            TextField(
                                "Path for new workspace",
                                text: Binding(
                                    get: { folderPath },
                                    set: { newValue in
                                        folderPath = newValue
                                        hasEditedPath = true
                                    }
                                )
                            )
                            .textFieldStyle(.roundedBorder)
                            .font(.system(size: 12, design: .monospaced))
                            .frame(width: 364)
                            .accessibilityIdentifier("new-worktree-folder")

                            Button("Choose…", action: chooseFolder)
                                .controlSize(.regular)
                        }

                        Toggle("Switch to workspace after creating", isOn: $switchAfterCreate)
                            .font(.system(size: 13))
                    }
                }
            }
            .padding(.top, 2)
        }
        .onAppear {
            configureDefaults()
        }
        .onChange(of: mode) { _, _ in
            syncSuggestedPathIfNeeded()
            if mode == .newBranch {
                isBranchNameFocused = true
            }
        }
        .onChange(of: selectedExistingChoice) { _, _ in
            syncSuggestedPathIfNeeded()
        }
        .onChange(of: selectedBaseRef) { _, _ in
            syncSuggestedPathIfNeeded()
        }
    }

    private func configureDefaults() {
        selectedBaseRef = baseRefChoices.first ?? ""
        switch source {
        case .head:
            mode = .newBranch
            selectedExistingChoice = allExistingChoices.first
        case let .localBranch(name, isCheckedOut):
            mode = isCheckedOut ? .newBranch : .existingBranch
            selectedExistingChoice = BranchChoice(ref: name, isRemote: false)
        case let .remoteBranch(name):
            mode = .existingBranch
            selectedExistingChoice = BranchChoice(ref: name, isRemote: true)
            let candidate = Self.localBranchName(forRemoteRef: name, remoteNames: remoteNames)
            let localExists = tab.branches.contains { !$0.isRemote && $0.name == candidate }
            if !candidate.isEmpty && !localExists {
                branchName = candidate
            }
        case .commit:
            mode = .detached
        }
        folderPath = Self.suggestedPath(repoPath: tab.repoPath, suffix: activeSuffix)
        hasEditedPath = false
        if mode == .newBranch {
            isBranchNameFocused = true
        }
    }

    private func syncSuggestedPathIfNeeded() {
        guard !hasEditedPath else { return }
        folderPath = Self.suggestedPath(repoPath: tab.repoPath, suffix: activeSuffix)
    }

    private func chooseFolder() {
        let currentParent = URL(fileURLWithPath: folderPath).deletingLastPathComponent()
        let start = FileManager.default.fileExists(atPath: currentParent.path)
            ? currentParent
            : URL(fileURLWithPath: tab.repoPath).deletingLastPathComponent()
        guard let chosen = pickFolder(startingIn: start) else { return }
        let contents = (try? FileManager.default.contentsOfDirectory(atPath: chosen.path)) ?? []
        if contents.isEmpty {
            folderPath = chosen.path
        } else {
            let repoName = tab.repoPath.folderName
            let name = Self.suggestedFolderName(repoName: repoName, suffix: activeSuffix)
            folderPath = chosen.appendingPathComponent(name).path
        }
        hasEditedPath = true
    }

    private func createWorktreeNow() {
        switch mode {
        case .existingBranch:
            guard let choice = selectedExistingChoice else { return }
            if choice.isRemote {
                let localName = Self.localBranchName(forRemoteRef: choice.ref, remoteNames: remoteNames)
                let localExists = tab.branches.contains { !$0.isRemote && $0.name == localName }
                if !localExists {
                    tab.addWorktree(
                        path: folderPath,
                        branchName: localName,
                        startPoint: choice.ref,
                        detach: false,
                        switchAfterCreate: switchAfterCreate
                    )
                } else {
                    // Never silently substitute a potentially diverged local branch; check out the
                    // exact remote ref detached in isolation.
                    tab.addWorktree(
                        path: folderPath,
                        branchName: nil,
                        startPoint: choice.ref,
                        detach: true,
                        switchAfterCreate: switchAfterCreate
                    )
                }
            } else {
                tab.addWorktree(
                    path: folderPath,
                    branchName: nil,
                    startPoint: choice.ref,
                    detach: false,
                    switchAfterCreate: switchAfterCreate
                )
            }
        case .newBranch:
            tab.addWorktree(
                path: folderPath,
                branchName: branchName,
                startPoint: startPoint,
                detach: false,
                switchAfterCreate: switchAfterCreate
            )
        case .detached:
            tab.addWorktree(
                path: folderPath,
                branchName: nil,
                startPoint: startPoint,
                detach: true,
                switchAfterCreate: switchAfterCreate
            )
        }
        dismiss()
    }
}
