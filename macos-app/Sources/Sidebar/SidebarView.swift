import AppKit
import SwiftUI

struct SidebarView: View {
    @ObservedObject var tab: RepoTab
    // Remembered across launches (shared by every repository window).
    @AppStorage("sidebar.localBranchesExpanded") private var isLocalBranchesExpanded = true
    @AppStorage("sidebar.worktreesExpanded") private var isWorktreesExpanded = true
    @AppStorage("sidebar.remotesExpanded") private var isRemotesExpanded = false
    @AppStorage("sidebar.tagsExpanded") private var isTagsExpanded = false
    @AppStorage("sidebar.stashesExpanded") private var isStashesExpanded = false
    @State private var sidebarFilter = ""
    @State private var isSidebarFilterPresented = false
    @FocusState private var sidebarFilterFocused: Bool
    /// Folders the user flipped away from their default state (local folders start expanded,
    /// remote folders start collapsed). Folder IDs are scope-prefixed, so one set serves both.
    @State private var toggledFolderIDs: Set<String> = []

    /// The default branch is pinned above the rest of Local Branches, so it's kept out of the tree.
    private var localBranches: [BranchInfo] {
        tab.branches.filter { !$0.isRemote && !$0.isDefault && matchesSidebarFilter($0.name) }
    }

    private var defaultLocalBranch: BranchInfo? {
        tab.branches.first { !$0.isRemote && $0.isDefault }
    }

    private var remoteBranches: [BranchInfo] {
        tab.branches.filter { $0.isRemote && matchesSidebarFilter($0.name) }
    }

    private var filteredTags: [TagInfo] {
        tab.tags.filter { matchesSidebarFilter($0.name) }
    }

