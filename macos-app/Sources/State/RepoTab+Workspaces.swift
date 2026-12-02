import Foundation

/// Attention ring state shown on the left of each workspace card.
enum WorkspaceAttentionState: Equatable {
    case idle
    /// `◌` — OSC 9;4 progress or an active AI review run.
    case working(progress: Double?)
    /// `◉` — OSC 9/99/777 terminal notification waiting for user input.
    case waitingForInput(message: String?)
}

/// A live listening TCP port associated with a workspace (either a configured service or an
/// auto-detected dev server from workspace descendant PIDs).
struct LiveServicePort: Identifiable, Equatable {
    var id: String { "\(serviceName):\(port)" }
    let serviceName: String
    let port: UInt16
    let url: URL?
    let isDetected: Bool
}

/// Live UI/runtime state for a single workspace, keyed by canonical worktree path.
struct WorkspaceRuntimeState: Equatable {
    var attention: WorkspaceAttentionState = .idle
    var subtitle: String?
    var isRunningServices = false
    var livePorts: [LiveServicePort] = []
    var hasConfiguredServices = false
    var requiresConfigTrust = false
}

/// Compact review pill shown on the right of a workspace card when non-zero / ready.
enum WorkspaceReviewBadge: Equatable {
    case openComments(UInt32)
    case ready
}

/// Validates web URLs opened from clickable workspace port pills.
enum WorkspaceURLPolicy {
    static func isAllowedWebURL(_ url: URL) -> Bool {
        guard let scheme = url.scheme?.lowercased(),
              scheme == "http" || scheme == "https",
              let host = url.host,
              !host.isEmpty
        else { return false }
        return true
    }
}

extension RepoTab {
    /// Removes runtime state entries for worktrees that no longer exist in `activePaths`.
    func pruneWorkspaceRuntimeState(keeping activePaths: Set<String>) {
        let staleKeys = workspaceRuntimeByPath.keys.filter { !activePaths.contains($0) }
        for key in staleKeys {
            workspaceRuntimeByPath.removeValue(forKey: key)
        }
    }

    /// Returns the runtime state for a workspace path (keyed by canonical worktree path).
    func runtimeState(for path: String) -> WorkspaceRuntimeState {
        workspaceRuntimeByPath[Self.canonicalPath(for: path)] ?? WorkspaceRuntimeState()
    }

    /// Updates the runtime state for a workspace path in place.
    func updateRuntimeState(for path: String, _ mutate: (inout WorkspaceRuntimeState) -> Void) {
        let key = Self.canonicalPath(for: path)
        var current = workspaceRuntimeByPath[key] ?? WorkspaceRuntimeState()
        let before = current
        mutate(&current)
        if current != before {
            workspaceRuntimeByPath[key] = current
        }
    }

    /// Returns the active workspace entry for this tab's current checkout, if loaded.
    var activeWorkspace: WorkspaceInfo? {
        workspaces.first { $0.path == activeCheckoutPath }
    }

    /// Best-effort default branch name for this repository (`main` or `master`).
    var defaultMainBranchName: String? {
        let localNames = Set(branches.filter { !$0.isRemote }.map(\.name))
        if localNames.contains("main") { return "main" }
        if localNames.contains("master") { return "master" }
        let remoteNames = Set(branches.filter(\.isRemote).map(\.name))
        if remoteNames.contains("origin/main") { return "main" }
        if remoteNames.contains("origin/master") { return "master" }
        return nil
    }

    /// Default label shown when a workspace has no user-defined custom label.
    /// For the primary checkout (`slot 0`), defaults to the repo's main branch name.
    func defaultWorkspaceLabel(for workspace: WorkspaceInfo) -> String {
        guard workspace.isMain else {
            return "slot \(workspace.slot)"
        }
        return defaultMainBranchName ?? workspace.branch ?? "detached"
    }

    /// Returns a review badge for `workspace` only when there are open review comments or a
    /// completed review with zero open comments (Ready).
    func reviewBadge(for workspace: WorkspaceInfo) -> WorkspaceReviewBadge? {
        guard let branch = workspace.branch, !branch.isEmpty else { return nil }
        guard let summary = reviewTab.allSummaries.first(where: {
            $0.state == .active && $0.branch == branch
        }) else {
            return nil
        }
        if summary.openComments > 0 {
            return .openComments(summary.openComments)
        }
        if reviewTab.readyReviewIDs.contains(summary.id) {
            return .ready
        }
        return nil
    }

