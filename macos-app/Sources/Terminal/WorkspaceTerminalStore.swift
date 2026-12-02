import Foundation

enum TerminalSplitAxis: Equatable {
    case horizontal
    case vertical
}

/// Binary split tree of PTY panes inside a single terminal sub-tab.
/// Supports arbitrary nested horizontal (`HSplitView`) and vertical (`VSplitView`) splits.
@MainActor
indirect enum TerminalSplitNode {
    case leaf(PTYSession)
    case split(id: UUID, axis: TerminalSplitAxis, first: TerminalSplitNode, second: TerminalSplitNode)

    var allSessions: [PTYSession] {
        switch self {
        case let .leaf(session):
            return [session]
        case let .split(_, _, first, second):
            return first.allSessions + second.allSessions
        }
    }

    var paneCount: Int {
        switch self {
        case .leaf:
            return 1
        case let .split(_, _, first, second):
            return first.paneCount + second.paneCount
        }
    }

    var firstSession: PTYSession {
        switch self {
        case let .leaf(session):
            return session
        case let .split(_, _, first, _):
            return first.firstSession
        }
    }

    func session(withID id: UUID) -> PTYSession? {
        switch self {
        case let .leaf(session):
            return session.id == id ? session : nil
        case let .split(_, _, first, second):
            return first.session(withID: id) ?? second.session(withID: id)
        }
    }

    func splitting(
        _ targetSessionID: UUID,
        axis: TerminalSplitAxis,
        with newSession: PTYSession
    ) -> (node: TerminalSplitNode, didSplit: Bool) {
        switch self {
        case let .leaf(session):
            if session.id == targetSessionID {
                return (
                    .split(id: UUID(), axis: axis, first: .leaf(session), second: .leaf(newSession)),
                    true
                )
            }
            return (self, false)
        case let .split(id, existingAxis, first, second):
            let left = first.splitting(targetSessionID, axis: axis, with: newSession)
            if left.didSplit {
                return (.split(id: id, axis: existingAxis, first: left.node, second: second), true)
            }
            let right = second.splitting(targetSessionID, axis: axis, with: newSession)
            if right.didSplit {
                return (.split(id: id, axis: existingAxis, first: first, second: right.node), true)
            }
            return (self, false)
        }
    }

    func removing(_ targetSessionID: UUID) -> (node: TerminalSplitNode?, removed: PTYSession?) {
        switch self {
        case let .leaf(session):
            if session.id == targetSessionID {
                return (nil, session)
            }
            return (self, nil)
        case let .split(id, axis, first, second):
            let left = first.removing(targetSessionID)
            if let removed = left.removed {
                if let remainingFirst = left.node {
                    return (.split(id: id, axis: axis, first: remainingFirst, second: second), removed)
                }
                return (second, removed)
            }
            let right = second.removing(targetSessionID)
            if let removed = right.removed {
                if let remainingSecond = right.node {
                    return (.split(id: id, axis: axis, first: first, second: remainingSecond), removed)
                }
                return (first, removed)
            }
            return (self, nil)
        }
    }

    func replacing(
        _ targetSessionID: UUID,
        with replacement: PTYSession
    ) -> (node: TerminalSplitNode, replaced: PTYSession?) {
        switch self {
        case let .leaf(session):
            if session.id == targetSessionID {
                return (.leaf(replacement), session)
            }
            return (self, nil)
        case let .split(id, axis, first, second):
            let left = first.replacing(targetSessionID, with: replacement)
            if let replaced = left.replaced {
                return (.split(id: id, axis: axis, first: left.node, second: second), replaced)
            }
            let right = second.replacing(targetSessionID, with: replacement)
            if let replaced = right.replaced {
                return (.split(id: id, axis: axis, first: first, second: right.node), replaced)
            }
            return (self, nil)
        }
    }

    func swappingSibling(of targetSessionID: UUID) -> (node: TerminalSplitNode, didSwap: Bool) {
        switch self {
        case .leaf:
            return (self, false)
        case let .split(id, axis, first, second):
            if case let .leaf(s) = first, s.id == targetSessionID {
                return (.split(id: id, axis: axis, first: second, second: first), true)
            }
            if case let .leaf(s) = second, s.id == targetSessionID {
                return (.split(id: id, axis: axis, first: second, second: first), true)
            }
            let left = first.swappingSibling(of: targetSessionID)
            if left.didSwap {
                return (.split(id: id, axis: axis, first: left.node, second: second), true)
            }
            let right = second.swappingSibling(of: targetSessionID)
            if right.didSwap {
                return (.split(id: id, axis: axis, first: first, second: right.node), true)
            }
            return (self, false)
        }
    }
}

