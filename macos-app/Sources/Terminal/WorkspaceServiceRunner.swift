import Darwin
import Foundation

/// Thread-safe holder for a `pid_t` shared between the startup task and cancellation path.
private final class AtomicPID: @unchecked Sendable {
    private let lock = NSLock()
    private var value: pid_t = -1

    func set(_ pid: pid_t) {
        lock.lock()
        value = pid
        lock.unlock()
    }

    func take() -> pid_t {
        lock.lock()
        let current = value
        value = -1
        lock.unlock()
        return current
    }
}

/// A single running service process belonging to a workspace, spawned in its own POSIX process
/// group (`POSIX_SPAWN_SETPGROUP`) so stopping it leaves zero orphan descendants.
final class RunningServiceProcess: @unchecked Sendable {
    let serviceName: String
    let pid: pid_t
    let allocatedPort: AllocatedServicePort?

    init(serviceName: String, pid: pid_t, allocatedPort: AllocatedServicePort?) {
        self.serviceName = serviceName
        self.pid = pid
        self.allocatedPort = allocatedPort
    }

    /// Reaps `pid` non-blockingly and returns true if the leader process has already exited.
    func pollHasExited() -> Bool {
        guard pid > 0 else { return true }
        var status: Int32 = 0
        let res = waitpid(pid, &status, WNOHANG)
        return res == pid || (res < 0 && errno == ECHILD)
    }

    /// Sends `SIGTERM` to the entire process group `-pid`, waits until both the leader is reaped
    /// AND no process remains in group `-pid` (`kill(-pid, 0)` returns `ESRCH`), then escalates
    /// `-pid` to `SIGKILL`.
    func terminateProcessGroup(timeoutMs: Int = 500) {
        Self.terminatePGID(pid, timeoutMs: timeoutMs)
    }

    static func terminatePGID(_ pid: pid_t, timeoutMs: Int = 500) {
        guard pid > 0 else { return }
        _ = kill(-pid, SIGTERM)
        var status: Int32 = 0
        var leaderReaped = false
        let deadline = Date().addingTimeInterval(Double(timeoutMs) / 1000.0)

        while Date() < deadline {
            if !leaderReaped {
                let res = waitpid(pid, &status, WNOHANG)
                if res == pid || (res < 0 && errno == ECHILD) {
                    leaderReaped = true
                }
            }
            let pgAlive = kill(-pid, 0)
            if leaderReaped && (pgAlive != 0 && errno == ESRCH) {
                return
            }
            usleep(15_000)
        }

        _ = kill(-pid, SIGKILL)
        if !leaderReaped {
            while true {
                let res = waitpid(pid, &status, 0)
                if res == pid || (res < 0 && errno != EINTR) { break }
            }
        }
    }
}

/// Manages per-workspace multi-service lifecycles (`[setup]`, `[services.<name>]`, `[teardown]`),
/// enforcing the `.gitcraft/workspace.toml` trust gate, POSIX process-group isolation, and live
/// listening TCP port polling (for both configured services and ad-hoc dev servers in terminals).
@MainActor
final class WorkspaceServiceRunner: ObservableObject {
    static let shared = WorkspaceServiceRunner()

    private enum ServiceEntry {
        case starting(task: Task<Void, Never>, setupPID: AtomicPID, config: WorkspaceConfig, env: [EnvVar])
        case running(processes: [RunningServiceProcess], config: WorkspaceConfig, env: [EnvVar])
    }

    private var entriesByPath: [String: ServiceEntry] = [:]
    private var portPollTasksByPath: [String: Task<Void, Never>] = [:]

    func isRunning(for worktreePath: String) -> Bool {
        let key = RepoTab.canonicalPath(for: worktreePath)
        return entriesByPath[key] != nil
    }

    /// Ensures live port polling is running for `worktreePath` (called both when starting
    /// configured services and when opening a workspace's Terminal deck so ad-hoc dev servers
    /// surface clickable port pills even without `workspace.toml`).
    func ensurePortPolling(for worktreePath: String, in tab: RepoTab) {
        let key = RepoTab.canonicalPath(for: worktreePath)
        guard portPollTasksByPath[key] == nil else { return }
        portPollTasksByPath[key] = Task { [weak self, weak tab] in
            await self?.pollLivePortsLoop(for: key, tab: tab)
        }
    }