    private var isFilteringSidebar: Bool {
        !sidebarFilter.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    private func matchesSidebarFilter(_ value: String) -> Bool {
        let filter = sidebarFilter.trimmingCharacters(in: .whitespacesAndNewlines)
        return filter.isEmpty || value.localizedStandardContains(filter)
    }

    private var localBranchRows: [FlatBranchRow] {
        BranchTreeNode.buildFlattenedRows(
            from: localBranches,
            scope: "local",
            expandFolders: isFilteringSidebar,
            toggledFolderIDs: toggledFolderIDs
        )
    }

    /// The commit HEAD points at when HEAD is detached. The graph only carries a HEAD ref in that case.
    private var detachedHeadOid: String? {
        tab.commits.first { commit in commit.refs.contains { $0.kind == .head } }?.oidHex
    }

    private var remoteBranchRows: [FlatBranchRow] {
        BranchTreeNode.buildFlattenedRows(
            from: remoteBranches,
            scope: "remote",
            foldersStartCollapsed: true,
            expandFolders: isFilteringSidebar,
            toggledFolderIDs: toggledFolderIDs
        )
    }

    private var filterField: some View {
        HStack {
            if isSidebarFilterPresented {
                HStack(spacing: 8) {
                    Image(systemName: "magnifyingglass")
                        .foregroundStyle(.tertiary)
                    TextField("Filter branches and tags", text: $sidebarFilter)
                        .textFieldStyle(.plain)
                        .focused($sidebarFilterFocused)
                        .accessibilityIdentifier("sidebar-filter")
                }
                .padding(.horizontal, 9)
                .padding(.vertical, 7)
                .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 7))
                .frame(maxWidth: .infinity)
            } else {
                Button {
                    isSidebarFilterPresented = true
                    sidebarFilterFocused = true
                } label: {
                    Image(systemName: isFilteringSidebar
                        ? "line.3.horizontal.decrease.circle.fill"
                        : "line.3.horizontal.decrease.circle")
                        .font(.system(size: 15))
                        .foregroundStyle(.secondary)
                        .frame(width: 28, height: 26)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help(isFilteringSidebar ? "Show Active Filter" : "Filter Branches and Tags")
                .accessibilityLabel(isFilteringSidebar ? "Show Active Filter" : "Filter Branches and Tags")
            }
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
        .onChange(of: sidebarFilterFocused) { _, isFocused in
            if !isFocused {
                isSidebarFilterPresented = false
            }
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

    private func remoteContextMenuEntries(for remote: RemoteInfo) -> [MenuEntry] {
        let displayName = remote.name == "origin" ? "Origin" : remote.name
        let autoFetchEnabled = AutoFetchInterval.currentMinutes > 0
        return [
            .item("Fetch \(remote.name)", enabled: !tab.isBusy) {
                tab.fetchRemote(remote.name)
            },
            .item("Edit \(remote.name)", enabled: !tab.isBusy) {
                tab.presentEditRemote(remote)
            },
            .item("Remove \(remote.name)…", enabled: !tab.isBusy) {
                tab.pendingConfirmation = .removeRemote(name: remote.name)
            },
            .separator,
            .item("Fetch \(displayName) Automatically", checked: autoFetchEnabled) {
                let next = autoFetchEnabled
                    ? AutoFetchInterval.off.rawValue
                    : AutoFetchInterval.fiveMinutes.rawValue
                UserDefaults.standard.set(next, forKey: AutoFetchInterval.storageKey)
            },
            .item("Add New Remote…", enabled: !tab.isBusy) {
                tab.presentAddRemote()
            },
        ]
    }

    var body: some View {
        VStack(spacing: 0) {
            List {
                Section(isExpanded: isFilteringSidebar ? .constant(true) : $isLocalBranchesExpanded) {
                    if isFilteringSidebar || isLocalBranchesExpanded {
                        if let headOid = detachedHeadOid {
                            DetachedHeadRowView(tab: tab, oidHex: headOid)
                        }
                        if let pinned = defaultLocalBranch {
                            LocalBranchRowView(
                                tab: tab,
                                branch: pinned,
                                displayName: pinned.name,
                                depth: 0
                            )
                        }
                        ForEach(localBranchRows) { row in
                            switch row.kind {
                            case let .folder(name, folderID, isExpanded):
                                BranchFolderRowView(
                                    name: name,
                                    depth: row.depth,
                                    isExpanded: isExpanded,
                                    isTopLevelRemote: false
                                ) {
                                    toggleFolder(folderID)
                                }
                            case let .branch(branch, leafName):
                                LocalBranchRowView(
                                    tab: tab,
                                    branch: branch,
                                    displayName: leafName,
                                    depth: row.depth
                                )
                            }
                        }
                    }
                } header: {
                    SectionHeaderLabel(title: "LOCAL BRANCHES") {
                        [.item("New Branch…") {
                            tab.presentNewBranch()
                        }]
                    }
                    .gitDropTarget(tab: tab, target: .branches)
                    .background(alignment: .topLeading) {
                        SidebarScrollerSetup()
                            .frame(width: 0, height: 0)
                            .allowsHitTesting(false)
                            .accessibilityHidden(true)
                    }
                }

                Section(isExpanded: isFilteringSidebar ? .constant(true) : $isRemotesExpanded) {
                    if isFilteringSidebar || isRemotesExpanded {
                        if isFilteringSidebar && remoteBranches.isEmpty {
                            EmptySectionLabel(text: "No matching branches")
                        } else if !isFilteringSidebar && tab.remotes.isEmpty {
                            EmptySectionLabel(text: "No remotes")
                        } else if remoteBranches.isEmpty {
                            EmptySectionLabel(text: "No branches")
                        }
                        ForEach(remoteBranchRows) { row in
                            switch row.kind {
                            case let .folder(name, folderID, isExpanded):
                                BranchFolderRowView(
                                    name: name,
                                    depth: row.depth,
                                    isExpanded: isExpanded,
                                    isTopLevelRemote: row.depth == 0
                                ) {
                                    toggleFolder(folderID)
                                }
                                .nativeContextMenu {
                                    guard row.depth == 0,
                                          let remote = tab.remotes.first(where: { $0.name == name })
                                    else { return [] }
                                    return remoteContextMenuEntries(for: remote)
                                }
                            case let .branch(branch, leafName):
                                RemoteBranchRowView(
                                    tab: tab,
                                    branch: branch,
                                    displayName: leafName,
                                    depth: row.depth
                                )
                            }
                        }
                    }
                } header: {
                    SectionHeaderLabel(title: "REMOTES") {
                        [
                            .item("Add Remote…", enabled: !tab.isBusy) {
                                tab.presentAddRemote()
                            },
                        ]
                    }
                }

                Section(isExpanded: $isWorktreesExpanded) {
                    if isWorktreesExpanded {
                        if !tab.worktrees.contains(where: { !$0.isMain }) {
                            EmptySectionLabel(text: "No worktrees")
                        } else {
                            ForEach(tab.worktrees, id: \.path) { worktree in
                                WorktreeRowView(tab: tab, worktree: worktree)
                            }
                        }
                    }
                } header: {
                    SectionHeaderLabel(title: "WORKTREES") {
                        [
                            .item("New Worktree…", enabled: !tab.isBusy) {
                                tab.presentNewWorktree(source: .head)
                            },
                            .item(
                                "Prune Stale Worktrees",
                                enabled: !tab.isBusy && tab.worktrees.contains { $0.isPrunable }
                            ) {
                                tab.pruneWorktrees()
                            },
                        ]
                    }
                }

                Section(isExpanded: isFilteringSidebar ? .constant(true) : $isTagsExpanded) {
                    if isFilteringSidebar || isTagsExpanded {
                        if filteredTags.isEmpty {
                            EmptySectionLabel(text: isFilteringSidebar ? "No matching tags" : "No tags")
                        } else {
                            ForEach(filteredTags, id: \.fullRef) { tag in
                                TagRowView(tab: tab, tag: tag)
                            }
                        }
                    }
                } header: {
                    SectionHeaderLabel(title: "TAGS") {
                        [.item("New Tag…") {
                            tab.presentNewTag()
                        }]
                    }
                    .gitDropTarget(tab: tab, target: .tags)
                }

                Section(isExpanded: $isStashesExpanded) {
                    if isStashesExpanded {
                        if tab.stashes.isEmpty {
                            EmptySectionLabel(text: "No stashes")
                        } else {
                            ForEach(tab.stashes, id: \.index) { stash in
                                StashRowView(tab: tab, stash: stash)
                            }
                        }
                    }
                } header: {
                    SectionHeaderLabel(title: "STASHES") {
                        [.item("Stash Changes…", enabled: tab.totalChangesCount > 0 && !tab.isBusy) {
                            tab.presentNewStash()
                        }]
                    }
                }
            }
            .listStyle(.sidebar)

            Rectangle()
                .fill(Color(nsColor: .separatorColor))
                .frame(height: 1)
            filterField
        }
    }
}

/// Attaches inside the list so it can configure the scroller SwiftUI creates.
private struct SidebarScrollerSetup: NSViewRepresentable {
    func makeNSView(context: Context) -> ScrollerSizingView {
        ScrollerSizingView()
    }

    func updateNSView(_ view: ScrollerSizingView, context: Context) {
        view.installScrollerVisibility()
    }

    final class ScrollerSizingView: NSView {
        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            installScrollerVisibility()
        }

        func installScrollerVisibility() {
            guard let scrollView = enclosingScrollView else { return }
            // The native thumb is more pronounced on the tinted sidebar surface in light mode.
            PaneScrollerVisibility.install(on: scrollView, lightAppearanceOpacity: 0.65)
        }
    }
}

/// Section title row with a right-click menu. The menu is a plain `NSMenu`, because
/// SwiftUI's `.contextMenu` makes macOS append a system "Ask Siri" item on text rows.
private struct SectionHeaderLabel: View {
    let title: String
    let entries: () -> [MenuEntry]

    var body: some View {
        // The disclosure chevron is drawn natively by the sidebar `Section(isExpanded:)`.
        HStack {
            Text(title)
            Spacer()
        }
        .contentShape(Rectangle())
        .nativeContextMenu(entries)
    }
}

/// The placeholder a sidebar section shows when it has nothing to list.
private struct EmptySectionLabel: View {
    let text: String

    var body: some View {
        Text(text)
            .font(.caption)
            .foregroundStyle(.tertiary)
    }
}

private struct TagRowView: View {
    @ObservedObject var tab: RepoTab
    let tag: TagInfo

    var body: some View {
        HStack(spacing: 6) {
            PhosphorIcon(glyph: .tag)
                .foregroundStyle(.orange)
                .frame(width: 16, alignment: .center)
            MiddleTruncatedText(tag.name)
            Spacer()
        }
        .contentShape(Rectangle())
        .sidebarRowHighlight()
        .onTapGesture {
            tab.scrollToCommit(oidHex: tag.targetOidHex)
        }
        .nativeContextMenu {
            [.item("Push \(tag.name) to \(tab.defaultRemoteName)") {
                tab.pushTag(tag.name)
            }, .separator,
             .item("Delete \(tag.name) (Local)…") {
                tab.pendingConfirmation = .deleteTag(name: tag.name, deleteRemote: false)
             },
             .item("Delete \(tag.name) (Local & Remote)…") {
                tab.pendingConfirmation = .deleteTag(name: tag.name, deleteRemote: true)
             }]
        }
    }
}

private struct StashRowView: View {
    @ObservedObject var tab: RepoTab
    let stash: StashInfo

    var body: some View {
        HStack(spacing: 6) {
            PhosphorIcon(glyph: .archive)
                .foregroundStyle(.secondary)
                .frame(width: 16, alignment: .center)
            VStack(alignment: .leading, spacing: 1) {
                Text(stash.message)
                    .font(.system(size: 12))
                    .lineLimit(1)
                    .truncationMode(.tail)
                Text(stash.name)
                    .font(.caption2.monospaced())
                    .foregroundStyle(.secondary)
            }
            Spacer()
        }
        .contentShape(Rectangle())
        .sidebarRowHighlight(showsPress: false)
        // One accessibility element per row, so UI tests can find a stash by index.
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("stash-row:\(stash.index)")
        .nativeContextMenu {
            [.item("Pop \(stash.name)") {
                tab.stashPop(stash.index)
            }, .item("Apply \(stash.name)") {
                tab.stashApply(stash.index)
            }, .separator,
             .item("Drop \(stash.name)…") {
                tab.pendingConfirmation = .dropStash(index: stash.index, name: stash.name)
             }]
        }
    }
}

private struct BranchFolderRowView: View {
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
                .frame(width: 16, alignment: .center)

            Text(name)
                .lineLimit(1)
                .truncationMode(.tail)
                .help(name)

            Spacer()
        }
        .padding(.leading, CGFloat(depth) * 8)
        .contentShape(Rectangle())
        .sidebarRowHighlight()
        .onHover { isHovered = $0 }
        .onTapGesture(perform: onToggle)
    }
}