    /// True when an AI review run is currently active for `workspace`'s checked-out branch.
    func hasActiveReviewRun(for workspace: WorkspaceInfo) -> Bool {
        guard let branch = workspace.branch, !branch.isEmpty else { return false }
        let matchingIDs = Set(
            reviewTab.allSummaries
                .filter { $0.state == .active && $0.branch == branch }
                .map(\.id)
        )
        guard !matchingIDs.isEmpty else { return false }
        return reviewRunner.active.keys.contains(where: { key in
            key.repository == commonDir && matchingIDs.contains(key.reviewID)
        })
    }

    /// Effective attention state for a workspace card, combining terminal OSC signals and
    /// active AI review runs.
    func effectiveAttention(for workspace: WorkspaceInfo) -> WorkspaceAttentionState {
        let runtime = runtimeState(for: workspace.path)
        switch runtime.attention {
        case .waitingForInput:
            return runtime.attention
        case .working:
            return runtime.attention
        case .idle:
            return hasActiveReviewRun(for: workspace) ? .working(progress: nil) : .idle
        }
    }

    /// Converts a `WorkspaceInfo` to its corresponding `WorktreeInfo` for existing removal/lock flows.
    func worktreeInfo(for workspace: WorkspaceInfo) -> WorktreeInfo {
        WorktreeInfo(
            path: workspace.path,
            branch: workspace.branch,
            headOidHex: workspace.headOidHex,
            isMain: workspace.isMain,
            isDetached: workspace.isDetached,
            isLocked: workspace.isLocked,
            lockReason: workspace.lockReason,
            isPrunable: workspace.isPrunable,
            dirtyCount: workspace.dirtyCount
        )
    }

    /// Opens the bottom pane's `Terminal` tab (uncollapsing the bottom pane if needed).
    /// Because `Terminal` only lives under Working Changes, any commit or compare selection is
    /// cleared first so the tab is visible.
    func openTerminalTab(defaults: UserDefaults = .standard) {
        if compareState.isActive {
            closeCompare()
        }
        if selectedCommit != nil || !selectedCommits.isEmpty {
            selectCommit(nil)
        }
        reviewTab.leave()
        isTerminalTabSelected = true
        requestTerminalFocus()
        defaults.set(false, forKey: BottomPanelDefaults.collapsedKey)
    }

    /// Leaves the `Terminal` tab without touching other bottom-pane selections.
    func leaveTerminalTab() {
        isTerminalTabSelected = false
        terminalFocusToken = nil
    }

    /// Requests AppKit keyboard focus for the active workspace's focused terminal pane.
    func requestTerminalFocus() {
        terminalFocusToken = UUID()
    }

    /// Clears a pending terminal focus request if it still matches `token`.
    /// Returns `true` when `token` was active and consumed, or `false` if it was already
    /// canceled, superseded, or consumed.
    @discardableResult
    func consumeTerminalFocus(_ token: UUID) -> Bool {
        guard terminalFocusToken == token else { return false }
        terminalFocusToken = nil
        return true
    }

    /// Maps terminal OSC 7 / 9 / 9;4 / 99 / 777 events into the workspace card's attention ring
    /// and muted subtitle.
    func handleTerminalOSCEvent(_ event: TerminalOSCEvent, for worktreePath: String) {
        updateRuntimeState(for: worktreePath) { state in
            switch event {
            case let .notification(title, body):
                let snippet = title.map { "\($0): \(body)" } ?? body
                state.attention = .waitingForInput(message: snippet)
                state.subtitle = snippet
            case let .progress(progState, percent):
                switch progState {
                case 0:
                    if case .working = state.attention {
                        state.attention = .idle
                    }
                case 2:
                    state.attention = .waitingForInput(message: "Task failed")
                default:
                    let normalized = percent.map { min(1.0, max(0.0, Double($0) / 100.0)) }
                    state.attention = .working(progress: normalized)
                }
            case let .workingDirectory(path):
                let folder = URL(fileURLWithPath: path).lastPathComponent
                if !folder.isEmpty, state.attention == .idle {
                    state.subtitle = folder
                }
            }
        }
    }

    /// Clears a terminal `waitingForInput` attention ring once the user focuses or sends input.
    func clearTerminalAttention(for worktreePath: String) {
        updateRuntimeState(for: worktreePath) { state in
            if case .waitingForInput = state.attention {
                state.attention = .idle
            }
        }
    }

    /// Toggles configured services for `worktreePath` via the multi-service runner.
    func toggleWorkspaceServices(for worktreePath: String) {
        WorkspaceServiceRunner.shared.toggleServices(for: worktreePath, in: self)
    }

