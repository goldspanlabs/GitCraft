import Darwin
import Foundation

/// Owns a PTY master file descriptor with synchronized read/write/close lifetime so queued writes
/// can NEVER touch a closed or reused file descriptor.
private final class ManagedPTYDescriptor: @unchecked Sendable {
    private let lock = NSLock()
    private var fd: Int32

    init(fd: Int32) {
        self.fd = fd
    }

    /// Calls `body` with the open FD while holding the lock, returning `nil` if already closed.
    func withOpenFD<T>(_ body: (Int32) -> T) -> T? {
        lock.lock()
        defer { lock.unlock() }
        guard fd >= 0 else { return nil }
        return body(fd)
    }

    /// Closes the descriptor exactly once under the lock so no concurrent or subsequent write can
    /// observe a closed or recycled FD number.
    func closeOnce() {
        lock.lock()
        let toClose = fd
        fd = -1
        lock.unlock()
        if toClose >= 0 {
            Darwin.close(toClose)
        }
    }

    var isOpen: Bool {
        lock.lock()
        defer { lock.unlock() }
        return fd >= 0
    }
}

/// A single live POSIX PTY session running a shell or workspace command in its own session /
/// process group, with async-signal-safe `forkpty()`, VT100/ANSI screen emulation, streaming UTF-8
/// + OSC decoding, synchronized FD lifetime, and full job-group descendant teardown.
@MainActor
final class PTYSession: ObservableObject, Identifiable {
    let id = UUID()
    let worktreePath: String
    @Published var title: String
    @Published private(set) var isRunning = false
    @Published private(set) var currentWorkingDirectory: String
    @Published private(set) var outputBuffer = ""

    /// Callback fired on the main actor whenever an OSC 7 / 9 / 9;4 / 99 / 777 event arrives.
    var onOSCEvent: ((TerminalOSCEvent) -> Void)?
    /// Callback fired on the main actor when raw bytes arrive (for attached views).
    var onOutput: ((Data) -> Void)?

    private var managedFD: ManagedPTYDescriptor?
    private var rawChildPID: pid_t = -1
    /// Active shell/foreground PID for port detection and process teardown.
    var childPID: pid_t {
        #if canImport(GhosttyKit)
        if let surfaceView = ghosttySurfaceView {
            return surfaceView.foregroundPID
        }
        #endif
        return rawChildPID
    }
    #if canImport(GhosttyKit)
    /// Persistent Ghostty Metal surface view when `libghostty` is bundled and enabled.
    private(set) var ghosttySurfaceView: GhosttyMetalSurfaceView?
    #endif
    private let preferGhostty: Bool
    private var readSource: DispatchSourceRead?
    private let writeQueue = DispatchQueue(label: "com.gitcraft.pty.write", qos: .userInteractive)
    private var oscParser = TerminalOSCParser()
    private var screenBuffer = TerminalScreenBuffer()
    private var pendingUTF8: [UInt8] = []
    private var hasReceivedInitialOutput = false
    /// Multiline bracketed pastes waiting strictly for the child to negotiate `CSI ?2004h`.
    private var pendingBracketedPastes: [Data] = []
    /// Safe single-line pastes waiting for initial shell output.
    private var pendingSingleLinePastes: [Data] = []

    /// True when the child shell or TUI has enabled DEC bracketed-paste mode (`CSI ?2004h`).
    var isBracketedPasteEnabled: Bool { screenBuffer.isBracketedPasteEnabled }

    /// Environment variable names that must never leak into workspace terminals.
    nonisolated static let forbiddenInheritedEnvKeys: Set<String> = [
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "GITHUB_OAUTH_TOKEN",
    ]

    init(worktreePath: String, title: String = "Terminal", preferGhostty: Bool = false) {
        self.worktreePath = worktreePath
        self.title = title
        self.currentWorkingDirectory = worktreePath
        self.preferGhostty = preferGhostty
    }

    /// Builds a sanitized child environment combining the current process environment (minus
    /// GitHub tokens), standard terminal variables, and the workspace's `EnvVar` list.
    nonisolated static func buildEnvironment(
        base: [String: String] = ProcessInfo.processInfo.environment,
        workspaceEnv: [EnvVar]
    ) -> [String: String] {
        var env = base
        for forbidden in forbiddenInheritedEnvKeys {
            env.removeValue(forKey: forbidden)
        }
        env["TERM"] = env["TERM"] ?? "xterm-256color"
        env["COLORTERM"] = "truecolor"
        env["TERM_PROGRAM"] = "GitCraft"
        for item in workspaceEnv {
            env[item.name] = item.value
        }
        return env
    }

