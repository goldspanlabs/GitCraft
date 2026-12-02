import AppKit
import SwiftUI

/// Describes another workspace that currently has a local branch checked out.
struct BranchWorkspaceBadge: Equatable {
    let path: String
    let label: String
}

/// What happens when a user clicks or presses Return on a branch row in `BranchPopoverView`.
enum BranchSelectionAction: Equatable {
    case revealCurrent(oidHex: String)
    case switchWorkspace(path: String)
    case checkout(branchName: String)
}

/// Pure helper logic for `BranchPopoverView`, kept separate so it can be unit-tested directly.
enum BranchPopoverLogic {
    /// Finds a non-prunable workspace/worktree (other than `activeCheckoutPath`) that currently
    /// has `branch` checked out, along with the human-readable badge label to show for it.
    static func otherWorkspace(
        for branch: BranchInfo,
        activeCheckoutPath: String,
        workspaces: [WorkspaceInfo],
        worktrees: [WorktreeInfo],
        defaultLabel: (WorkspaceInfo) -> String
    ) -> BranchWorkspaceBadge? {
        guard !branch.isRemote else { return nil }
        let activeCanonical = RepoTab.canonicalPath(for: activeCheckoutPath)

        if let ws = workspaces.first(where: {
            $0.branch == branch.name
                && !$0.isPrunable
                && RepoTab.canonicalPath(for: $0.path) != activeCanonical
        }) {
            let trimmed = ws.label?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            let label = trimmed.isEmpty ? defaultLabel(ws) : trimmed
            return BranchWorkspaceBadge(path: ws.path, label: label)
        }

        if let wt = worktrees.first(where: {
            $0.branch == branch.name
                && !$0.isPrunable
                && RepoTab.canonicalPath(for: $0.path) != activeCanonical
        }) {
            return BranchWorkspaceBadge(path: wt.path, label: wt.path.folderName)
        }

        return nil
    }

    /// Resolves the primary click/Return action for a branch row.
    static func selectionAction(
        for branch: BranchInfo,
        otherWorkspace: BranchWorkspaceBadge?
    ) -> BranchSelectionAction {
        if branch.isHead {
            return .revealCurrent(oidHex: branch.targetOidHex)
        }
        if let otherWorkspace {
            return .switchWorkspace(path: otherWorkspace.path)
        }
        return .checkout(branchName: branch.name)
    }

    /// Filters a list of branches by a case-insensitive substring query.
    static func filter(_ branches: [BranchInfo], query: String) -> [BranchInfo] {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return branches }
        return branches.filter { $0.name.localizedStandardContains(trimmed) }
    }
}

/// Searchable branch switcher popover anchored to the top-bar subtitle.
/// Shows all local and remote branches in the repository, badging any local branch
/// checked out in another workspace so clicking it jumps straight to that workspace.
struct BranchPopoverView: View {
    enum Scope: String, CaseIterable, Identifiable {
        case local = "Local"
        case remote = "Remote"
        var id: String { rawValue }
    }

    @ObservedObject var tab: RepoTab
    let onDismiss: () -> Void

    @State private var scope: Scope = .local
    @State private var query = ""
    @State private var toggledFolderIDs: Set<String> = []
    @State private var highlightedBranchID: String?
    @FocusState private var isSearchFocused: Bool