/// One checkout of the repository. A tap scrolls the graph to its HEAD and a double-tap
/// switches the tab to it, matching branch rows. The menu holds the checkout actions.
private struct WorktreeRowView: View {
    @ObservedObject var tab: RepoTab
    let worktree: WorktreeInfo

    private var isActive: Bool {
        tab.activeCheckoutPath == worktree.path
    }

    /// What's checked out here: the branch, or the commit when HEAD is detached.
    private var branchLabel: String {
        worktree.branch ?? "detached at \(worktree.headOidHex.shortOid)"
    }

    /// A worktree is identified by its folder, like the repository's own name for the main checkout.
    private var title: String {
        worktree.path.folderName
    }

    /// The branch is already listed under Local Branches, so only a detached HEAD, which has
    /// no branch there, gets a subtitle.
    private var subtitle: String? {
        worktree.branch == nil ? branchLabel : nil
    }

    var body: some View {
        HStack(spacing: 6) {
            PhosphorIcon(glyph: .folder)
                .foregroundStyle(.secondary)
                .frame(width: 16, alignment: .center)

            VStack(alignment: .leading, spacing: 1) {
                Text(title)
                    .lineLimit(1)
                    .truncationMode(.middle)
                if let subtitle {
                    Text(subtitle)
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
            }

            Spacer()

            if worktree.isLocked {
                Image(systemName: "lock.fill")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .help(worktree.lockReason.map { "Locked: \($0)" } ?? "Locked")
            }
            if worktree.isPrunable {
                Image(systemName: "exclamationmark.triangle.fill")
                    .font(.caption2)
                    .foregroundStyle(.orange)
                    .help("The folder is missing. Prune Stale Worktrees to forget it.")
            }
            if worktree.dirtyCount > 0 {
                Text("\(worktree.dirtyCount)")
                    .font(.caption2.monospacedDigit())
                    .foregroundStyle(.secondary)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(Color.secondary.opacity(0.12))
                    .clipShape(Capsule())
                    .help("Changed files in this checkout")
            }
            if isActive {
                Text("CURRENT")
                    .font(.caption2.weight(.bold))
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(Color.secondary.opacity(0.2))
                    .clipShape(Capsule())
                    .accessibilityIdentifier("worktree-current:\(branchLabel)")
            }
        }
        .contentShape(Rectangle())
        .sidebarRowHighlight()
        .help("\(worktree.path)\n\(branchLabel)")
        // Make the row its own accessibility element. Without this the identifier is pushed
        // down onto the leaf views (the folder icon) and overwrites the CURRENT badge's own.
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("worktree-row:\(branchLabel)")
        // Single tap must fire immediately, as on branch rows (see BranchRowContainer).
        .onTapGesture {
            tab.scrollToCommit(oidHex: worktree.headOidHex)
        }
        .simultaneousGesture(
            TapGesture(count: 2).onEnded {
                guard !worktree.isPrunable else { return }
                let before = tab.activeCheckoutPath
                tab.switchCheckout(to: worktree.path)
                guard tab.activeCheckoutPath != before else { return }
                // Each click of the double-click also fires the single tap above, which selects
                // this worktree's head commit, and that can land after the switch. Once this
                // click is handled, go back to Working Changes so the new checkout's changes show.
                DispatchQueue.main.async { tab.scrollToWorkingChanges() }
            }
        )
        .nativeContextMenu { menuEntries }
    }

    private var menuEntries: [MenuEntry] {
        var entries: [MenuEntry] = []
        if !isActive {
            entries.append(.item("Switch to Worktree", enabled: !tab.isBusy && !worktree.isPrunable) {
                tab.switchCheckout(to: worktree.path)
            })
        }
        entries.append(.item("Reveal in Finder", enabled: !worktree.isPrunable) {
            NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: worktree.path)])
        })
        entries.append(.item("Copy Path") {
            Clipboard.copy(worktree.path)
        })
        if !worktree.isMain {
            entries.append(.separator)
            if worktree.isLocked {
                entries.append(.item("Unlock Worktree", enabled: !tab.isBusy) {
                    tab.unlockWorktree(worktree.path)
                })
            } else {
                entries.append(.item("Lock Worktree", enabled: !tab.isBusy && !worktree.isPrunable) {
                    tab.lockWorktree(worktree.path)
                })
            }
            entries.append(.item("Remove Worktree…", enabled: !tab.isBusy && tab.canRemoveWorktree(worktree)) {
                tab.requestRemoveWorktree(worktree)
            })
        }
        return entries
    }
}