    /// Toggles configured services for `worktreePath`: stops if starting/running, or validates
    /// trust and starts `[setup]` + `[services]` if stopped.
    func toggleServices(for worktreePath: String, in tab: RepoTab) {
        let key = RepoTab.canonicalPath(for: worktreePath)
        if entriesByPath[key] != nil {
            stopServices(for: key, in: tab, runTeardown: true)
        } else {
            startServices(for: key, in: tab)
        }
    }

    /// Starts configured services for `worktreePath`, prompting the explicit trust gate first if
    /// `.gitcraft/workspace.toml` is not yet trusted for this repo path + SHA-256 hash.
    func startServices(for worktreePath: String, in tab: RepoTab) {
        let key = RepoTab.canonicalPath(for: worktreePath)
        guard entriesByPath[key] == nil else { return }

        let config: WorkspaceConfig
        do {
            config = try tab.session.getWorkspaceConfig(worktreePath: key)
        } catch {
            tab.showError(error)
            return
        }

        // Security invariant: never execute any shell command from an untrusted repo config.
        if config.requiresTrust || !config.isTrusted {
            tab.activeSheet = .trustWorkspaceConfig(worktreePath: key, config: config)
            return
        }

        guard !config.services.isEmpty else { return }

        let ws: WorkspaceInfo
        do {
            ws = try tab.session.getWorkspace(worktreePath: key)
        } catch {
            tab.showError(error)
            return
        }

        let envPairs = ws.env.map { ($0.name, $0.value) }
        let portsByService = Dictionary(uniqueKeysWithValues: ws.ports.map { ($0.serviceName, $0) })
        let setupPID = AtomicPID()

        tab.updateRuntimeState(for: key) { state in
            state.isRunningServices = true
            state.hasConfiguredServices = true
            state.requiresConfigTrust = false
            state.subtitle = config.setupCmd != nil ? "Running setup…" : "Starting services…"
        }

        let startTask = Task { [weak self, weak tab] in
            let envVars = envPairs.map { EnvVar(name: $0.0, value: $0.1) }

            // Run `[setup]` first if configured.
            if let setupCmd = config.setupCmd, !setupCmd.isEmpty {
                let exitCode = await Task.detached {
                    Self.runOneShotCommand(
                        setupCmd,
                        cwd: key,
                        workspaceEnv: envVars,
                        timeoutSecs: 120,
                        pidOut: setupPID
                    )
                }.value

                if Task.isCancelled { return }
                guard let self, case .starting = self.entriesByPath[key] else { return }

                guard exitCode == 0 else {
                    self.entriesByPath.removeValue(forKey: key)
                    tab?.updateRuntimeState(for: key) { state in
                        state.isRunningServices = false
                        state.subtitle = "Setup failed (exit \(exitCode))"
                    }
                    tab?.showError(GitCraftError.Message(msg: "Workspace setup failed with exit code \(exitCode)."))
                    return
                }
            }

            if Task.isCancelled { return }
            guard let self, case .starting = self.entriesByPath[key] else { return }

            // Spawn each service in its own POSIX process group.
            var spawned: [RunningServiceProcess] = []
            for svc in config.services {
                if let pid = Self.spawnInProcessGroup(command: svc.cmd, cwd: key, workspaceEnv: envVars) {
                    spawned.append(RunningServiceProcess(
                        serviceName: svc.name,
                        pid: pid,
                        allocatedPort: portsByService[svc.name]
                    ))
                }
            }

            if Task.isCancelled || self.entriesByPath[key] == nil {
                DispatchQueue.global(qos: .utility).async {
                    for proc in spawned { proc.terminateProcessGroup() }
                }
                return
            }

            guard !spawned.isEmpty else {
                self.entriesByPath.removeValue(forKey: key)
                tab?.updateRuntimeState(for: key) { state in
                    state.isRunningServices = false
                    state.subtitle = "Failed to start services"
                }
                return
            }

            self.entriesByPath[key] = .running(processes: spawned, config: config, env: envVars)
            if let tab {
                tab.updateRuntimeState(for: key) { state in
                    state.isRunningServices = true
                    state.subtitle = spawned.map(\.serviceName).joined(separator: ", ")
                }
                self.ensurePortPolling(for: key, in: tab)
            }
        }

        // Record `.starting` synchronously before returning so Stop or double-click Play cannot race.
        entriesByPath[key] = .starting(task: startTask, setupPID: setupPID, config: config, env: ws.env)
    }