/// One sub-tab inside a workspace's `Terminal` bottom pane, supporting arbitrarily nested split panes.
@MainActor
final class WorkspaceTerminalTab: ObservableObject, Identifiable {
    let id = UUID()
    @Published var title: String
    @Published var root: TerminalSplitNode
    /// Tracks which PTY pane was last focused so Send to Terminal and toolbar actions route there.
    @Published var focusedSessionID: UUID

    init(title: String, primary: PTYSession) {
        self.title = title
        self.root = .leaf(primary)
        self.focusedSessionID = primary.id
    }

    var primary: PTYSession { root.firstSession }
    var paneCount: Int { root.paneCount }
    var isSplit: Bool { paneCount > 1 }

    var focusedSession: PTYSession {
        root.session(withID: focusedSessionID) ?? root.firstSession
    }

    var activeSessions: [PTYSession] {
        root.allSessions
    }

    /// Splits the target pane (defaulting to the focused pane) along `axis` with `newSession`.
    @discardableResult
    func splitPane(
        _ targetSessionID: UUID? = nil,
        axis: TerminalSplitAxis,
        with newSession: PTYSession
    ) -> Bool {
        let targetID = targetSessionID ?? focusedSession.id
        let result = root.splitting(targetID, axis: axis, with: newSession)
        guard result.didSplit else { return false }
        root = result.node
        focusedSessionID = newSession.id
        return true
    }

    /// Swaps the target pane with its immediate sibling in the split tree while preserving focus.
    func swapSibling(of targetSessionID: UUID? = nil) {
        let targetID = targetSessionID ?? focusedSession.id
        let result = root.swappingSibling(of: targetID)
        if result.didSwap {
            root = result.node
        }
    }

    /// Closes a specific pane in a split tab. Returns `true` if the pane was closed and the
    /// remaining tree collapsed cleanly, or `false` if this tab has only one pane.
    @discardableResult
    func closePane(_ sessionID: UUID) -> Bool {
        guard isSplit else { return false }
        let result = root.removing(sessionID)
        guard let remaining = result.node, let removed = result.removed else { return false }
        removed.terminate()
        root = remaining
        if focusedSessionID == sessionID {
            focusedSessionID = remaining.firstSession.id
        }
        return true
    }

    /// Replaces a single pane in-place and returns the old session (caller should terminate it).
    func replacePane(_ sessionID: UUID, with replacement: PTYSession) -> PTYSession? {
        let result = root.replacing(sessionID, with: replacement)
        guard let replaced = result.replaced else { return nil }
        root = result.node
        if focusedSessionID == sessionID {
            focusedSessionID = replacement.id
        }
        return replaced
    }

    func terminateAll(synchronous: Bool = false) {
        for session in root.allSessions {
            session.terminate(synchronous: synchronous)
        }
    }
}

/// Persistent collection of terminal sub-tabs belonging to one workspace (keyed by canonical
/// worktree path). Kept alive in the background when switching workspaces.
@MainActor
final class WorkspaceTerminalDeck: ObservableObject {
    let worktreePath: String
    @Published private(set) var tabs: [WorkspaceTerminalTab] = []
    @Published var selectedTabID: UUID?

    var selectedTab: WorkspaceTerminalTab? {
        tabs.first { $0.id == selectedTabID } ?? tabs.first
    }

    init(worktreePath: String) {
        self.worktreePath = worktreePath
    }

    @discardableResult
    func addTab(
        title: String? = nil,
        workspaceEnv: [EnvVar],
        initialCommand: String? = nil,
        onOSCEvent: @escaping (TerminalOSCEvent) -> Void
    ) -> WorkspaceTerminalTab {
        let index = tabs.count + 1
        let tabTitle = title ?? (index == 1 ? "Shell" : "Shell \(index)")
        let session = PTYSession(worktreePath: worktreePath, title: tabTitle, preferGhostty: true)
        session.onOSCEvent = onOSCEvent
        session.start(workspaceEnv: workspaceEnv, initialCommand: initialCommand)
        let tab = WorkspaceTerminalTab(title: tabTitle, primary: session)
        tabs.append(tab)
        selectedTabID = tab.id
        return tab
    }