/// Shown in Local Branches while HEAD is detached: the commit HEAD sits on, with a detached chip.
private struct DetachedHeadRowView: View {
    @ObservedObject var tab: RepoTab
    let oidHex: String

    private static let detachedForeground = Color(nsColor: NSColor(name: nil) { appearance in
        let isDark = appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
        return isDark
            ? (NSColor.systemYellow.blended(withFraction: 0.55, of: .white) ?? .systemYellow)
            : (NSColor.systemYellow.blended(withFraction: 0.5, of: .black) ?? .systemOrange)
    })

    private static let detachedBackground = Color(nsColor: NSColor(name: nil) { appearance in
        let isDark = appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
        return NSColor.systemYellow.withAlphaComponent(isDark ? 0.18 : 0.22)
    })

    var body: some View {
        HStack(spacing: 6) {
            PhosphorIcon(glyph: .branch)
                .foregroundStyle(.secondary)
                .frame(width: 16, alignment: .center)

            Text(oidHex.shortOid)
                .lineLimit(1)

            Spacer()

            Text("DETACHED")
                .font(.caption2)
                .foregroundStyle(Self.detachedForeground)
                .padding(.horizontal, 6)
                .padding(.vertical, 2)
                .background(Self.detachedBackground)
                .clipShape(Capsule())
        }
        .contentShape(Rectangle())
        .sidebarRowHighlight()
        .onTapGesture {
            tab.scrollToCommit(oidHex: oidHex)
        }
    }
}