    private var isFiltering: Bool {
        !query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    private var allLocalBranches: [BranchInfo] {
        tab.branches.filter { !$0.isRemote }
    }

    private var allRemoteBranches: [BranchInfo] {
        tab.branches.filter(\.isRemote)
    }

    private var defaultLocalBranch: BranchInfo? {
        let candidates = allLocalBranches.filter(\.isDefault)
        return BranchPopoverLogic.filter(candidates, query: query).first
    }

    private var nonDefaultLocalBranches: [BranchInfo] {
        let others = allLocalBranches.filter { !$0.isDefault }
        return BranchPopoverLogic.filter(others, query: query)
    }

    private var filteredRemoteBranches: [BranchInfo] {
        BranchPopoverLogic.filter(allRemoteBranches, query: query)
    }

    private var localRows: [FlatBranchRow] {
        BranchTreeNode.buildFlattenedRows(
            from: nonDefaultLocalBranches,
            scope: "popover-local",
            expandFolders: isFiltering,
            toggledFolderIDs: toggledFolderIDs
        )
    }

    private var remoteRows: [FlatBranchRow] {
        BranchTreeNode.buildFlattenedRows(
            from: filteredRemoteBranches,
            scope: "popover-remote",
            foldersStartCollapsed: true,
            expandFolders: isFiltering,
            toggledFolderIDs: toggledFolderIDs
        )
    }

    /// Flat ordered list of currently visible selectable branches, used for ↑/↓ keyboard navigation.
    private var visibleBranches: [BranchInfo] {
        switch scope {
        case .local:
            var list: [BranchInfo] = []
            if let pinned = defaultLocalBranch {
                list.append(pinned)
            }
            for row in localRows {
                if case let .branch(branch, _) = row.kind {
                    list.append(branch)
                }
            }
            return list
        case .remote:
            return remoteRows.compactMap { row in
                if case let .branch(branch, _) = row.kind { return branch }
                return nil
            }
        }
    }

    private var detachedHeadOid: String? {
        if let commitOid = tab.commits.first(where: { $0.refs.contains { $0.kind == .head } })?.oidHex {
            return commitOid
        }
        if let ws = tab.activeWorkspace, ws.isDetached, !ws.headOidHex.isEmpty {
            return ws.headOidHex
        }
        return nil
    }

    private func otherWorkspace(for branch: BranchInfo) -> BranchWorkspaceBadge? {
        BranchPopoverLogic.otherWorkspace(
            for: branch,
            activeCheckoutPath: tab.activeCheckoutPath,
            workspaces: tab.workspaces,
            worktrees: tab.worktrees,
            defaultLabel: { tab.defaultWorkspaceLabel(for: $0) }
        )
    }

    private func activate(_ branch: BranchInfo) {
        let action = BranchPopoverLogic.selectionAction(
            for: branch,
            otherWorkspace: otherWorkspace(for: branch)
        )
        onDismiss()
        switch action {
        case let .revealCurrent(oidHex):
            tab.scrollToCommit(oidHex: oidHex)
        case let .switchWorkspace(path):
            let before = tab.activeCheckoutPath
            tab.switchCheckout(to: path)
            if tab.activeCheckoutPath != before {
                DispatchQueue.main.async { tab.scrollToWorkingChanges() }
            }
        case let .checkout(branchName):
            tab.checkoutBranch(branchName)
        }
    }

    private func toggleFolder(_ folderID: String) {
        withAnimation(.easeInOut(duration: 0.14)) {
            if toggledFolderIDs.contains(folderID) {
                toggledFolderIDs.remove(folderID)
            } else {
                toggledFolderIDs.insert(folderID)
            }
        }
    }

    private func moveHighlight(delta: Int) {
        let branches = visibleBranches
        guard !branches.isEmpty else {
            highlightedBranchID = nil
            return
        }
        if let current = highlightedBranchID,
           let idx = branches.firstIndex(where: { $0.fullRef == current })
        {
            let next = (idx + delta + branches.count) % branches.count
            highlightedBranchID = branches[next].fullRef
        } else {
            highlightedBranchID = delta >= 0 ? branches.first?.fullRef : branches.last?.fullRef
        }
    }

    private func activateHighlightedOrFirst() {
        let branches = visibleBranches
        guard !branches.isEmpty else { return }
        if let current = highlightedBranchID,
           let match = branches.first(where: { $0.fullRef == current })
        {
            activate(match)
        } else if let first = branches.first {
            activate(first)
        }
    }

    var body: some View {
        VStack(spacing: 0) {
            headerSection
            Divider()
            branchListSection
            Divider()
            footerSection
        }
        .frame(width: 310)
        .frame(minHeight: 200, maxHeight: 420)
        .onAppear {
            isSearchFocused = true
        }
        .onChange(of: query) { _, _ in
            highlightedBranchID = visibleBranches.first?.fullRef
        }
        .onChange(of: scope) { _, _ in
            highlightedBranchID = nil
        }
        .onKeyPress(.downArrow) {
            moveHighlight(delta: 1)
            return .handled
        }
        .onKeyPress(.upArrow) {
            moveHighlight(delta: -1)
            return .handled
        }
        .onKeyPress(.return) {
            activateHighlightedOrFirst()
            return .handled
        }
        .onKeyPress(.escape) {
            onDismiss()
            return .handled
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("branch-switcher-popover")
    }

    private var headerSection: some View {
        VStack(spacing: 8) {
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass")
                    .font(.system(size: 12))
                    .foregroundStyle(.secondary)
                TextField("Filter branches…", text: $query)
                    .textFieldStyle(.plain)
                    .font(.system(size: 12.5))
                    .focused($isSearchFocused)
                    .accessibilityIdentifier("branch-switcher-search")
                if !query.isEmpty {
                    Button {
                        query = ""
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                            .font(.system(size: 12))
                            .foregroundStyle(.tertiary)
                    }
                    .buttonStyle(.plain)
                    .help("Clear filter")
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 6)
            .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 6))

            Picker("Branch Scope", selection: $scope) {
                ForEach(Scope.allCases) { item in
                    Text(item.rawValue).tag(item)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .accessibilityIdentifier("branch-switcher-scope")
        }
        .padding(10)
    }

    private var branchListSection: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 2) {
                    switch scope {
                    case .local:
                        if !isFiltering, let headOid = detachedHeadOid {
                            PopoverDetachedHeadRow(oidHex: headOid) {
                                onDismiss()
                                tab.scrollToCommit(oidHex: headOid)
                            }
                        }

                        if let pinned = defaultLocalBranch {
                            localBranchRow(pinned, displayName: pinned.name, depth: 0)
                        }

                        if defaultLocalBranch == nil && localRows.isEmpty {
                            emptyState(isFiltering ? "No matching local branches" : "No local branches")
                        } else {
                            ForEach(localRows) { row in
                                switch row.kind {
                                case let .folder(name, folderID, isExpanded):
                                    PopoverFolderRow(
                                        name: name,
                                        depth: row.depth,
                                        isExpanded: isExpanded,
                                        isTopLevelRemote: false
                                    ) {
                                        toggleFolder(folderID)
                                    }
                                case let .branch(branch, leafName):
                                    localBranchRow(branch, displayName: leafName, depth: row.depth)
                                }
                            }
                        }

                    case .remote:
                        if remoteRows.isEmpty {
                            if isFiltering {
                                emptyState("No matching remote branches")
                            } else if tab.remotes.isEmpty {
                                emptyState("No remotes configured")
                            } else {
                                emptyState("No remote branches")
                            }
                        } else {
                            ForEach(remoteRows) { row in
                                switch row.kind {
                                case let .folder(name, folderID, isExpanded):
                                    PopoverFolderRow(
                                        name: name,
                                        depth: row.depth,
                                        isExpanded: isExpanded,
                                        isTopLevelRemote: row.depth == 0
                                    ) {
                                        toggleFolder(folderID)
                                    }
                                case let .branch(branch, leafName):
                                    remoteBranchRow(branch, displayName: leafName, depth: row.depth)
                                }
                            }
                        }
                    }
                }
                .padding(.horizontal, 6)
                .padding(.vertical, 6)
            }
            .onChange(of: highlightedBranchID) { _, newID in
                if let newID {
                    proxy.scrollTo(newID, anchor: .center)
                }
            }
        }
    }

    private func localBranchRow(_ branch: BranchInfo, displayName: String, depth: Int) -> some View {
        let otherWs = otherWorkspace(for: branch)
        return PopoverBranchRow(
            branch: branch,
            displayName: displayName,
            depth: depth,
            otherWorkspace: otherWs,
            isKeyboardHighlighted: highlightedBranchID == branch.fullRef,
            isBusy: tab.isBusy,
            onActivate: { activate(branch) },
            menuEntries: { localMenuEntries(for: branch, otherWorkspace: otherWs) }
        )
        .id(branch.fullRef)
    }

    private func remoteBranchRow(_ branch: BranchInfo, displayName: String, depth: Int) -> some View {
        PopoverBranchRow(
            branch: branch,
            displayName: displayName,
            depth: depth,
            otherWorkspace: nil,
            isKeyboardHighlighted: highlightedBranchID == branch.fullRef,
            isBusy: tab.isBusy,
            onActivate: { activate(branch) },
            menuEntries: { remoteMenuEntries(for: branch) }
        )
        .id(branch.fullRef)
    }

    private func localMenuEntries(
        for branch: BranchInfo,
        otherWorkspace: BranchWorkspaceBadge?
    ) -> [MenuEntry] {
        let branchWorktree = tab.worktrees.first { $0.branch == branch.name }
        var entries: [MenuEntry] = []

        if !branch.isHead {
            if let ws = otherWorkspace {
                entries.append(.item("Switch to Workspace (\(ws.label))", enabled: !tab.isBusy) {
                    onDismiss()
                    tab.switchCheckout(to: ws.path)
                })
            } else {
                entries.append(.item("Checkout", enabled: !tab.isBusy) {
                    onDismiss()
                    tab.checkoutBranch(branch.name)
                })
            }
        }

        entries.append(.item("Reveal in Graph") {
            onDismiss()
            tab.scrollToCommit(oidHex: branch.targetOidHex)
        })

        if !branch.isHead {
            if branchWorktree == nil && branch.behind > 0 && branch.ahead == 0 {
                entries.append(.item("Fast-Forward '\(branch.name)'", enabled: !tab.isBusy) {
                    onDismiss()
                    tab.fastForwardBranch(branch.name)
                })
            }
            entries.append(.item("Merge into '\(tab.currentBranchLabel)'…", enabled: !tab.isBusy) {
                onDismiss()
                tab.requestMergeCommit(branch.targetOidHex)
            })
        }

        entries.append(.separator)
        entries.append(wrappingDismiss(tab.branchCompareMenuItem(branch)))
        if let review = tab.reviewMenuItem(branch) {
            entries.append(wrappingDismiss(review))
        }

        entries.append(.separator)
        entries.append(.item("New Branch…", enabled: !tab.isBusy) {
            onDismiss()
            tab.presentNewBranch(startPoint: branch.name)
        })
        entries.append(.item("New Workspace from Branch…", enabled: !tab.isBusy) {
            onDismiss()
            tab.presentNewWorktree(source: .localBranch(name: branch.name, isCheckedOut: branchWorktree != nil))
        })

        if !branch.isHead {
            entries.append(.separator)
            entries.append(.item("Delete…", enabled: !tab.isBusy) {
                onDismiss()
                tab.pendingConfirmation = .deleteBranch(name: branch.name, force: false)
            })
        }
        return entries
    }

    private func remoteMenuEntries(for branch: BranchInfo) -> [MenuEntry] {
        var entries: [MenuEntry] = [
            .item("Checkout", enabled: !tab.isBusy) {
                onDismiss()
                tab.checkoutBranch(branch.name)
            },
            .item("Reveal in Graph") {
                onDismiss()
                tab.scrollToCommit(oidHex: branch.targetOidHex)
            },
            .separator,
            wrappingDismiss(tab.branchCompareMenuItem(branch)),
        ]
        if let review = tab.reviewMenuItem(branch) {
            entries.append(wrappingDismiss(review))
        }
        entries.append(.separator)
        entries.append(.item("New Branch…", enabled: !tab.isBusy) {
            onDismiss()
            tab.presentNewBranch(startPoint: branch.name)
        })
        entries.append(.item("New Workspace from Branch…", enabled: !tab.isBusy) {
            onDismiss()
            tab.presentNewWorktree(source: .remoteBranch(name: branch.name))
        })
        entries.append(.separator)
        entries.append(.item("Delete '\(branch.name)'…", enabled: !tab.isBusy) {
            onDismiss()
            tab.pendingConfirmation = .deleteRemoteBranch(name: branch.name)
        })
        return entries
    }

    private func wrappingDismiss(_ entry: MenuEntry) -> MenuEntry {
        switch entry {
        case let .item(title, enabled, checked, action):
            return .item(title, enabled: enabled, checked: checked) {
                onDismiss()
                action()
            }
        case let .submenu(title, children):
            return .submenu(title, children.map(wrappingDismiss))
        case .separator:
            return .separator
        }
    }

    private func emptyState(_ text: String) -> some View {
        Text(text)
            .font(.caption)
            .foregroundStyle(.tertiary)
            .frame(maxWidth: .infinity, alignment: .center)
            .padding(.vertical, 24)
    }

    private var footerSection: some View {
        HStack {
            Button {
                onDismiss()
                tab.presentNewBranch()
            } label: {
                HStack(spacing: 4) {
                    Image(systemName: "plus")
                        .font(.system(size: 11, weight: .semibold))
                    Text("New Branch…")
                        .font(.system(size: 12))
                }
                .foregroundStyle(.primary)
            }
            .buttonStyle(.plain)
            .disabled(tab.isBusy)
            .accessibilityIdentifier("branch-switcher-new-branch")

            Spacer()

            let count = scope == .local ? allLocalBranches.count : allRemoteBranches.count
            let unit = scope == .local ? "local" : "remote"
            Text("\(count) \(unit)")
                .font(.caption2.monospacedDigit())
                .foregroundStyle(.tertiary)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
    }
}