    /// Starts the PTY child process if not already running.
    ///
    /// All Swift/Foundation allocations and `strdup` calls happen BEFORE `forkpty()` so the
    /// child executes only async-signal-safe syscalls (`chdir`, `execve`, `_exit`).
    func start(workspaceEnv: [EnvVar], initialCommand: String? = nil, cols: UInt16 = 100, rows: UInt16 = 28) {
        guard !isRunning else { return }

        #if canImport(GhosttyKit)
        if preferGhostty, GhosttyAppRuntime.shared.isAvailable {
            let surfaceView = GhosttyMetalSurfaceView(
                session: self,
                worktreePath: worktreePath,
                workspaceEnv: workspaceEnv,
                initialCommand: initialCommand
            )
            if surfaceView.surface != nil {
                ghosttySurfaceView = surfaceView
                isRunning = true
                return
            }
        }
        #endif

        screenBuffer.resize(cols: Int(cols), rows: Int(rows))

        let env = Self.buildEnvironment(workspaceEnv: workspaceEnv)
        let shell = env["SHELL"].flatMap { $0.isEmpty ? nil : $0 } ?? "/bin/zsh"
        var argvStrings: [String] = [shell, "-l"]
        if let cmd = initialCommand?.trimmingCharacters(in: .whitespacesAndNewlines), !cmd.isEmpty {
            argvStrings.append(contentsOf: ["-c", cmd])
        }

        // Pre-allocate all C buffers in the parent before forking.
        let cWorktree = strdup(worktreePath)
        let cShell = strdup(shell)
        var cArgs: [UnsafeMutablePointer<CChar>?] = argvStrings.map { strdup($0) } + [nil]
        var cEnv: [UnsafeMutablePointer<CChar>?] = env.map { strdup("\($0.key)=\($0.value)") } + [nil]
        defer {
            free(cWorktree)
            free(cShell)
            for ptr in cArgs { free(ptr) }
            for ptr in cEnv { free(ptr) }
        }

        var ws = winsize(ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0)
        var master: Int32 = -1
        let pid = cArgs.withUnsafeMutableBufferPointer { argvBuf in
            cEnv.withUnsafeMutableBufferPointer { envpBuf in
                let forked = forkpty(&master, nil, nil, &ws)
                if forked == 0 {
                    // Strictly async-signal-safe path in child process.
                    // Fail immediately if the workspace directory vanished or is inaccessible so
                    // we never execute a trusted command in the app's inherited working directory.
                    guard let cWorktree, chdir(cWorktree) == 0 else {
                        _exit(126)
                    }
                    if let cShell, let argvBase = argvBuf.baseAddress, let envpBase = envpBuf.baseAddress {
                        execve(cShell, argvBase, envpBase)
                    }
                    _exit(127)
                }
                return forked
            }
        }

        guard pid > 0, master >= 0 else {
            outputBuffer = "[GitCraft] Failed to allocate PTY (errno \(errno))"
            return
        }

        // Prevent child processes spawned later from inheriting this PTY's master FD.
        _ = fcntl(master, F_SETFD, FD_CLOEXEC)
        let flags = fcntl(master, F_GETFL)
        if flags >= 0 {
            _ = fcntl(master, F_SETFL, flags | O_NONBLOCK)
        }

        let descriptor = ManagedPTYDescriptor(fd: master)
        managedFD = descriptor
        rawChildPID = pid
        isRunning = true

        let source = DispatchSource.makeReadSource(fileDescriptor: master, queue: .global(qos: .userInteractive))
        source.setEventHandler { [weak self] in
            var chunk = [UInt8](repeating: 0, count: 4096)
            let readResult: (Int, Int32)? = descriptor.withOpenFD { fd in
                let count = Darwin.read(fd, &chunk, chunk.count)
                return (count, errno)
            }
            guard let (count, readErrno) = readResult else {
                source.cancel()
                return
            }
            if count > 0 {
                let data = Data(chunk[0..<count])
                Task { @MainActor [weak self] in
                    self?.handlePTYOutput(data)
                }
            } else if count == 0 || (count < 0 && readErrno != EAGAIN && readErrno != EINTR) {
                source.cancel()
                Task { @MainActor [weak self] in
                    self?.handlePTYClosed()
                }
            }
        }
        source.setCancelHandler {
            descriptor.closeOnce()
        }
        readSource = source
        source.resume()
    }

