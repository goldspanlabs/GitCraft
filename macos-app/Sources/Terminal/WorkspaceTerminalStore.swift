import Foundation

/// One sub-tab inside a workspace's `Terminal` bottom pane, supporting an optional split pane.
@MainActor
final class WorkspaceTerminalTab: ObservableObject, Identifiable {
    let id = UUID()
    @Published var title: String
    let primary: PTYSession
    @Published var split: PTYSession?
    /// Tracks which PTY pane (primary or split) was last focused so Send to Terminal routes there.
    @Published var focusedSessionID: UUID

    init(title: String, primary: PTYSession) {
        self.title = title
        self.primary = primary
        self.focusedSessionID = primary.id
    }

    var focusedSession: PTYSession {
        if let split, split.id == focusedSessionID {
            return split
        }
        return primary
    }

    var activeSessions: [PTYSession] {
        [primary] + (split.map { [$0] } ?? [])
    }

    func terminateAll(synchronous: Bool = false) {
        primary.terminate(synchronous: synchronous)
        split?.terminate(synchronous: synchronous)
        split = nil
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
        let session = PTYSession(worktreePath: worktreePath, title: tabTitle)
        session.onOSCEvent = onOSCEvent
        session.start(workspaceEnv: workspaceEnv, initialCommand: initialCommand)
        let tab = WorkspaceTerminalTab(title: tabTitle, primary: session)
        tabs.append(tab)
        selectedTabID = tab.id
        return tab
    }

    func toggleSplit(
        for tabID: UUID,
        workspaceEnv: [EnvVar],
        onOSCEvent: @escaping (TerminalOSCEvent) -> Void
    ) {
        guard let tab = tabs.first(where: { $0.id == tabID }) else { return }
        if let existing = tab.split {
            existing.terminate()
            tab.split = nil
        } else {
            let splitSession = PTYSession(worktreePath: worktreePath, title: "\(tab.title) Split")
            splitSession.onOSCEvent = onOSCEvent
            splitSession.start(workspaceEnv: workspaceEnv)
            tab.split = splitSession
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

    /// Returns the existing deck for `worktreePath`, or lazily creates one with an initial
    /// terminal sub-tab (running trusted `default_command` if configured). Always rebinds OSC
    /// callbacks and port polling to `tab` so reopening a repository window never leaves stale
    /// callbacks pointing at a closed `RepoTab`.
    func ensureDeck(for worktreePath: String, in tab: RepoTab) -> WorkspaceTerminalDeck {
        let key = RepoTab.canonicalPath(for: worktreePath)
        let oscHandler: (TerminalOSCEvent) -> Void = { [weak tab] event in
            tab?.handleTerminalOSCEvent(event, for: key)
        }
        if let existing = decksByPath[key] {
            existing.rebindOSCHandler(oscHandler)
            if existing.tabs.isEmpty {
                let env = workspaceEnv(for: key, in: tab)
                let initialCmd = trustedDefaultCommand(for: key, in: tab)
                existing.addTab(
                    workspaceEnv: env,
                    initialCommand: initialCmd,
                    onOSCEvent: oscHandler
                )
            }
            WorkspaceServiceRunner.shared.ensurePortPolling(for: key, in: tab)
            return existing
        }
        let deck = WorkspaceTerminalDeck(worktreePath: key)
        let env = workspaceEnv(for: key, in: tab)
        let cfg = try? tab.session.getWorkspaceConfig(worktreePath: key)
        let initialCmd = cfg.flatMap(Self.trustedDefaultCommand(from:))
        // If the repo defines a `default_command` that isn't trusted yet, surface the trust sheet
        // so the user can approve and launch it even when no services are configured.
        if let cfg, cfg.requiresTrust, cfg.defaultCommand != nil, tab.activeSheet == nil {
            tab.activeSheet = .trustWorkspaceConfig(worktreePath: key, config: cfg, launchTerminalCommand: true)
        }
        deck.addTab(
            workspaceEnv: env,
            initialCommand: initialCmd,
            onOSCEvent: oscHandler
        )
        decksByPath[key] = deck
        WorkspaceServiceRunner.shared.ensurePortPolling(for: key, in: tab)
        return deck
    }

    /// Launches a newly trusted `default_command` in a fresh tab of `worktreePath`'s deck.
    func launchTrustedDefaultCommand(for worktreePath: String, in tab: RepoTab) {
        let key = RepoTab.canonicalPath(for: worktreePath)
        guard let cfg = try? tab.session.getWorkspaceConfig(worktreePath: key),
              let cmd = Self.trustedDefaultCommand(from: cfg)
        else { return }
        let env = workspaceEnv(for: key, in: tab)
        let deck = decksByPath[key] ?? {
            let created = WorkspaceTerminalDeck(worktreePath: key)
            decksByPath[key] = created
            return created
        }()
        deck.addTab(
            title: cmd.split(separator: " ").first.map(String.init) ?? "Command",
            workspaceEnv: env,
            initialCommand: cmd,
            onOSCEvent: { [weak tab] event in
                tab?.handleTerminalOSCEvent(event, for: key)
            }
        )
        WorkspaceServiceRunner.shared.ensurePortPolling(for: key, in: tab)
    }

    /// Sends bracketed-paste text to the workspace's focused terminal pane (lazily creating a
    /// live session if none exists or if the focused session has already exited). Does not press
    /// Enter by default so the user can review before submitting.
    @discardableResult
    func sendToTerminal(
        _ text: String,
        for worktreePath: String,
        in tab: RepoTab,
        pressEnter: Bool = false
    ) -> Bool {
        let key = RepoTab.canonicalPath(for: worktreePath)
        let deck = ensureDeck(for: key, in: tab)
        let targetSession: PTYSession
        if let focused = deck.selectedTab?.focusedSession, focused.isRunning {
            targetSession = focused
        } else {
            let env = workspaceEnv(for: key, in: tab)
            let created = deck.addTab(
                workspaceEnv: env,
                onOSCEvent: { [weak tab] event in
                    tab?.handleTerminalOSCEvent(event, for: key)
                }
            )
            WorkspaceServiceRunner.shared.ensurePortPolling(for: key, in: tab)
            targetSession = created.primary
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
    }

    /// Returns `config.defaultCommand` only when the workspace config is trusted.
    static func trustedDefaultCommand(from config: WorkspaceConfig) -> String? {
        guard config.isTrusted, !config.requiresTrust else { return nil }
        return config.defaultCommand
    }

    /// Always fetches the fresh workspace environment from `rust-core` (so newly trusted configs
    /// or updated ports take effect immediately), falling back to the sidebar snapshot on error.
    func workspaceEnv(for canonicalPath: String, in tab: RepoTab) -> [EnvVar] {
        if let fresh = try? tab.session.workspaceEnv(worktreePath: canonicalPath) {
            return fresh
        }
        return tab.workspaces.first(where: { $0.path == canonicalPath })?.env ?? []
    }

    private func trustedDefaultCommand(for canonicalPath: String, in tab: RepoTab) -> String? {
        guard let cfg = try? tab.session.getWorkspaceConfig(worktreePath: canonicalPath) else {
            return nil
        }
        return Self.trustedDefaultCommand(from: cfg)
    }
}