private struct PopoverFolderRow: View {
    let name: String
    let depth: Int
    let isExpanded: Bool
    let isTopLevelRemote: Bool
    let onToggle: () -> Void

    @State private var isHovered = false

    var body: some View {
        HStack(spacing: 4) {
            Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                .font(.system(size: 9, weight: .semibold))
                .foregroundStyle(isHovered ? .primary : .secondary)
                .frame(width: 9, alignment: .center)

            PhosphorIcon(glyph: isTopLevelRemote ? .cloud : .folder)
                .foregroundStyle(.secondary)
                .frame(width: 15, alignment: .center)

            Text(name)
                .font(.system(size: 12.5))
                .lineLimit(1)
                .truncationMode(.tail)
                .help(name)

            Spacer(minLength: 4)
        }
        .padding(.leading, CGFloat(depth) * 10 + 6)
        .padding(.trailing, 8)
        .padding(.vertical, 4)
        .background(
            RoundedRectangle(cornerRadius: 6, style: .continuous)
                .fill(isHovered ? Color.primary.opacity(0.06) : .clear)
        )
        .contentShape(Rectangle())
        .onHover { isHovered = $0 }
        .onTapGesture(perform: onToggle)
    }
}

private struct PopoverDetachedHeadRow: View {
    let oidHex: String
    let onTap: () -> Void