/// Shared row chrome for local and remote branch rows: indentation, branch icon, name,
/// immediate single-click reveal, double-click checkout, and native context menu.
private struct BranchRowContainer<Trailing: View>: View {
    @ObservedObject var tab: RepoTab
    let branch: BranchInfo
    let displayName: String
    let depth: Int
    /// The leading icon. A local branch checked out in another worktree swaps the branch glyph for a folder.
    var glyph: PhosphorGlyph = .branch
    var glyphHelp = ""
    let menuEntries: () -> [MenuEntry]
    @ViewBuilder var trailing: () -> Trailing

    @Environment(\.colorScheme) private var colorScheme

    private var rowContent: some View {
        HStack(spacing: 6) {
            // Align leaf branch icon under folder icon when nested, or flush when top-level
            PhosphorIcon(glyph: glyph)
                .foregroundStyle(.secondary)
                .frame(width: 16, alignment: .center)
                .help(glyphHelp)
                // VoiceOver (and UI tests) read the same note the tooltip shows.
                .accessibilityLabel(glyphHelp.isEmpty ? "Branch" : glyphHelp)

            // `displayName` can be just the last path segment, so the tooltip shows the full branch name.
            MiddleTruncatedText(displayName, tooltip: branch.name)

            Spacer()

            trailing()
        }
        .padding(.leading, CGFloat(depth) * 8 + (depth > 0 ? 13 : 0))
    }

    /// What follows the pointer during a drag: the row on its hover highlight.
    private func dragPreview(size: CGSize) -> some View {
        rowContent
            .padding(.horizontal, SidebarRowHighlight.horizontalOutset)
            .frame(width: size.width, height: size.height)
            .background(SidebarRowHighlight.shape.fill(SidebarRowHighlight.hoverColor))
            // The preview is rendered outside the window, so it doesn't inherit the appearance.
            .environment(\.colorScheme, colorScheme)
    }

