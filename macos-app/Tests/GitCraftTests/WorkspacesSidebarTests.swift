@testable import GitCraft
import XCTest

@MainActor
final class WorkspacesSidebarTests: XCTestCase {
    func testLocalBranchNameStripsRemotePrefixIncludingSlashedRemotes() {
        XCTAssertEqual(NewWorktreeSheet.localBranchName(forRemoteRef: "origin/feature/login"), "feature/login")
        XCTAssertEqual(NewWorktreeSheet.localBranchName(forRemoteRef: "upstream/main"), "main")
        XCTAssertEqual(
            NewWorktreeSheet.localBranchName(
                forRemoteRef: "company/origin/feature/x",
                remoteNames: ["origin", "company/origin"]
            ),
            "feature/x"
        )
        XCTAssertEqual(NewWorktreeSheet.localBranchName(forRemoteRef: "standalone"), "standalone")
    }

    func testSuggestedWorkspacePathNormalizesSlashesAndSpaces() {
        let path = NewWorktreeSheet.suggestedPath(repoPath: "/tmp/GitCraft", suffix: "feature/my branch")
        XCTAssertEqual(path, "/tmp/GitCraft-feature-my-branch")
    }

    func testURLPolicyOnlyAllowsHTTPAndHTTPS() {
        XCTAssertTrue(WorkspaceURLPolicy.isAllowedWebURL(URL(string: "http://localhost:3000")!))
        XCTAssertTrue(WorkspaceURLPolicy.isAllowedWebURL(URL(string: "https://127.0.0.1:8443/app")!))
        XCTAssertFalse(WorkspaceURLPolicy.isAllowedWebURL(URL(string: "file:///etc/passwd")!))
        XCTAssertFalse(WorkspaceURLPolicy.isAllowedWebURL(URL(string: "javascript:alert(1)")!))
    }

    func testWorkspaceRuntimeStateKeyedByCanonicalPathAndPrunedOnRemoval() throws {
        let temp = FileManager.default.temporaryDirectory
            .appendingPathComponent("gitcraft-ws-test-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: temp) }

        try initRepository(path: temp.path, initialBranch: "main")
        let tab = try RepoTab(url: temp)

        let canonical = RepoTab.canonicalPath(for: temp.path)
        XCTAssertEqual(tab.runtimeState(for: temp.path).attention, .idle)

        tab.updateRuntimeState(for: temp.path) { state in
            state.attention = .waitingForInput(message: "Approve tool call?")
            state.livePorts = [
                LiveServicePort(
                    serviceName: "web",
                    port: 3000,
                    url: URL(string: "http://localhost:3000"),
                    isDetected: false
                ),
            ]
        }

        let fetched = tab.runtimeState(for: canonical)
        XCTAssertEqual(fetched.attention, .waitingForInput(message: "Approve tool call?"))
        XCTAssertEqual(fetched.livePorts.count, 1)
        XCTAssertEqual(fetched.livePorts.first?.port, 3000)

        let ws = WorkspaceInfo(
            path: canonical,
            slot: 0,
            name: temp.lastPathComponent,
            label: nil,
            branch: "main",
            headOidHex: "",
            isMain: true,
            isDetached: false,
            isLocked: false,
            lockReason: nil,
            isPrunable: false,
            dirtyCount: 0,
            ports: [],
            env: []
        )
        XCTAssertEqual(tab.effectiveAttention(for: ws), .waitingForInput(message: "Approve tool call?"))

        // Pruning drops entries whose worktree paths are no longer active.
        tab.pruneWorkspaceRuntimeState(keeping: ["/some/other/worktree"])
        XCTAssertEqual(tab.runtimeState(for: canonical).attention, .idle)
        XCTAssertTrue(tab.runtimeState(for: canonical).livePorts.isEmpty)
    }
}