    func resize(cols: UInt16, rows: UInt16) {
        guard cols > 0, rows > 0 else { return }
        screenBuffer.resize(cols: Int(cols), rows: Int(rows))
        guard let descriptor = managedFD else { return }
        var ws = winsize(ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0)
        _ = descriptor.withOpenFD { fd in
            ioctl(fd, TIOCSWINSZ, &ws)
        }
    }

    /// Writes `data` to the PTY master FD on a serial queue using the synchronized descriptor.
    /// Retries `EAGAIN` / `poll` timeouts / `EINTR` while the descriptor remains open so large
    /// pastes never silently truncate or drop closing bracketed-paste delimiters.
    func write(_ data: Data) {
        guard let descriptor = managedFD, isRunning, !data.isEmpty else { return }
        writeQueue.async {
            data.withUnsafeBytes { raw in
                guard let base = raw.baseAddress else { return }
                var remaining = data.count
                var offset = 0
                while remaining > 0 && descriptor.isOpen {
                    let result: (Int, Int32)? = descriptor.withOpenFD { fd in
                        let written = Darwin.write(fd, base.advanced(by: offset), remaining)
                        return (written, errno)
                    }
                    guard let (written, writeErrno) = result else { break }
                    if written > 0 {
                        offset += written
                        remaining -= written
                    } else if written < 0 && writeErrno == EINTR {
                        continue
                    } else if written < 0 && (writeErrno == EAGAIN || writeErrno == EWOULDBLOCK) {
                        // Poll briefly; retry timeouts and EINTR while descriptor stays open.
                        let pollResult: (Int32, Int32)? = descriptor.withOpenFD { fd in
                            var pfd = pollfd(fd: fd, events: Int16(POLLOUT), revents: 0)
                            let ready = Darwin.poll(&pfd, 1, 250)
                            return (ready, errno)
                        }
                        guard let (ready, pollErrno) = pollResult else { break }
                        if ready < 0 && pollErrno != EINTR { break }
                        continue
                    } else {
                        break
                    }
                }
            }
        }
    }

    func writeText(_ text: String) {
        write(Data(text.utf8))
    }

    /// Strips all C0 (`0x00...0x1F`), `DEL` (`0x7F`), and C1 (`0x80...0x9F`) control characters
    /// from single-line text written without bracketed-paste mode so control codes like EOT (`^D`),
    /// `^C`, `ESC`, or 8-bit `CSI` can never reach the terminal line discipline.
    nonisolated static func sanitizeRawSingleLinePaste(_ text: String) -> String {
        String(text.unicodeScalars.filter { scalar in
            let v = scalar.value
            return v >= 0x20 && v != 0x7F && !(v >= 0x80 && v <= 0x9F)
        })
    }

    /// Sends `text` to the PTY using bracketed paste when the child has negotiated `CSI ?2004h`.
    ///
    /// Security invariant: when `pressEnter == false` and `text` contains newlines, we NEVER write
    /// multiline text to a child that has not enabled `CSI ?2004h` (otherwise interior newlines
    /// execute as shell commands in shells like `/bin/sh`). Returns `false` if refused.
    @discardableResult
    func sendBracketedPaste(_ text: String, pressEnter: Bool = false) -> Bool {
        guard isRunning else { return false }
        #if canImport(GhosttyKit)
        if let surfaceView = ghosttySurfaceView {
            return surfaceView.pasteText(text, pressEnter: pressEnter)
        }
        #endif
        let isMultiline = text.contains("\n") || text.contains("\r")

        if isBracketedPasteEnabled {
            write(TerminalOSCParser.encodeBracketedPaste(text, pressEnter: pressEnter))
            return true
        }

        if !isMultiline {
            // Without bracketed-paste mode, strip all C0/DEL/C1 control characters (e.g. ^D EOT,
            // ^C, ESC) so raw writes cannot trigger line-discipline actions or submit input.
            let safeLine = Self.sanitizeRawSingleLinePaste(text)
            let payload = Data((pressEnter ? "\(safeLine)\r" : safeLine).utf8)
            if hasReceivedInitialOutput {
                write(payload)
            } else {
                pendingSingleLinePastes.append(payload)
                Task { @MainActor [weak self] in
                    try? await Task.sleep(for: .milliseconds(450))
                    self?.flushSingleLinePastes()
                }
            }
            return true
        }

        // Multiline text without `pressEnter`: only defer while the child is still starting up,
        // preserving the queued payload until `CSI ?2004h` is negotiated (never silently dropping
        // it on a short timeout, and never falling back to raw multiline writes).
        if !pressEnter {
            guard !hasReceivedInitialOutput else { return false }
            let encoded = TerminalOSCParser.encodeBracketedPaste(text, pressEnter: false)
            pendingBracketedPastes.append(encoded)
            return true
        }

        write(TerminalOSCParser.encodeBracketedPaste(text, pressEnter: true))
        return true
    }