    /// Splits `sessionID` (or the tab's focused pane if nil) along `axis`, creating a new PTY pane.
    func splitPane(
        _ sessionID: UUID? = nil,
        in tabID: UUID,
        axis: TerminalSplitAxis,
        workspaceEnv: [EnvVar],
        onOSCEvent: @escaping (TerminalOSCEvent) -> Void
    ) {
        guard let tab = tabs.first(where: { $0.id == tabID }) else { return }
        let nextIndex = tab.paneCount + 1
        let splitSession = PTYSession(worktreePath: worktreePath, title: "\(tab.title) \(nextIndex)", preferGhostty: true)
        splitSession.onOSCEvent = onOSCEvent
        splitSession.start(workspaceEnv: workspaceEnv)
        tab.splitPane(sessionID, axis: axis, with: splitSession)
    }

    /// True when closing a pane in `tabID` is allowed (either the tab is split or another tab exists).
    func canClosePane(in tabID: UUID) -> Bool {
        guard let tab = tabs.first(where: { $0.id == tabID }) else { return false }
        return tab.isSplit || tabs.count > 1
    }

    /// Closes a specific pane in `tabID`: if the tab is split, closes just that pane and collapses
    /// its parent split node; otherwise closes the tab when multiple tabs exist.
    func closePane(_ sessionID: UUID, in tabID: UUID) {
        guard let tab = tabs.first(where: { $0.id == tabID }) else { return }
        if tab.closePane(sessionID) {
            return
        }
        if tabs.count > 1 {
            closeTab(tabID)
        }
    }

    /// Terminates and replaces a single pane's PTY session in-place.
    func restartPane(
        _ sessionID: UUID,
        in tabID: UUID,
        workspaceEnv: [EnvVar],
        onOSCEvent: @escaping (TerminalOSCEvent) -> Void
    ) {
        guard let tab = tabs.first(where: { $0.id == tabID }),
              let existing = tab.root.session(withID: sessionID)
        else { return }
        let fresh = PTYSession(worktreePath: worktreePath, title: existing.title, preferGhostty: true)
        fresh.onOSCEvent = onOSCEvent
        fresh.start(workspaceEnv: workspaceEnv)
        if let old = tab.replacePane(sessionID, with: fresh) {
            old.terminate()
        } else {
            fresh.terminate()
        }
    }

    func closeTab(_ tabID: UUID) {
        guard let idx = tabs.firstIndex(where: { $0.id == tabID }) else { return }
        let removed = tabs.remove(at: idx)
        removed.terminateAll()
        if selectedTabID == tabID {
            selectedTabID = tabs.last?.id
        }
    }

    /// Rebinds every session's OSC callback in this deck to `onOSCEvent` (for reopened repos).
    func rebindOSCHandler(_ onOSCEvent: @escaping (TerminalOSCEvent) -> Void) {
        for tab in tabs {
            for session in tab.activeSessions {
                session.onOSCEvent = onOSCEvent
            }
        }
    }

    func terminateAll(synchronous: Bool = false) {
        for tab in tabs {
            tab.terminateAll(synchronous: synchronous)
        }
        tabs.removeAll()
        selectedTabID = nil
    }
}

/// Manages lazy-created, persistent per-workspace terminals across the app, keyed by canonical
/// worktree path so switching workspaces or branches inside a worktree never kills running PTYs.
@MainActor
final class WorkspaceTerminalStore: ObservableObject {
    static let shared = WorkspaceTerminalStore()

    @Published private(set) var decksByPath: [String: WorkspaceTerminalDeck] = [:]

    /// Fetches fresh workspace env and config OFF the main actor so opening or splitting a
    /// terminal never blocks the UI while a background sidebar refresh holds the workspace lock.
    /// Strict errors (e.g. port allocation failure) are propagated rather than masked with stale data.
    private nonisolated static func loadWorkspaceLaunchContext(
        for canonicalPath: String,
        session: RepoSession
    ) async throws -> (env: [EnvVar], config: WorkspaceConfig) {
        try await Task.detached(priority: .userInitiated) {
            let env = try session.workspaceEnv(worktreePath: canonicalPath)
            let config = try session.getWorkspaceConfig(worktreePath: canonicalPath)
            return (env, config)
        }.value
    }