    @State private var isHovered = false

    var body: some View {
        HStack(spacing: 6) {
            PhosphorIcon(glyph: .branch)
                .foregroundStyle(.secondary)
                .frame(width: 15, alignment: .center)

            Text(oidHex.shortOid)
                .font(.system(size: 12.5).monospaced())
                .lineLimit(1)

            Spacer(minLength: 4)

            Text("DETACHED")
                .font(.caption2.weight(.medium))
                .foregroundStyle(.orange)
                .padding(.horizontal, 6)
                .padding(.vertical, 1.5)
                .background(Color.orange.opacity(0.16))
                .clipShape(Capsule())
        }
        .padding(.horizontal, 6)
        .padding(.vertical, 4)
        .background(
            RoundedRectangle(cornerRadius: 6, style: .continuous)
                .fill(isHovered ? Color.primary.opacity(0.06) : .clear)
        )
        .contentShape(Rectangle())
        .onHover { isHovered = $0 }
        .onTapGesture(perform: onTap)
    }
}

private struct PopoverBranchRow: View {
    let branch: BranchInfo
    let displayName: String
    let depth: Int
    let otherWorkspace: BranchWorkspaceBadge?
    let isKeyboardHighlighted: Bool
    let isBusy: Bool
    let onActivate: () -> Void
    let menuEntries: () -> [MenuEntry]