    private var drag: SidebarRowDrag {
        SidebarRowDrag(
            payload: {
                tab.makeGitDrag(oids: [branch.targetOidHex], sourceRef: branch.fullRef, label: branch.name)
            },
            image: { size, scale in
                let renderer = ImageRenderer(content: dragPreview(size: size))
                renderer.scale = scale
                return renderer.nsImage
            },
            ended: { tab.showGitDragHint(nil) }
        )
    }

    var body: some View {
        rowContent
            .contentShape(Rectangle())
            .sidebarRowHighlight(drag: drag)
            // One accessibility element per row, so UI tests can find it by branch name.
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("branch-row:\(branch.name)")
            .gitDropTarget(tab: tab, target: .branch(branch.isRemote ? branch.fullRef : branch.name))
            // Single tap must fire immediately; a count:1 gesture declared next to a
            // count:2 one makes SwiftUI wait out the double-click interval first.
            .onTapGesture {
                tab.scrollToCommit(oidHex: branch.targetOidHex)
            }
            .simultaneousGesture(
                TapGesture(count: 2).onEnded {
                    tab.checkoutBranch(branch.name)
                }
            )
            .nativeContextMenu(menuEntries)
    }
}

private struct LocalBranchRowView: View {
    @ObservedObject var tab: RepoTab
    let branch: BranchInfo
    let displayName: String
    let depth: Int

    var body: some View {
        BranchRowContainer(
            tab: tab,
            branch: branch,
            displayName: displayName,
            depth: depth,
            glyph: otherWorktree == nil ? .branch : .folder,
            glyphHelp: otherWorktree.map { "Checked out in \(URL(fileURLWithPath: $0.path).lastPathComponent)" } ?? "",
            menuEntries: { menuEntries }
        ) {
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
                HStack(spacing: 6) {
                    if branch.isHead {
                        Text("HEAD")
                            .font(.caption2.weight(.bold))
                            .foregroundStyle(.primary)
                    }
                    if branch.isHead && (branch.ahead > 0 || branch.behind > 0) {
                        Rectangle()
                            .fill(Color.secondary.opacity(0.5))
                            .frame(width: 1, height: 10)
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
                .padding(.vertical, 2)
                .background(Color.secondary.opacity(branch.isHead ? 0.2 : 0.12))
                .clipShape(Capsule())
            }
        }
    }

    /// The worktree that has this branch checked out, when it isn't the checkout being viewed.
    private var otherWorktree: WorktreeInfo? {
        tab.worktrees.first {
            $0.branch == branch.name && !$0.isPrunable && $0.path != tab.activeCheckoutPath
        }
    }

    private var menuEntries: [MenuEntry] {
        let branchWorktree = tab.worktrees.first { $0.branch == branch.name }
        var entries: [MenuEntry] = []
        if !branch.isHead {
            if let wt = branchWorktree, wt.path != tab.activeCheckoutPath {
                entries.append(.item("Switch to Worktree", enabled: !tab.isBusy && !wt.isPrunable) {
                    tab.switchCheckout(to: wt.path)
                })
            } else {
                entries.append(.item("Checkout") {
                    tab.checkoutBranch(branch.name)
                })
            }
            if branchWorktree == nil && branch.behind > 0 && branch.ahead == 0 {
                entries.append(.item("Fast-Forward '\(branch.name)'", enabled: !tab.isBusy) {
                    tab.fastForwardBranch(branch.name)
                })
            }
            entries.append(.item("Merge into '\(tab.currentBranch)'…") {
                tab.requestMergeCommit(branch.targetOidHex)
            })
            entries.append(.separator)
        }
        entries.append(tab.branchCompareMenuItem(branch))
        if let review = tab.reviewMenuItem(branch) {
            entries.append(review)
        }
        entries.append(.separator)
        entries.append(.item("New Branch…") {
            tab.presentNewBranch(startPoint: branch.name)
        })
        entries.append(.item("New Worktree from Branch…", enabled: !tab.isBusy) {
            tab.presentNewWorktree(source: .localBranch(name: branch.name, isCheckedOut: branchWorktree != nil))
        })
        if let wt = branchWorktree, !wt.isMain {
            entries.append(.item("Remove Worktree…", enabled: !tab.isBusy && tab.canRemoveWorktree(wt)) {
                tab.requestRemoveWorktree(wt)
            })
        }
        if !branch.isHead {
            entries.append(.separator)
            entries.append(.item("Delete…") {
                tab.pendingConfirmation = .deleteBranch(name: branch.name, force: false)
            })
        }
        return entries
    }
}

private struct RemoteBranchRowView: View {
    @ObservedObject var tab: RepoTab
    let branch: BranchInfo
    let displayName: String
    let depth: Int