    private nonisolated static func loadWorkspaceEnv(
        for canonicalPath: String,
        session: RepoSession
    ) async throws -> [EnvVar] {
        try await Task.detached(priority: .userInitiated) {
            try session.workspaceEnv(worktreePath: canonicalPath)
        }.value
    }

    /// Returns the existing deck for `worktreePath`, or lazily creates one with an initial
    /// terminal sub-tab (running trusted `default_command` if configured) after loading workspace
    /// metadata asynchronously off the main actor. On strict error, reports the error and aborts.
    @discardableResult
    func ensureDeck(for worktreePath: String, in tab: RepoTab) async -> WorkspaceTerminalDeck? {
        let key = RepoTab.canonicalPath(for: worktreePath)
        let oscHandler: (TerminalOSCEvent) -> Void = { [weak tab] event in
            tab?.handleTerminalOSCEvent(event, for: key)
        }
        if let existing = decksByPath[key], !existing.tabs.isEmpty {
            existing.rebindOSCHandler(oscHandler)
            WorkspaceServiceRunner.shared.ensurePortPolling(for: key, in: tab)
            return existing
        }
        let session = tab.session
        let context: (env: [EnvVar], config: WorkspaceConfig)
        do {
            context = try await Self.loadWorkspaceLaunchContext(for: key, session: session)
        } catch {
            tab.showError(error)
            return nil
        }

        // Re-check after await in case another caller created the deck concurrently.
        if let existing = decksByPath[key], !existing.tabs.isEmpty {
            existing.rebindOSCHandler(oscHandler)
            WorkspaceServiceRunner.shared.ensurePortPolling(for: key, in: tab)
            return existing
        }

        let deck = decksByPath[key] ?? WorkspaceTerminalDeck(worktreePath: key)
        let cfg = context.config
        let initialCmd = Self.trustedDefaultCommand(from: cfg)
        // If the repo defines a `default_command` that isn't trusted yet, surface the trust sheet
        // so the user can approve and launch it even when no services are configured.
        if cfg.requiresTrust, cfg.defaultCommand != nil, tab.activeSheet == nil {
            tab.activeSheet = .trustWorkspaceConfig(worktreePath: key, config: cfg, launchTerminalCommand: true)
        }
        deck.addTab(
            workspaceEnv: context.env,
            initialCommand: initialCmd,
            onOSCEvent: oscHandler
        )
        decksByPath[key] = deck
        WorkspaceServiceRunner.shared.ensurePortPolling(for: key, in: tab)
        return deck
    }

    /// Adds a new shell sub-tab to `worktreePath`'s deck after fetching workspace env off the main actor.
    func addTab(for worktreePath: String, in tab: RepoTab) async {
        let key = RepoTab.canonicalPath(for: worktreePath)
        let session = tab.session
        do {
            let env = try await Self.loadWorkspaceEnv(for: key, session: session)
            let deck = decksByPath[key] ?? {
                let created = WorkspaceTerminalDeck(worktreePath: key)
                decksByPath[key] = created
                return created
            }()
            deck.addTab(workspaceEnv: env) { [weak tab] event in
                tab?.handleTerminalOSCEvent(event, for: key)
            }
            WorkspaceServiceRunner.shared.ensurePortPolling(for: key, in: tab)
        } catch {
            tab.showError(error)
        }
    }

    /// Splits a pane in `tabID` along `axis` after fetching workspace env off the main actor.
    func splitPane(
        _ sessionID: UUID?,
        in tabID: UUID,
        for worktreePath: String,
        axis: TerminalSplitAxis,
        in tab: RepoTab
    ) async {
        let key = RepoTab.canonicalPath(for: worktreePath)
        let session = tab.session
        do {
            let env = try await Self.loadWorkspaceEnv(for: key, session: session)
            guard let deck = decksByPath[key] else { return }
            deck.splitPane(sessionID, in: tabID, axis: axis, workspaceEnv: env) { [weak tab] event in
                tab?.handleTerminalOSCEvent(event, for: key)
            }
            WorkspaceServiceRunner.shared.ensurePortPolling(for: key, in: tab)
        } catch {
            tab.showError(error)
        }
    }

