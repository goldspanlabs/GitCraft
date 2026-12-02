import Darwin
import Foundation

/// Discovers live listening TCP ports for a workspace from both configured services and
/// ad-hoc dev servers spawned inside workspace terminals or service process groups.
enum WorkspacePortDetector {
    /// Parses `lsof -nP -Fn -iTCP -sTCP:LISTEN` output into unique listening TCP ports.
    static func parseListeningPorts(fromLsofOutput output: String) -> [UInt16] {
        var ports: Set<UInt16> = []
        for line in output.split(whereSeparator: \.isNewline) {
            // In `-Fn` field output, network address lines start with `n`, e.g.:
            // `n127.0.0.1:3000`, `n*:5173`, `n[::1]:8080`, `n[::]:4000`
            guard line.hasPrefix("n") else { continue }
            let addr = line.dropFirst()
            // Ignore connected sockets (`->`) if any slipped through.
            guard !addr.contains("->") else { continue }
            guard let colon = addr.lastIndex(of: ":") else { continue }
            let portStr = addr[addr.index(after: colon)...]
            if let port = UInt16(portStr), port > 0 {
                ports.insert(port)
            }
        }
        return ports.sorted()
    }

    /// Collects `rootPIDs` plus all of their descendant PIDs on macOS using `ps -eo pid=,ppid=`.
    static func descendantPIDs(of rootPIDs: [pid_t]) -> [pid_t] {
        let validRoots = rootPIDs.filter { $0 > 0 }
        guard !validRoots.isEmpty else { return [] }

        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: "/bin/ps")
        proc.arguments = ["-eo", "pid=,ppid="]
        let pipe = Pipe()
        proc.standardOutput = pipe
        proc.standardError = FileHandle.nullDevice
        do {
            try proc.run()
        } catch {
            return validRoots
        }
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        proc.waitUntilExit()

        let text = String(decoding: data, as: UTF8.self)
        var childrenByParent: [pid_t: [pid_t]] = [:]
        for line in text.split(whereSeparator: \.isNewline) {
            let parts = line.split(whereSeparator: \.isWhitespace)
            guard parts.count >= 2,
                  let pid = pid_t(parts[0]),
                  let ppid = pid_t(parts[1])
            else { continue }
            childrenByParent[ppid, default: []].append(pid)
        }

        var visited: Set<pid_t> = []
        var queue = validRoots
        while let current = queue.popLast() {
            if visited.insert(current).inserted {
                if let kids = childrenByParent[current] {
                    queue.append(contentsOf: kids)
                }
            }
        }
        return Array(visited)
    }

    /// Returns all currently alive PIDs whose POSIX process group ID is in `pgids`, so
    /// reparented server children whose shell leader exited remain discoverable.
    static func pidsInProcessGroups(_ pgids: [pid_t]) -> [pid_t] {
        let targets = Set(pgids.filter { $0 > 0 })
        guard !targets.isEmpty else { return [] }

        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: "/bin/ps")
        proc.arguments = ["-eo", "pid=,pgid="]
        let pipe = Pipe()
        proc.standardOutput = pipe
        proc.standardError = FileHandle.nullDevice
        do {
            try proc.run()
        } catch {
            return []
        }
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        proc.waitUntilExit()

        let text = String(decoding: data, as: UTF8.self)
        var matched: [pid_t] = []
        for line in text.split(whereSeparator: \.isNewline) {
            let parts = line.split(whereSeparator: \.isWhitespace)
            guard parts.count >= 2,
                  let pid = pid_t(parts[0]),
                  let pgid = pid_t(parts[1]),
                  targets.contains(pgid)
            else { continue }
            matched.append(pid)
        }
        return matched
    }

    /// Returns all listening TCP ports owned by `rootPIDs`, any of their descendants, OR any
    /// current members of `processGroups`.
    static func detectListeningPorts(
        forRootPIDs rootPIDs: [pid_t],
        processGroups: [pid_t] = []
    ) -> [UInt16] {
        let descendants = descendantPIDs(of: rootPIDs)
        let pgMembers = pidsInProcessGroups(processGroups)
        let pids = Array(Set(descendants + pgMembers))
        guard !pids.isEmpty else { return [] }

        let pidList = pids.map(String.init).joined(separator: ",")
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: "/usr/sbin/lsof")
        proc.arguments = ["-nP", "-Fn", "-iTCP", "-sTCP:LISTEN", "-a", "-p", pidList]
        let pipe = Pipe()
        proc.standardOutput = pipe
        proc.standardError = FileHandle.nullDevice
        do {
            try proc.run()
        } catch {
            return []
        }
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        proc.waitUntilExit()
        return parseListeningPorts(fromLsofOutput: String(decoding: data, as: UTF8.self))
    }

    /// Non-blocking loopback TCP connect probe to check whether `port` is currently accepting
    /// connections on `127.0.0.1` or `[::1]`.
    static func isPortListening(_ port: UInt16) -> Bool {
        probeIPv4Loopback(port) || probeIPv6Loopback(port)
    }

    private static func probeIPv4Loopback(_ port: UInt16) -> Bool {
        let fd = Darwin.socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else { return false }
        defer { Darwin.close(fd) }

        var tv = timeval(tv_sec: 0, tv_usec: 150_000)
        _ = setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))

        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = port.bigEndian
        addr.sin_addr = in_addr(s_addr: inet_addr("127.0.0.1"))

        let res = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sa in
                Darwin.connect(fd, sa, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        return res == 0
    }

    private static func probeIPv6Loopback(_ port: UInt16) -> Bool {
        let fd = Darwin.socket(AF_INET6, SOCK_STREAM, 0)
        guard fd >= 0 else { return false }
        defer { Darwin.close(fd) }

        var tv = timeval(tv_sec: 0, tv_usec: 150_000)
        _ = setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))

        var addr = sockaddr_in6()
        addr.sin6_len = UInt8(MemoryLayout<sockaddr_in6>.size)
        addr.sin6_family = sa_family_t(AF_INET6)
        addr.sin6_port = port.bigEndian
        addr.sin6_addr = in6addr_loopback

        let res = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sa in
                Darwin.connect(fd, sa, socklen_t(MemoryLayout<sockaddr_in6>.size))
            }
        }
        return res == 0
    }
}