    private func flushSingleLinePastes() {
        guard !pendingSingleLinePastes.isEmpty else { return }
        let queued = pendingSingleLinePastes
        pendingSingleLinePastes.removeAll()
        for data in queued {
            write(data)
        }
    }

    private func flushBracketedPastesIfEnabled() {
        guard isBracketedPasteEnabled, !pendingBracketedPastes.isEmpty else { return }
        let queued = pendingBracketedPastes
        pendingBracketedPastes.removeAll()
        for data in queued {
            write(data)
        }
    }

    /// Clears the terminal screen buffer and prompts an interactive shell to redraw its prompt.
    func clearScreen() {
        screenBuffer.clear()
        outputBuffer = screenBuffer.render()
        if isRunning {
            write(Data([0x0C])) // Ctrl+L
        }
    }

    /// Terminates the shell AND every foreground/background job process group spawned inside this
    /// terminal before closing the master FD, waiting for group disappearance + `SIGKILL` escalation.
    func terminate(synchronous: Bool = false) {
        #if canImport(GhosttyKit)
        if let surfaceView = ghosttySurfaceView {
            ghosttySurfaceView = nil
            isRunning = false
            surfaceView.terminate(synchronous: synchronous)
            return
        }
        #endif
        let pid = rawChildPID
        rawChildPID = -1
        isRunning = false
        pendingBracketedPastes.removeAll()
        pendingSingleLinePastes.removeAll()

        // Snapshot all descendant job PGIDs BEFORE closing the PTY master (losing the shell handle).
        let jobPGIDs = Self.collectJobProcessGroups(forShellPID: pid)

        readSource?.cancel()
        readSource = nil
        managedFD?.closeOnce()
        managedFD = nil

        guard pid > 0 else { return }

        let timeoutMs = synchronous ? 300 : 500
        let cleanup: @Sendable () -> Void = {
            Self.terminateShellAndJobs(shellPID: pid, jobPGIDs: jobPGIDs, timeoutMs: timeoutMs)
        }
        if synchronous {
            cleanup()
        } else {
            DispatchQueue.global(qos: .utility).async(execute: cleanup)
        }
    }

    /// Delivers an OSC event decoded by an external renderer (e.g. `libghostty`).
    func receiveExternalOSCEvent(_ event: TerminalOSCEvent) {
        if case let .workingDirectory(path) = event {
            currentWorkingDirectory = path
        }
        onOSCEvent?(event)
    }

    /// Marks the session as exited when an external renderer (`libghostty`) reports child exit.
    func markExternalExited() {
        isRunning = false
    }

    deinit {
        let pid = rawChildPID
        managedFD?.closeOnce()
        if pid > 0 {
            let jobPGIDs = Self.collectJobProcessGroups(forShellPID: pid)
            DispatchQueue.global(qos: .utility).async {
                Self.terminateShellAndJobs(shellPID: pid, jobPGIDs: jobPGIDs, timeoutMs: 500)
            }
        }
    }