    /// Restarts a single pane in-place after fetching workspace env off the main actor.
    func restartPane(
        _ sessionID: UUID,
        in tabID: UUID,
        for worktreePath: String,
        in tab: RepoTab
    ) async {
        let key = RepoTab.canonicalPath(for: worktreePath)
        let session = tab.session
        do {
            let env = try await Self.loadWorkspaceEnv(for: key, session: session)
            guard let deck = decksByPath[key] else { return }
            deck.restartPane(sessionID, in: tabID, workspaceEnv: env) { [weak tab] event in
                tab?.handleTerminalOSCEvent(event, for: key)
            }
            WorkspaceServiceRunner.shared.ensurePortPolling(for: key, in: tab)
        } catch {
            tab.showError(error)
        }
    }

    /// Launches a newly trusted `default_command` in a fresh tab of `worktreePath`'s deck.
    func launchTrustedDefaultCommand(for worktreePath: String, in tab: RepoTab) {
        let key = RepoTab.canonicalPath(for: worktreePath)
        let session = tab.session
        Task { @MainActor [weak tab] in
            guard let tab else { return }
            do {
                let context = try await Self.loadWorkspaceLaunchContext(for: key, session: session)
                guard let cmd = Self.trustedDefaultCommand(from: context.config) else { return }
                let deck = self.decksByPath[key] ?? {
                    let created = WorkspaceTerminalDeck(worktreePath: key)
                    self.decksByPath[key] = created
                    return created
                }()
                deck.addTab(
                    title: cmd.split(separator: " ").first.map(String.init) ?? "Command",
                    workspaceEnv: context.env,
                    initialCommand: cmd,
                    onOSCEvent: { [weak tab] event in
                        tab?.handleTerminalOSCEvent(event, for: key)
                    }
                )
                WorkspaceServiceRunner.shared.ensurePortPolling(for: key, in: tab)
            } catch {
                tab.showError(error)
            }
        }
    }

    /// Sends bracketed-paste text to the workspace's focused terminal pane (lazily creating a
    /// live session if none exists or if the focused session has already exited). Returns `true`
    /// if pasted, `false` if refused because `CSI ?2004h` is not enabled, or `nil` if workspace
    /// environment allocation failed (error already reported to `tab`).
    @discardableResult
    func sendToTerminal(
        _ text: String,
        for worktreePath: String,
        in tab: RepoTab,
        pressEnter: Bool = false
    ) async -> Bool? {
        let key = RepoTab.canonicalPath(for: worktreePath)
        guard let deck = await ensureDeck(for: key, in: tab) else { return nil }
        let targetSession: PTYSession
        if let focused = deck.selectedTab?.focusedSession, focused.isRunning {
            targetSession = focused
        } else {
            let session = tab.session
            do {
                let env = try await Self.loadWorkspaceEnv(for: key, session: session)
                let created = deck.addTab(
                    workspaceEnv: env,
                    onOSCEvent: { [weak tab] event in
                        tab?.handleTerminalOSCEvent(event, for: key)
                    }
                )
                WorkspaceServiceRunner.shared.ensurePortPolling(for: key, in: tab)
                targetSession = created.primary
            } catch {
                tab.showError(error)
                return nil
            }
        }
        guard targetSession.isRunning else { return false }
        let accepted = targetSession.sendBracketedPaste(text, pressEnter: pressEnter)
        if accepted {
            tab.clearTerminalAttention(for: key)
        }
        return accepted
    }

    /// Terminates and removes all terminals belonging to `worktreePath` (e.g. when removing a workspace).
    func closeDeck(for worktreePath: String) {
        let key = RepoTab.canonicalPath(for: worktreePath)
        if let deck = decksByPath.removeValue(forKey: key) {
            deck.terminateAll()
        }
    }

    /// Cleanly stops every PTY process group on app quit (bounded synchronous wait + SIGKILL).
    func shutdownAll() {
        for deck in decksByPath.values {
            deck.terminateAll(synchronous: true)
        }
        decksByPath.removeAll()
        #if canImport(GhosttyKit)
        GhosttyAppRuntime.shared.shutdown()
        #endif
    }

    /// Returns `config.defaultCommand` only when the workspace config is trusted.
    static func trustedDefaultCommand(from config: WorkspaceConfig) -> String? {
        guard config.isTrusted, !config.requiresTrust else { return nil }
        return config.defaultCommand
    }
}
