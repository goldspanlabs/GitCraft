import Darwin
@testable import GitCraft
import XCTest

@MainActor
final class WorkspaceServiceRunnerTests: XCTestCase {
    func testParseListeningPortsFromLsofOutput() {
        let sample = """
        p1234
        f5
        n127.0.0.1:3000
        f6
        n*:5173
        f7
        n[::1]:8080
        f8
        n127.0.0.1:50000->127.0.0.1:3000
        f9
        n[::]:3000
        """
        XCTAssertEqual(
            WorkspacePortDetector.parseListeningPorts(fromLsofOutput: sample),
            [3000, 5173, 8080]
        )
    }

    func testStartServicesOpensTrustGateForUntrustedRepoConfig() throws {
        let temp = FileManager.default.temporaryDirectory
            .appendingPathComponent("gitcraft-svc-trust-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: temp) }

        try initRepository(path: temp.path, initialBranch: "main")
        let cfgDir = temp.appendingPathComponent(".gitcraft")
        try FileManager.default.createDirectory(at: cfgDir, withIntermediateDirectories: true)
        let marker = temp.appendingPathComponent("should-not-exist")
        let toml = """
        [services.web]
        cmd = "touch '\(marker.path)'"
        base_port = 34567
        """
        try toml.write(to: cfgDir.appendingPathComponent("workspace.toml"), atomically: true, encoding: .utf8)

        let tab = try RepoTab(url: temp)
        WorkspaceServiceRunner.shared.startServices(for: temp.path, in: tab)

        // Must NOT start services; must open the trust confirmation sheet instead.
        XCTAssertFalse(WorkspaceServiceRunner.shared.isRunning(for: temp.path))
        XCTAssertFalse(FileManager.default.fileExists(atPath: marker.path))
        if case let .trustWorkspaceConfig(worktreePath, config, launchTerminal) = tab.activeSheet {
            XCTAssertEqual(worktreePath, RepoTab.canonicalPath(for: temp.path))
            XCTAssertTrue(config.requiresTrust)
            XCTAssertFalse(launchTerminal)
            XCTAssertEqual(config.services.count, 1)
            XCTAssertEqual(config.repoCommands.count, 1)
        } else {
            XCTFail("Expected activeSheet to be .trustWorkspaceConfig, got \(String(describing: tab.activeSheet))")
        }
    }

    func testProcessGroupSpawnsWithOwnPGIDAndTerminatesCleanly() throws {
        let temp = FileManager.default.temporaryDirectory
            .appendingPathComponent("gitcraft-pgid-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: temp) }

        let pid = WorkspaceServiceRunner.spawnInProcessGroup(
            command: "sleep 30 & wait",
            cwd: temp.path,
            workspaceEnv: [EnvVar(name: "GITCRAFT_WORKSPACE_INDEX", value: "0")]
        )
        let childPID = try XCTUnwrap(pid)
        XCTAssertEqual(getpgid(childPID), childPID)

        let running = RunningServiceProcess(serviceName: "sleeper", pid: childPID, allocatedPort: nil)
        running.terminateProcessGroup(timeoutMs: 500)

        // Process group must be gone (kill(-childPID, 0) fails with ESRCH).
        let alive = kill(-childPID, 0)
        XCTAssertNotEqual(alive, 0)
    }

    func testURLPolicyRejectsHostlessHTTPURLs() {
        XCTAssertFalse(WorkspaceURLPolicy.isAllowedWebURL(URL(string: "http:")!))
        XCTAssertFalse(WorkspaceURLPolicy.isAllowedWebURL(URL(string: "https:///foo")!))
        XCTAssertTrue(WorkspaceURLPolicy.isAllowedWebURL(URL(string: "http://localhost:3000")!))
    }

    func testTrustedServicesStartAndStopCleanly() throws {
        let temp = FileManager.default.temporaryDirectory
            .appendingPathComponent("gitcraft-svc-run-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: temp) }

        try initRepository(path: temp.path, initialBranch: "main")
        let cfgDir = temp.appendingPathComponent(".gitcraft")
        try FileManager.default.createDirectory(at: cfgDir, withIntermediateDirectories: true)
        let toml = """
        [services.sleeper]
        cmd = "sleep 30"
        """
        try toml.write(to: cfgDir.appendingPathComponent("workspace.toml"), atomically: true, encoding: .utf8)

        let tab = try RepoTab(url: temp)
        let cfg = try tab.session.getWorkspaceConfig(worktreePath: temp.path)
        let hash = try XCTUnwrap(cfg.repoConfigHash)
        try tab.session.trustWorkspaceConfig(configHash: hash)

        WorkspaceServiceRunner.shared.startServices(for: temp.path, in: tab)
        XCTAssertTrue(WorkspaceServiceRunner.shared.isRunning(for: temp.path))

        WorkspaceServiceRunner.shared.stopServices(for: temp.path, in: tab, runTeardown: false, synchronous: true)
        XCTAssertFalse(WorkspaceServiceRunner.shared.isRunning(for: temp.path))
    }

    func testDirtyWorktreeSafeRemoveKeepsServicesRunningUntilForceConfirmed() async throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("gitcraft-svc-wt-remove-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let repo = try makeTestRepository(at: root.appendingPathComponent("repo", isDirectory: true))
        let teardownMarker = root.appendingPathComponent("teardown-ran")
        let cfgDir = repo.appendingPathComponent(".gitcraft", isDirectory: true)
        try FileManager.default.createDirectory(at: cfgDir, withIntermediateDirectories: true)
        let toml = """
        [teardown]
        cmd = "pwd > '\(teardownMarker.path)'"

        [services.sleeper]
        cmd = "sleep 30"
        """
        try toml.write(
            to: cfgDir.appendingPathComponent("workspace.toml"),
            atomically: true,
            encoding: .utf8
        )
        try git(["add", ".gitcraft/workspace.toml"], in: repo)
        try git(["commit", "-m", "Add workspace config"], in: repo)

        let linked = root.appendingPathComponent("linked", isDirectory: true)
        try git(["worktree", "add", "-b", "linked", linked.path], in: repo)

        let tab = try RepoTab(url: repo)
        defer {
            WorkspaceServiceRunner.shared.stopServices(
                for: linked.path,
                in: tab,
                runTeardown: false,
                synchronous: true
            )
            tab.stopWatcher()
        }

        let cfg = try tab.session.getWorkspaceConfig(worktreePath: linked.path)
        let hash = try XCTUnwrap(cfg.repoConfigHash)
        try tab.session.trustWorkspaceConfig(configHash: hash)

        WorkspaceServiceRunner.shared.startServices(for: linked.path, in: tab)
        XCTAssertTrue(WorkspaceServiceRunner.shared.isRunning(for: linked.path))

        // Make the linked worktree dirty so a safe remove must ask for force confirmation.
        try "dirty\n".write(
            to: linked.appendingPathComponent("scratch.txt"),
            atomically: true,
            encoding: .utf8
        )

        tab.removeWorktree(path: linked.path, label: "linked", force: false)
        let promptDeadline = Date().addingTimeInterval(10)
        while Date() < promptDeadline {
            if case .forceRemoveWorktree = tab.pendingConfirmation { break }
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        guard case .forceRemoveWorktree = tab.pendingConfirmation else {
            return XCTFail("expected .forceRemoveWorktree confirmation, got \(String(describing: tab.pendingConfirmation))")
        }
        XCTAssertTrue(
            WorkspaceServiceRunner.shared.isRunning(for: linked.path),
            "safe remove refused on a dirty worktree must not stop services"
        )
        XCTAssertFalse(
            FileManager.default.fileExists(atPath: teardownMarker.path),
            "safe remove refused on a dirty worktree must not run [teardown]"
        )

        // Confirming force removal stops services, runs [teardown] in the worktree directory, and removes it.
        tab.executeConfirmed(try XCTUnwrap(tab.pendingConfirmation))
        let removeDeadline = Date().addingTimeInterval(10)
        while Date() < removeDeadline, FileManager.default.fileExists(atPath: linked.path) || tab.isBusy {
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTAssertFalse(FileManager.default.fileExists(atPath: linked.path))
        XCTAssertFalse(WorkspaceServiceRunner.shared.isRunning(for: linked.path))
        XCTAssertTrue(
            FileManager.default.fileExists(atPath: teardownMarker.path),
            "confirmed force remove must run [teardown] before deleting the worktree directory"
        )
    }
}
