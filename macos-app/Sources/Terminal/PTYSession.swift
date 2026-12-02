import Darwin
import Foundation

/// A single live POSIX PTY session running a shell or workspace command in its own session /
/// process group, with async-signal-safe `forkpty()`, streaming UTF-8 + OSC decoding, non-blocking
/// write queue (so large bracketed pastes never truncate), and reliable process-group reaping.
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

    private var masterFD: Int32 = -1
    private(set) var childPID: pid_t = -1
    private var readSource: DispatchSourceRead?
    private let writeQueue = DispatchQueue(label: "com.gitcraft.pty.write", qos: .userInteractive)
    private var oscParser = TerminalOSCParser()
    private var pendingUTF8: [UInt8] = []
    private var hasReceivedInitialOutput = false
    private var pendingPastes: [Data] = []
    private static let maxBufferChars = 200_000

    /// Environment variable names that must never leak into workspace terminals.
    nonisolated static let forbiddenInheritedEnvKeys: Set<String> = [
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "GITHUB_OAUTH_TOKEN",
    ]

    init(worktreePath: String, title: String = "Terminal") {
        self.worktreePath = worktreePath
        self.title = title
        self.currentWorkingDirectory = worktreePath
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
                    if let cWorktree {
                        _ = chdir(cWorktree)
                    }
                    if let cShell, let argvBase = argvBuf.baseAddress, let envpBase = envpBuf.baseAddress {
                        execve(cShell, argvBase, envpBase)
                    }
                    _exit(127)
                }
                return forked
            }
        }

        guard pid > 0 else {
            appendOutput("[GitCraft] Failed to allocate PTY (errno \(errno))\n")
            return
        }

        // Prevent child processes spawned later from inheriting this PTY's master FD.
        _ = fcntl(master, F_SETFD, FD_CLOEXEC)
        let flags = fcntl(master, F_GETFL)
        if flags >= 0 {
            _ = fcntl(master, F_SETFL, flags | O_NONBLOCK)
        }

        masterFD = master
        childPID = pid
        isRunning = true

        let source = DispatchSource.makeReadSource(fileDescriptor: master, queue: .global(qos: .userInteractive))
        source.setEventHandler { [weak self] in
            var chunk = [UInt8](repeating: 0, count: 4096)
            let count = Darwin.read(master, &chunk, chunk.count)
            if count > 0 {
                let data = Data(chunk[0..<count])
                Task { @MainActor [weak self] in
                    self?.handlePTYOutput(data)
                }
            } else if count == 0 || (count < 0 && errno != EAGAIN && errno != EINTR) {
                source.cancel()
                Task { @MainActor [weak self] in
                    self?.handlePTYClosed()
                }
            }
        }
        source.setCancelHandler {
            if master >= 0 {
                Darwin.close(master)
            }
        }
        readSource = source
        source.resume()
    }

    func resize(cols: UInt16, rows: UInt16) {
        guard masterFD >= 0, cols > 0, rows > 0 else { return }
        var ws = winsize(ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0)
        _ = ioctl(masterFD, TIOCSWINSZ, &ws)
    }

    /// Writes `data` to the PTY master FD on a serial queue, polling on `EAGAIN` so large pastes
    /// never truncate or drop closing bracketed-paste delimiters.
    func write(_ data: Data) {
        guard masterFD >= 0, isRunning, !data.isEmpty else { return }
        let fd = masterFD
        writeQueue.async {
            data.withUnsafeBytes { raw in
                guard let base = raw.baseAddress else { return }
                var remaining = data.count
                var offset = 0
                while remaining > 0 {
                    let written = Darwin.write(fd, base.advanced(by: offset), remaining)
                    if written > 0 {
                        offset += written
                        remaining -= written
                    } else if written < 0 && errno == EINTR {
                        continue
                    } else if written < 0 && (errno == EAGAIN || errno == EWOULDBLOCK) {
                        var pfd = pollfd(fd: fd, events: Int16(POLLOUT), revents: 0)
                        let ready = Darwin.poll(&pfd, 1, 250)
                        if ready <= 0 { break }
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

    func sendBracketedPaste(_ text: String, pressEnter: Bool = false) {
        let encoded = TerminalOSCParser.encodeBracketedPaste(text, pressEnter: pressEnter)
        if hasReceivedInitialOutput {
            write(encoded)
        } else {
            // Queue until the newly spawned shell prints its initial prompt / enables bracketed
            // paste mode (with a short bounded fallback so pastes never stall indefinitely).
            pendingPastes.append(encoded)
            Task { @MainActor [weak self] in
                try? await Task.sleep(for: .milliseconds(450))
                self?.flushPendingPastes()
            }
        }
    }

    private func flushPendingPastes() {
        guard !pendingPastes.isEmpty else { return }
        let queued = pendingPastes
        pendingPastes.removeAll()
        for data in queued {
            write(data)
        }
    }

    /// Terminates the PTY child's entire process group cleanly (`SIGTERM` then `SIGKILL` fallback).
    /// Pass `synchronous: true` during app quit so escalation completes before process exit.
    func terminate(synchronous: Bool = false) {
        let pid = childPID
        childPID = -1
        isRunning = false
        readSource?.cancel()
        readSource = nil
        masterFD = -1

        guard pid > 0 else { return }
        _ = kill(-pid, SIGTERM)

        if synchronous {
            Self.waitOrKillSynchronously(pid: pid, timeoutMs: 300)
        } else {
            DispatchQueue.global(qos: .utility).async {
                Self.waitOrKillSynchronously(pid: pid, timeoutMs: 500)
            }
        }
    }

    deinit {
        let pid = childPID
        if pid > 0 {
            _ = kill(-pid, SIGTERM)
            DispatchQueue.global(qos: .utility).async {
                Self.waitOrKillSynchronously(pid: pid, timeoutMs: 500)
            }
        }
    }

    nonisolated private static func waitOrKillSynchronously(pid: pid_t, timeoutMs: Int) {
        var status: Int32 = 0
        let deadline = Date().addingTimeInterval(Double(timeoutMs) / 1000.0)
        while Date() < deadline {
            let res = waitpid(pid, &status, WNOHANG)
            if res == pid || (res < 0 && errno == ECHILD) {
                return
            }
            usleep(15_000)
        }
        _ = kill(-pid, SIGKILL)
        _ = waitpid(pid, &status, 0)
    }

    private func handlePTYOutput(_ data: Data) {
        if !hasReceivedInitialOutput {
            hasReceivedInitialOutput = true
            flushPendingPastes()
        }
        let events = oscParser.feed(data)
        for event in events {
            if case let .workingDirectory(path) = event {
                currentWorkingDirectory = path
            }
            onOSCEvent?(event)
        }

        let decoded = decodeStreamingUTF8(data)
        if !decoded.isEmpty {
            appendOutput(Self.stripControlSequencesForFallbackView(decoded))
        }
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
            // Continuation byte `10xxxxxx` — keep scanning left for lead byte.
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
        masterFD = -1
        readSource = nil
        let pid = childPID
        childPID = -1
        if pid > 0 {
            // Reap reliably off the main actor so exiting children never become zombies.
            DispatchQueue.global(qos: .utility).async {
                var status: Int32 = 0
                _ = waitpid(pid, &status, 0)
            }
        }
        appendOutput("\n[Process exited]\n")
    }

    private func appendOutput(_ text: String) {
        guard !text.isEmpty else { return }
        outputBuffer.append(text)
        if outputBuffer.count > Self.maxBufferChars {
            let excess = outputBuffer.count - Self.maxBufferChars
            outputBuffer.removeFirst(excess)
        }
    }

    /// Strips OSC/CSI escape sequences for the fallback text view so raw ANSI codes don't clutter
    /// readable output when `GhosttyKit.xcframework` is not bundled.
    static func stripControlSequencesForFallbackView(_ text: String) -> String {
        var result = ""
        result.reserveCapacity(text.count)
        let scalars = Array(text.unicodeScalars)
        var i = 0
        while i < scalars.count {
            let s = scalars[i]
            if s.value == 0x1B {
                if i + 1 < scalars.count {
                    let next = scalars[i + 1].value
                    if next == 0x5B { // CSI: ESC [ ... final byte 0x40..0x7E
                        i += 2
                        while i < scalars.count {
                            let v = scalars[i].value
                            i += 1
                            if v >= 0x40 && v <= 0x7E { break }
                        }
                        continue
                    } else if next == 0x5D { // OSC: ESC ] ... BEL or ST
                        i += 2
                        while i < scalars.count {
                            let v = scalars[i].value
                            if v == 0x07 {
                                i += 1
                                break
                            }
                            if v == 0x1B && i + 1 < scalars.count && scalars[i + 1].value == 0x5C {
                                i += 2
                                break
                            }
                            i += 1
                        }
                        continue
                    }
                }
                i += 1
                continue
            }
            if s.value == 0x0D { // CR
                i += 1
                continue
            }
            result.unicodeScalars.append(s)
            i += 1
        }
        return result
    }
}