    @State private var isHovered = false

    private var rowBackground: Color {
        if isKeyboardHighlighted {
            return Color.accentColor.opacity(0.16)
        }
        if isHovered {
            return Color.primary.opacity(0.06)
        }
        return .clear
    }

    private var tooltipText: String {
        if let ws = otherWorkspace {
            return "\(branch.name) — checked out in \(ws.label) (click to switch workspace)"
        }
        if branch.isHead {
            return "\(branch.name) (current branch)"
        }
        return branch.name
    }

    var body: some View {
        HStack(spacing: 6) {
            PhosphorIcon(glyph: otherWorkspace == nil ? .branch : .folder)
                .foregroundStyle(branch.isHead ? Color.accentColor : .secondary)
                .frame(width: 15, alignment: .center)

            MiddleTruncatedText(displayName, tooltip: tooltipText)
                .font(.system(size: 12.5, weight: branch.isHead ? .semibold : .regular))

            Spacer(minLength: 4)

            if let ws = otherWorkspace {
                Text(ws.label)
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .padding(.horizontal, 5)
                    .padding(.vertical, 1.5)
                    .background(Color.secondary.opacity(0.12))
                    .clipShape(Capsule())
                    .help("Checked out in \(ws.label) — click to switch workspace")
            }

            if branch.isMerged {
                Text("merged")
                    .font(.caption2)
                    .foregroundStyle(.green)
                    .padding(.horizontal, 5)
                    .padding(.vertical, 1)
                    .background(Color.green.opacity(0.15))
                    .clipShape(Capsule())
                    .help("Fully merged into origin's default branch")
            }

            if branch.isHead || branch.ahead > 0 || branch.behind > 0 {
                HStack(spacing: 5) {
                    if branch.isHead {
                        Image(systemName: "checkmark")
                            .font(.system(size: 9, weight: .bold))
                            .foregroundStyle(.primary)
                    }
                    if branch.isHead && (branch.ahead > 0 || branch.behind > 0) {
                        Rectangle()
                            .fill(Color.secondary.opacity(0.5))
                            .frame(width: 1, height: 9)
                    }
                    if branch.ahead > 0 {
                        Text("↑\(branch.ahead)")
                    }
                    if branch.behind > 0 {
                        Text("↓\(branch.behind)")
                    }
                }
                .font(branch.isHead ? .caption2.weight(.bold).monospacedDigit() : .caption2.monospacedDigit())
                .foregroundStyle(.secondary)
                .padding(.horizontal, 6)
                .padding(.vertical, 1.5)
                .background(Color.secondary.opacity(branch.isHead ? 0.2 : 0.12))
                .clipShape(Capsule())
            }
        }
        .padding(.leading, CGFloat(depth) * 10 + (depth > 0 ? 13 : 0) + 6)
        .padding(.trailing, 8)
        .padding(.vertical, 4)
        .background(
            RoundedRectangle(cornerRadius: 6, style: .continuous)
                .fill(rowBackground)
        )
        .contentShape(Rectangle())
        .opacity(isBusy && !branch.isHead ? 0.6 : 1)
        .onHover { isHovered = $0 }
        .onTapGesture {
            guard !isBusy || branch.isHead else { return }
            onActivate()
        }
        .nativeContextMenu(menuEntries)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("branch-popover-row:\(branch.name)")
    }
}