    /// Stops all starting/running services for `worktreePath` by terminating each POSIX process
    /// group (`SIGTERM` -> `SIGKILL`), optionally running trusted `[teardown]`.
    func stopServices(
        for worktreePath: String,
        in tab: RepoTab?,
        runTeardown: Bool = false,
        synchronous: Bool = false
    ) {
        let key = RepoTab.canonicalPath(for: worktreePath)
        guard let entry = entriesByPath.removeValue(forKey: key) else { return }

        tab?.updateRuntimeState(for: key) { state in
            state.isRunningServices = false
            state.livePorts.removeAll { !$0.isDetected }
            state.subtitle = nil
        }

        let processes: [RunningServiceProcess]
        let setupPIDToKill: pid_t
        let config: WorkspaceConfig
        let envPairs: [(String, String)]

        switch entry {
        case let .starting(task, setupPID, cfg, env):
            task.cancel()
            setupPIDToKill = setupPID.take()
            processes = []
            config = cfg
            envPairs = env.map { ($0.name, $0.value) }
        case let .running(procs, cfg, env):
            setupPIDToKill = -1
            processes = procs
            config = cfg
            envPairs = env.map { ($0.name, $0.value) }
        }

        let teardownCmd = (runTeardown && config.isTrusted && !config.requiresTrust)
            ? config.teardownCmd
            : nil

        let cleanupWork: @Sendable () -> Void = {
            if setupPIDToKill > 0 {
                RunningServiceProcess.terminatePGID(setupPIDToKill, timeoutMs: synchronous ? 300 : 500)
            }
            for proc in processes {
                proc.terminateProcessGroup(timeoutMs: synchronous ? 300 : 500)
            }
            if let teardownCmd, !teardownCmd.isEmpty {
                let envVars = envPairs.map { EnvVar(name: $0.0, value: $0.1) }
                _ = Self.runOneShotCommand(
                    teardownCmd,
                    cwd: key,
                    workspaceEnv: envVars,
                    timeoutSecs: 30,
                    pidOut: nil
                )
            }
        }

        if synchronous {
            cleanupWork()
        } else {
            DispatchQueue.global(qos: .utility).async(execute: cleanupWork)
        }
    }

    /// Stops every workspace's running services synchronously on app quit so zero orphans remain.
    func shutdownAll() {
        for task in portPollTasksByPath.values {
            task.cancel()
        }
        portPollTasksByPath.removeAll()
        let keys = Array(entriesByPath.keys)
        for key in keys {
            stopServices(for: key, in: nil, runTeardown: false, synchronous: true)
        }
    }

    /// Spawns `/bin/zsh -lc <command>` in a brand-new POSIX process group (`pgid == pid`) using
    /// `posix_spawn` (async-signal-safe in multithreaded Swift). Never inherits GitHub tokens.
    nonisolated static func spawnInProcessGroup(
        command: String,
        cwd: String,
        workspaceEnv: [EnvVar]
    ) -> pid_t? {
        let env = PTYSession.buildEnvironment(workspaceEnv: workspaceEnv)
        let shell = "/bin/zsh"
        let argvStrings = [shell, "-lc", command]

        var cArgs: [UnsafeMutablePointer<CChar>?] = argvStrings.map { strdup($0) } + [nil]
        var cEnv: [UnsafeMutablePointer<CChar>?] = env.map { strdup("\($0.key)=\($0.value)") } + [nil]
        defer {
            for ptr in cArgs { free(ptr) }
            for ptr in cEnv { free(ptr) }
        }

        var attr: posix_spawnattr_t?
        guard posix_spawnattr_init(&attr) == 0 else { return nil }
        defer { posix_spawnattr_destroy(&attr) }
        var flags: Int16 = Int16(POSIX_SPAWN_SETPGROUP)
        flags |= Int16(POSIX_SPAWN_CLOEXEC_DEFAULT)
        _ = posix_spawnattr_setflags(&attr, flags)
        _ = posix_spawnattr_setpgroup(&attr, 0)

        var fileActions: posix_spawn_file_actions_t?
        guard posix_spawn_file_actions_init(&fileActions) == 0 else { return nil }
        defer { posix_spawn_file_actions_destroy(&fileActions) }
        _ = posix_spawn_file_actions_addchdir_np(&fileActions, cwd)
        _ = posix_spawn_file_actions_addopen(&fileActions, STDIN_FILENO, "/dev/null", O_RDONLY, 0)
        _ = posix_spawn_file_actions_addopen(&fileActions, STDOUT_FILENO, "/dev/null", O_WRONLY, 0)
        _ = posix_spawn_file_actions_addopen(&fileActions, STDERR_FILENO, "/dev/null", O_WRONLY, 0)

        var pid: pid_t = -1
        let rc = cArgs.withUnsafeMutableBufferPointer { argvBuf in
            cEnv.withUnsafeMutableBufferPointer { envpBuf in
                posix_spawn(&pid, shell, &fileActions, &attr, argvBuf.baseAddress, envpBuf.baseAddress)
            }
        }
        return rc == 0 && pid > 0 ? pid : nil
    }