    nonisolated private static func collectJobProcessGroups(forShellPID pid: pid_t) -> [pid_t] {
        guard pid > 0 else { return [] }
        var pgids: Set<pid_t> = [pid]
        let ownPGID = getpgrp()

        // 1. Descendants by parent-PID ancestry (catches processes that called setsid() while
        //    still children of the shell).
        for p in WorkspacePortDetector.descendantPIDs(of: [pid]) {
            let pg = getpgid(p)
            if pg > 0 && pg != ownPGID {
                pgids.insert(pg)
            }
        }

        // 2. All live processes still belonging to the PTY's POSIX session (`sid == pid`).
        //    Because `forkpty()` calls `setsid()`, reparented/disowned jobs (`disown; exit`)
        //    keep `sid == pid` even after being reparented to PID 1.
        let byteCount = proc_listallpids(nil, 0)
        if byteCount > 0 {
            let capacity = Int(byteCount) + 64
            var allPIDs = [pid_t](repeating: 0, count: capacity)
            let actualBytes = proc_listallpids(&allPIDs, Int32(capacity * MemoryLayout<pid_t>.stride))
            if actualBytes > 0 {
                let count = Int(actualBytes) / MemoryLayout<pid_t>.stride
                for i in 0..<min(count, allPIDs.count) {
                    let p = allPIDs[i]
                    guard p > 0, getsid(p) == pid else { continue }
                    let pg = getpgid(p)
                    if pg > 0 && pg != ownPGID {
                        pgids.insert(pg)
                    }
                }
            }
        }

        return Array(pgids)
    }

    nonisolated private static func terminateShellAndJobs(
        shellPID: pid_t,
        jobPGIDs: [pid_t],
        timeoutMs: Int
    ) {
        for pg in jobPGIDs where pg != shellPID {
            _ = kill(-pg, SIGTERM)
        }
        // Use the shared process-group terminator for the shell leader (waits for ESRCH + SIGKILL).
        RunningServiceProcess.terminatePGID(shellPID, timeoutMs: timeoutMs)
        for pg in jobPGIDs where pg != shellPID {
            if kill(-pg, 0) == 0 {
                _ = kill(-pg, SIGKILL)
            }
        }
    }

    private func handlePTYOutput(_ data: Data) {
        let events = oscParser.feed(data)
        for event in events {
            if case let .workingDirectory(path) = event {
                currentWorkingDirectory = path
            }
            onOSCEvent?(event)
        }

        let decoded = decodeStreamingUTF8(data)
        if !decoded.isEmpty {
            let replies = screenBuffer.feed(decoded)
            for reply in replies {
                write(reply)
            }
            outputBuffer = screenBuffer.render()
        }
        if !hasReceivedInitialOutput {
            hasReceivedInitialOutput = true
            flushSingleLinePastes()
        }
        flushBracketedPastesIfEnabled()
        onOutput?(data)
    }

    /// Decodes UTF-8 across arbitrary chunk boundaries by holding back up to 3 trailing bytes of
    /// an incomplete multi-byte UTF-8 scalar until the next chunk arrives.
    private func decodeStreamingUTF8(_ data: Data) -> String {
        var combined = pendingUTF8
        combined.append(contentsOf: data)
        pendingUTF8.removeAll(keepingCapacity: true)

        var cut = combined.count
        let maxTail = min(3, combined.count)
        for tailLen in 1...maxTail where maxTail > 0 {
            let idx = combined.count - tailLen
            let lead = combined[idx]
            if (lead & 0xC0) == 0x80 { continue }
            let expectedLen: Int
            if (lead & 0xE0) == 0xC0 { expectedLen = 2 }
            else if (lead & 0xF0) == 0xE0 { expectedLen = 3 }
            else if (lead & 0xF8) == 0xF0 { expectedLen = 4 }
            else { break }

            if tailLen < expectedLen {
                cut = idx
                pendingUTF8 = Array(combined[idx...])
            }
            break
        }

        return String(decoding: combined[0..<cut], as: UTF8.self)
    }

    private func handlePTYClosed() {
        isRunning = false
        pendingBracketedPastes.removeAll()
        pendingSingleLinePastes.removeAll()
        let pid = rawChildPID
        rawChildPID = -1
        // Snapshot any surviving job process groups in this PTY's session BEFORE closing the
        // master FD so background jobs started via `disown; exit` cannot outlive PTY closure.
        let jobPGIDs = pid > 0 ? Self.collectJobProcessGroups(forShellPID: pid) : []
        managedFD?.closeOnce()
        managedFD = nil
        readSource = nil
        if pid > 0 {
            DispatchQueue.global(qos: .utility).async {
                Self.terminateShellAndJobs(shellPID: pid, jobPGIDs: jobPGIDs, timeoutMs: 500)
            }
        }
        _ = screenBuffer.feed("\r\n[Process exited]\r\n")
        outputBuffer = screenBuffer.render()
    }
}