    var body: some View {
        BranchRowContainer(
            tab: tab,
            branch: branch,
            displayName: displayName,
            depth: depth
        ) {
            [
                .item("Checkout") {
                    tab.checkoutBranch(branch.name)
                },
                tab.branchCompareMenuItem(branch),
            ] + [tab.reviewMenuItem(branch)].compactMap { $0 } + [
                .item("New Branch…") {
                    tab.presentNewBranch(startPoint: branch.name)
                },
                .item("New Worktree from Branch…", enabled: !tab.isBusy) {
                    tab.presentNewWorktree(source: .remoteBranch(name: branch.name))
                },
                .separator,
                .item("Delete '\(branch.name)'…") {
                    tab.pendingConfirmation = .deleteRemoteBranch(name: branch.name)
                },
            ]
        } trailing: {
            EmptyView()
        }
    }
}

/// The geometry of a row's highlight, shared with the drag preview so the two match.
private enum SidebarRowHighlight {
    static let shape = RoundedRectangle(cornerRadius: 6, style: .continuous)
    static let hoverColor = Color.primary.opacity(0.06)
    static let pressColor = Color.primary.opacity(0.12)
    /// How far the highlight extends past the row's content.
    static let horizontalOutset: CGFloat = 6
    static let verticalOutset: CGFloat = 3
}

/// What a sidebar row hands over when it's dragged.
private struct SidebarRowDrag {
    /// Built as each drag starts, so it describes the repository as it is now.
    let payload: @MainActor () -> GitDragPayload?
    let image: @MainActor (_ size: CGSize, _ scale: CGFloat) -> NSImage?
    let ended: @MainActor () -> Void
}

/// Subtle hover and transient press highlight for sidebar rows without interfering
/// with single-click, double-click, right-click, or accessibility containment.
private struct SidebarRowHighlightModifier: ViewModifier {
    let showsPress: Bool
    let drag: SidebarRowDrag?
    @State private var isHovered = false
    @State private var isPressed = false

    private var highlightColor: Color {
        if isPressed {
            return SidebarRowHighlight.pressColor
        }
        if isHovered {
            return SidebarRowHighlight.hoverColor
        }
        return .clear
    }

    func body(content: Content) -> some View {
        content
            .background {
                ZStack {
                    SidebarRowHighlight.shape
                        .fill(highlightColor)
                    if showsPress {
                        PressTrackingBackground(isPressed: $isPressed, drag: drag)
                    }
                }
                .padding(.horizontal, -SidebarRowHighlight.horizontalOutset)
                .padding(.vertical, -SidebarRowHighlight.verticalOutset)
            }
            .animation(.easeOut(duration: 0.12), value: isHovered)
            .animation(.easeOut(duration: 0.12), value: isPressed)
            .onHover { isHovered = $0 }
    }
}

private extension View {
    /// A draggable row needs `showsPress`, whose background view starts the drag.
    func sidebarRowHighlight(showsPress: Bool = true, drag: SidebarRowDrag? = nil) -> some View {
        modifier(SidebarRowHighlightModifier(showsPress: showsPress, drag: drag))
    }
}

/// Tracks left-mouse press state via AppKit event monitoring without adding a SwiftUI gesture,
/// so single-click, double-click, right-click, and accessibility containment are never blocked.
/// It also starts the row's drag. SwiftUI's `.onDrag` slides a cancelled drag back and ignores
/// new drags until that finishes, and it offers no way to turn the animation off.
private struct PressTrackingBackground: NSViewRepresentable {
    @Binding var isPressed: Bool
    let drag: SidebarRowDrag?

    func makeNSView(context: Context) -> PressTrackingNSView {
        let view = PressTrackingNSView()
        updateNSView(view, context: context)
        return view
    }

    func updateNSView(_ view: PressTrackingNSView, context: Context) {
        view.drag = drag
        view.onPressChange = { pressed in
            if isPressed != pressed {
                isPressed = pressed
            }
        }
    }
}

@MainActor
private final class SidebarPressMonitor {
    static let shared = SidebarPressMonitor()

    private let views = NSHashTable<PressTrackingNSView>.weakObjects()
    private var pressedViews = NSHashTable<PressTrackingNSView>.weakObjects()
    private var monitor: Any?
    private var mouseDownLocation = NSPoint.zero
    /// How far the pointer travels before a press becomes a drag.
    private static let dragDistance: CGFloat = 3