    nonisolated private static func runOneShotCommand(
        _ command: String,
        cwd: String,
        workspaceEnv: [EnvVar],
        timeoutSecs: Int,
        pidOut: AtomicPID?
    ) -> Int32 {
        guard let pid = spawnInProcessGroup(command: command, cwd: cwd, workspaceEnv: workspaceEnv) else {
            return 127
        }
        pidOut?.set(pid)
        defer { _ = pidOut?.take() }

        var status: Int32 = 0
        let deadline = Date().addingTimeInterval(TimeInterval(timeoutSecs))
        while Date() < deadline {
            let res = waitpid(pid, &status, WNOHANG)
            if res == pid {
                if (status & 0x7F) == 0 {
                    return (status >> 8) & 0xFF
                }
                return 1
            }
            if res < 0 && errno == ECHILD {
                return 0
            }
            usleep(50_000)
        }
        RunningServiceProcess.terminatePGID(pid, timeoutMs: 250)
        return 124
    }

    private func pollLivePortsLoop(for key: String, tab: RepoTab?) async {
        defer { portPollTasksByPath.removeValue(forKey: key) }

        while !Task.isCancelled {
            // Reap self-exited services so crashed processes never become zombies or leave UI stuck.
            var servicePIDs: [pid_t] = []
            var allocatedPorts: [AllocatedServicePort] = []

            if case let .running(procs, cfg, env) = entriesByPath[key] {
                let alive = procs.filter { !$0.pollHasExited() }
                if alive.isEmpty {
                    entriesByPath.removeValue(forKey: key)
                    tab?.updateRuntimeState(for: key) { state in
                        state.isRunningServices = false
                        state.subtitle = nil
                    }
                } else {
                    if alive.count != procs.count {
                        entriesByPath[key] = .running(processes: alive, config: cfg, env: env)
                        tab?.updateRuntimeState(for: key) { state in
                            state.subtitle = alive.map(\.serviceName).joined(separator: ", ")
                        }
                    }
                    servicePIDs = alive.map(\.pid)
                    allocatedPorts = alive.compactMap(\.allocatedPort)
                }
            }

            let terminalPIDs = WorkspaceTerminalStore.shared.decksByPath[key]?.tabs
                .flatMap(\.activeSessions)
                .map(\.childPID)
                .filter { $0 > 0 } ?? []

            // Stop polling once neither services nor terminals exist for this workspace.
            if entriesByPath[key] == nil && terminalPIDs.isEmpty {
                tab?.updateRuntimeState(for: key) { state in
                    state.livePorts = []
                }
                return
            }

            let portDescriptors: [(String, UInt16, String?)] = allocatedPorts.map {
                ($0.serviceName, $0.port, $0.openUrl)
            }
            let rootPIDs = servicePIDs + terminalPIDs

            let livePorts = await Task.detached(priority: .utility) { () -> [LiveServicePort] in
                var result: [LiveServicePort] = []
                var seen: Set<UInt16> = []

                for (name, port, openUrl) in portDescriptors {
                    if WorkspacePortDetector.isPortListening(port) {
                        seen.insert(port)
                        let parsed = openUrl.flatMap(URL.init(string:))
                        let safeURL = parsed.flatMap { WorkspaceURLPolicy.isAllowedWebURL($0) ? $0 : nil }
                            ?? URL(string: "http://localhost:\(port)")
                        result.append(LiveServicePort(
                            serviceName: name,
                            port: port,
                            url: safeURL,
                            isDetected: false
                        ))
                    }
                }

                let detected = WorkspacePortDetector.detectListeningPorts(forRootPIDs: rootPIDs)
                for port in detected where !seen.contains(port) {
                    seen.insert(port)
                    result.append(LiveServicePort(
                        serviceName: "dev",
                        port: port,
                        url: URL(string: "http://localhost:\(port)"),
                        isDetected: true
                    ))
                }
                return result
            }.value

            if Task.isCancelled { return }
            tab?.updateRuntimeState(for: key) { state in
                state.livePorts = livePorts
            }

            try? await Task.sleep(for: .seconds(2))
        }
    }
}