    /// Sets or clears a custom display label for `worktreePath` (persisted in `workspaces.json`).
    func setWorkspaceLabel(_ label: String?, for worktreePath: String) {
        performMutation({ session in
            try session.setWorkspaceLabel(worktreePath: worktreePath, label: label)
        })
    }

    /// Renames a local branch (`git branch -m`), optionally moving the linked worktree folder on
    /// disk (`git worktree move`) to match the new branch name in the same operation.
    func renameWorkspaceBranch(
        from oldName: String,
        to newName: String,
        alsoMoveWorktreeFrom oldPath: String? = nil,
        to newPath: String? = nil
    ) {
        guard let oldPath, let newPath, oldPath != newPath else {
            performMutation({ session in
                try session.renameBranch(oldName: oldName, newName: newName)
            })
            return
        }

        let oldCanonical = Self.canonicalPath(for: oldPath)
        let wasActive = (oldCanonical == activeCheckoutPath)
        let stopCleanup = WorkspaceServiceRunner.shared.prepareStopCleanup(
            for: oldCanonical,
            in: self,
            runTeardown: false,
            synchronous: false
        )
        WorkspaceTerminalStore.shared.closeDeck(for: oldCanonical)

        let movedPathBox = SendableBox<String?>(nil)
        let nextSessionBox = SendableBox<RepoSession?>(nil)
        performMutation({ session in
            // Execute prepared service teardown BEFORE the throwing branch rename so a failed
            // rename can never leave services stuck in `.stopping`.
            stopCleanup?()
            // Fail fast before mutating Git refs if the destination folder already exists.
            if FileManager.default.fileExists(atPath: newPath) {
                throw GitCraftError.Message(msg: "Destination folder already exists: \(newPath)")
            }
            try session.renameBranch(oldName: oldName, newName: newName)
            let movedPath: String
            do {
                movedPath = try session.moveWorktree(path: oldPath, newPath: newPath)
            } catch {
                // Roll back the branch rename (and its local review branch sync) so a failed
                // worktree move never leaves partially committed state behind.
                try? session.renameBranch(oldName: newName, newName: oldName)
                throw error
            }
            movedPathBox.value = movedPath
            if wasActive {
                nextSessionBox.value = try RepoSession(path: movedPath)
            }
        }, onSuccess: { [weak self] in
            guard let self, let movedPath = movedPathBox.value else { return }
            let newCanonical = Self.canonicalPath(for: movedPath)
            if let oldRuntime = self.workspaceRuntimeByPath.removeValue(forKey: oldCanonical) {
                self.workspaceRuntimeByPath[newCanonical] = oldRuntime
            }
            if wasActive, let next = nextSessionBox.value {
                self.switchCheckout(to: newCanonical, using: next)
            } else {
                self.refreshWorktrees()
            }
        })
    }

    /// Moves/renames a linked worktree folder on disk (`git worktree move`), stopping any running
    /// services and terminals in the old folder first and switching the active checkout if needed.
    func moveWorkspaceFolder(from oldPath: String, to newPath: String) {
        let oldCanonical = Self.canonicalPath(for: oldPath)
        let wasActive = (oldCanonical == activeCheckoutPath)
        let stopCleanup = WorkspaceServiceRunner.shared.prepareStopCleanup(
            for: oldCanonical,
            in: self,
            runTeardown: false,
            synchronous: false
        )
        WorkspaceTerminalStore.shared.closeDeck(for: oldCanonical)

        let movedPathBox = SendableBox<String?>(nil)
        let nextSessionBox = SendableBox<RepoSession?>(nil)
        performMutation({ session in
            stopCleanup?()
            let movedPath = try session.moveWorktree(path: oldPath, newPath: newPath)
            movedPathBox.value = movedPath
            if wasActive {
                nextSessionBox.value = try RepoSession(path: movedPath)
            }
        }, onSuccess: { [weak self] in
            guard let self, let movedPath = movedPathBox.value else { return }
            let newCanonical = Self.canonicalPath(for: movedPath)
            if let oldRuntime = self.workspaceRuntimeByPath.removeValue(forKey: oldCanonical) {
                self.workspaceRuntimeByPath[newCanonical] = oldRuntime
            }
            if wasActive, let next = nextSessionBox.value {
                self.switchCheckout(to: newCanonical, using: next)
            } else {
                self.refreshWorktrees()
            }
        })
    }
}