    func register(_ view: PressTrackingNSView) {
        views.add(view)
        ensureMonitor()
    }

    func unregister(_ view: PressTrackingNSView) {
        views.remove(view)
        pressedViews.remove(view)
        if views.allObjects.isEmpty, let monitor {
            NSEvent.removeMonitor(monitor)
            self.monitor = nil
        }
    }

    func releaseAll() {
        for view in pressedViews.allObjects {
            view.setPressed(false)
        }
        pressedViews.removeAllObjects()
    }

    private func ensureMonitor() {
        guard monitor == nil else { return }
        monitor = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .leftMouseUp, .leftMouseDragged]) { [weak self] event in
            guard let self else { return event }
            return handle(event)
        }
    }

    /// Returns nil for the event that turned into a drag, so nothing else acts on it.
    private func handle(_ event: NSEvent) -> NSEvent? {
        switch event.type {
        case .leftMouseDown:
            guard !event.modifierFlags.contains(.control) else { return event }
            // A row whose mouse-up never arrived must not be the one the next drag picks up.
            releaseAll()
            mouseDownLocation = event.locationInWindow
            for view in views.allObjects {
                guard let window = view.window, window === event.window, !view.isHiddenOrHasHiddenAncestor else {
                    continue
                }
                let point = view.convert(event.locationInWindow, from: nil)
                if view.bounds.contains(point) {
                    pressedViews.add(view)
                    view.setPressed(true)
                }
            }
        case .leftMouseDragged:
            let distance = hypot(event.locationInWindow.x - mouseDownLocation.x,
                                 event.locationInWindow.y - mouseDownLocation.y)
            if distance >= Self.dragDistance,
               pressedViews.allObjects.contains(where: { $0.beginDrag(with: event) }) {
                // The drag session swallows the mouse-up that would clear the pressed highlight.
                releaseAll()
                return nil
            }
            for view in pressedViews.allObjects {
                guard let window = view.window, window === event.window, !view.isHiddenOrHasHiddenAncestor else {
                    view.setPressed(false)
                    continue
                }
                let point = view.convert(event.locationInWindow, from: nil)
                view.setPressed(view.bounds.contains(point))
            }
        case .leftMouseUp:
            releaseAll()
        default:
            break
        }
        return event
    }
}

private final class PressTrackingNSView: NSView, NSDraggingSource {
    var onPressChange: ((Bool) -> Void)?
    var drag: SidebarRowDrag?
    private var isCurrentlyPressed = false

    override func hitTest(_ point: NSPoint) -> NSView? {
        nil
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if window != nil {
            SidebarPressMonitor.shared.register(self)
        } else {
            setPressed(false)
            SidebarPressMonitor.shared.unregister(self)
        }
    }

    func setPressed(_ pressed: Bool) {
        guard isCurrentlyPressed != pressed else { return }
        isCurrentlyPressed = pressed
        onPressChange?(pressed)
    }

    func beginDrag(with event: NSEvent) -> Bool {
        guard let drag, window === event.window, let data = drag.payload()?.data else { return false }
        let item = NSPasteboardItem()
        item.setData(data, forType: GitDragPayload.pasteboardType)
        let draggingItem = NSDraggingItem(pasteboardWriter: item)
        draggingItem.setDraggingFrame(bounds, contents: drag.image(bounds.size, window?.backingScaleFactor ?? 2))
        let session = beginDraggingSession(with: [draggingItem], event: event, source: self)
        session.animatesToStartingPositionsOnCancelOrFail = false
        return true
    }

    func draggingSession(_: NSDraggingSession,
                         sourceOperationMaskFor context: NSDraggingContext) -> NSDragOperation {
        context == .withinApplication ? .copy : []
    }

    func draggingSession(_: NSDraggingSession, endedAt _: NSPoint, operation _: NSDragOperation) {
        drag?.ended()
        finishPress()
    }

    /// The drag session keeps the mouse-up, which leaves the list and SwiftUI waiting for it, so
    /// they swallow the next click. Queue one far outside the window, so nothing is tapped.
    private func finishPress() {
        guard let window, let mouseUp = NSEvent.mouseEvent(
            with: .leftMouseUp, location: NSPoint(x: -10000, y: -10000), modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber,
            context: nil, eventNumber: 0, clickCount: 1, pressure: 0
        ) else { return }
        NSApp.postEvent(mouseUp, atStart: false)
    }
}
