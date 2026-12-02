import AppKit
import SwiftUI

/// Workspaces-only sidebar: a single clean `WORKSPACES` list + `+` button.
///
/// Every repository always shows at least its default workspace (`slot 0`, main checkout).
/// Switching branches inside a worktree keeps the same workspace card, slot, ports, services,
/// and terminal because workspaces are keyed by canonical worktree path.
struct WorkspacesSidebarView: View {
    @ObservedObject var tab: RepoTab
    @ObservedObject private var reviewTab: ReviewTabModel
    @ObservedObject private var reviewRunner: ReviewRunner

    init(tab: RepoTab) {
        self.tab = tab
        self.reviewTab = tab.reviewTab
        self.reviewRunner = tab.reviewRunner
    }

    private var displayedWorkspaces: [WorkspaceInfo] {
        if !tab.workspaces.isEmpty {
            return tab.workspaces
        }
        // Fallback while the first background workspace load is still in flight.
        return tab.worktrees.enumerated().map { index, wt in
            WorkspaceInfo(
                path: wt.path,
                slot: wt.isMain ? 0 : UInt32(index),
                name: wt.path.folderName,
                label: nil,
                branch: wt.branch,
                headOidHex: wt.headOidHex,
                isMain: wt.isMain,
                isDetached: wt.isDetached,
                isLocked: wt.isLocked,
                lockReason: wt.lockReason,
                isPrunable: wt.isPrunable,
                dirtyCount: wt.dirtyCount,
                ports: [],
                env: []
            )
        }
    }

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider()
            ScrollView {
                LazyVStack(spacing: 3) {
                    ForEach(displayedWorkspaces, id: \.path) { workspace in
                        let isSelected = workspace.path == tab.activeCheckoutPath
                        WorkspaceCardView(
                            workspace: workspace,
                            defaultLabel: tab.defaultWorkspaceLabel(for: workspace),
                            isSelected: isSelected,
                            attention: tab.effectiveAttention(for: workspace),
                            runtime: tab.runtimeState(for: workspace.path),
                            reviewBadge: tab.reviewBadge(for: workspace),
                            onSelect: { tab.switchCheckout(to: workspace.path) },
                            onToggleServices: { tab.toggleWorkspaceServices(for: workspace.path) },
                            onOpenPort: { url in
                                guard WorkspaceURLPolicy.isAllowedWebURL(url) else { return }
                                NSWorkspace.shared.open(url)
                            }
                        )
                        .contextMenu {
                            contextMenuItems(for: workspace)
                        }
                    }
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 8)
            }
        }
        .frame(minWidth: 210)
        .background(Color(nsColor: .windowBackgroundColor))
    }

    private var header: some View {
        HStack(spacing: 6) {
            Text("WORKSPACES")
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(.secondary)
                .tracking(0.5)

            Spacer()

            if tab.canPruneWorktrees {
                Button {
                    tab.pruneWorktrees()
                } label: {
                    Image(systemName: "trash")
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                        .frame(width: 22, height: 22)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help("Prune missing workspaces")
                .accessibilityLabel("Prune Missing Workspaces")
            }

            Button {
                tab.presentNewWorktree(source: .head)
            } label: {
                Image(systemName: "plus")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(.secondary)
                    .frame(width: 22, height: 22)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(tab.isBusy || tab.headCommitOid == nil)
            .help(tab.headCommitOid == nil ? "Create an initial commit before adding a workspace" : "New Workspace")
            .accessibilityLabel("New Workspace")
            .accessibilityIdentifier("sidebar-new-workspace")
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
    }

    @ViewBuilder
    private func contextMenuItems(for workspace: WorkspaceInfo) -> some View {
        let wt = tab.worktreeInfo(for: workspace)

        if workspace.path != tab.activeCheckoutPath, !workspace.isPrunable {
            Button("Switch to Workspace") {
                tab.switchCheckout(to: workspace.path)
            }
        }

        if !workspace.isPrunable {
            Button("Open Terminal") {
                if workspace.path != tab.activeCheckoutPath {
                    tab.switchCheckout(to: workspace.path)
                }
                tab.openTerminalTab()
            }
            Button("Reveal in Finder") {
                NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: workspace.path)])
            }
            Button("Copy Path") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(workspace.path, forType: .string)
            }

            Divider()
            Menu("Rename") {
                Button("Rename Label…") {
                    tab.activeSheet = .renameWorkspace(.label(workspace))
                }
                .disabled(tab.isBusy)

                if let branch = workspace.branch, !branch.isEmpty {
                    Button("Rename Branch…") {
                        tab.activeSheet = .renameWorkspace(.branch(workspace, currentBranch: branch))
                    }
                    .disabled(tab.isBusy)
                }

                if !workspace.isMain {
                    Button("Rename Folder…") {
                        tab.activeSheet = .renameWorkspace(.folder(workspace))
                    }
                    .disabled(tab.isBusy || workspace.isLocked)
                }
            }
        }

        if workspace.path == tab.activeCheckoutPath {
            let localBranches = tab.branches.filter { !$0.isRemote }
            if !localBranches.isEmpty {
                let checkedOutElsewhere = Set(
                    tab.worktrees
                        .filter { $0.path != workspace.path }
                        .compactMap(\.branch)
                )
                Divider()
                Menu("Switch Branch") {
                    ForEach(localBranches, id: \.fullRef) { branch in
                        let inOtherWorktree = checkedOutElsewhere.contains(branch.name)
                        Button {
                            tab.checkoutBranch(branch.name)
                        } label: {
                            if branch.name == workspace.branch {
                                Label(branch.name, systemImage: "checkmark")
                            } else if inOtherWorktree {
                                Text("\(branch.name) (in another workspace)")
                            } else {
                                Text(branch.name)
                            }
                        }
                        .disabled(branch.name == workspace.branch || inOtherWorktree || tab.isBusy)
                    }
                }
            }
        }

        if !workspace.isMain {
            Divider()
            if workspace.isLocked {
                Button("Unlock Workspace") {
                    tab.unlockWorktree(workspace.path)
                }
                .disabled(tab.isBusy)
            } else if !workspace.isPrunable {
                Button("Lock Workspace") {
                    tab.lockWorktree(workspace.path)
                }
                .disabled(tab.isBusy)
            }

            Button("Remove Workspace…", role: .destructive) {
                tab.requestRemoveWorktree(wt)
            }
            .disabled(!tab.canRemoveWorktree(wt))
        }
    }
}
