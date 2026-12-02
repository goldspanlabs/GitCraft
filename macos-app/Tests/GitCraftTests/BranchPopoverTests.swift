@testable import GitCraft
import XCTest

@MainActor
final class BranchPopoverTests: XCTestCase {
    private func makeBranch(
        name: String,
        isRemote: Bool = false,
        isHead: Bool = false,
        isDefault: Bool = false,
        oid: String = "abc1234"
    ) -> BranchInfo {
        BranchInfo(
            name: name,
            fullRef: isRemote ? "refs/remotes/\(name)" : "refs/heads/\(name)",
            isRemote: isRemote,
            isHead: isHead,
            targetOidHex: oid,
            ahead: 0,
            behind: 0,
            isMerged: false,
            isDefault: isDefault
        )
    }

    private func makeWorkspace(
        path: String,
        slot: UInt32,
        branch: String?,
        label: String? = nil,
        isMain: Bool = false,
        isPrunable: Bool = false
    ) -> WorkspaceInfo {
        WorkspaceInfo(
            path: path,
            slot: slot,
            name: URL(fileURLWithPath: path).lastPathComponent,
            label: label,
            branch: branch,
            headOidHex: "abc1234",
            isMain: isMain,
            isDetached: branch == nil,
            isLocked: false,
            lockReason: nil,
            isPrunable: isPrunable,
            dirtyCount: 0,
            ports: [],
            env: []
        )
    }

    func testOtherWorkspaceBadgePrefersCustomLabelAndIgnoresCurrentOrPrunable() {
        let mainPath = "/tmp/repo"
        let slot1Path = "/tmp/repo-slot1"
        let prunablePath = "/tmp/repo-stale"

        let workspaces = [
            makeWorkspace(path: mainPath, slot: 0, branch: "main", isMain: true),
            makeWorkspace(path: slot1Path, slot: 1, branch: "feature/login", label: "Login UI"),
            makeWorkspace(path: prunablePath, slot: 2, branch: "feature/stale", isPrunable: true),
        ]

        let mainBranch = makeBranch(name: "main", isHead: true, isDefault: true)
        let loginBranch = makeBranch(name: "feature/login")
        let staleBranch = makeBranch(name: "feature/stale")
        let remoteLogin = makeBranch(name: "origin/feature/login", isRemote: true)

        // Current workspace's own branch is not flagged as "other workspace".
        XCTAssertNil(BranchPopoverLogic.otherWorkspace(
            for: mainBranch,
            activeCheckoutPath: mainPath,
            workspaces: workspaces,
            worktrees: [],
            defaultLabel: { "slot \($0.slot)" }
        ))

        // Branch checked out in another active workspace shows its custom label.
        let badge = BranchPopoverLogic.otherWorkspace(
            for: loginBranch,
            activeCheckoutPath: mainPath,
            workspaces: workspaces,
            worktrees: [],
            defaultLabel: { "slot \($0.slot)" }
        )
        XCTAssertEqual(badge, BranchWorkspaceBadge(path: slot1Path, label: "Login UI"))

        // Prunable workspace is ignored so the branch stays checkable-out.
        XCTAssertNil(BranchPopoverLogic.otherWorkspace(
            for: staleBranch,
            activeCheckoutPath: mainPath,
            workspaces: workspaces,
            worktrees: [],
            defaultLabel: { "slot \($0.slot)" }
        ))

        // Remote branches never resolve to another local workspace.
        XCTAssertNil(BranchPopoverLogic.otherWorkspace(
            for: remoteLogin,
            activeCheckoutPath: mainPath,
            workspaces: workspaces,
            worktrees: [],
            defaultLabel: { "slot \($0.slot)" }
        ))
    }

    func testOtherWorkspaceBadgeFallsBackToDefaultLabelWhenCustomLabelIsBlank() {
        let workspaces = [
            makeWorkspace(path: "/tmp/repo-slot2", slot: 2, branch: "feature/api", label: "   "),
        ]
        let branch = makeBranch(name: "feature/api")

        let badge = BranchPopoverLogic.otherWorkspace(
            for: branch,
            activeCheckoutPath: "/tmp/repo",
            workspaces: workspaces,
            worktrees: [],
            defaultLabel: { "slot \($0.slot)" }
        )
        XCTAssertEqual(badge, BranchWorkspaceBadge(path: "/tmp/repo-slot2", label: "slot 2"))
    }

    func testSelectionActionResolvesCurrentOtherWorkspaceAndCheckout() {
        let headBranch = makeBranch(name: "main", isHead: true, oid: "1111111")
        XCTAssertEqual(
            BranchPopoverLogic.selectionAction(for: headBranch, otherWorkspace: nil),
            .revealCurrent(oidHex: "1111111")
        )

        let otherBranch = makeBranch(name: "feature/ui")
        let badge = BranchWorkspaceBadge(path: "/tmp/repo-ui", label: "slot 1")
        XCTAssertEqual(
            BranchPopoverLogic.selectionAction(for: otherBranch, otherWorkspace: badge),
            .switchWorkspace(path: "/tmp/repo-ui")
        )

        let freeBranch = makeBranch(name: "feature/free")
        XCTAssertEqual(
            BranchPopoverLogic.selectionAction(for: freeBranch, otherWorkspace: nil),
            .checkout(branchName: "feature/free")
        )
    }

    func testFilterMatchesCaseInsensitivelyAndTrimsWhitespace() {
        let branches = [
            makeBranch(name: "main"),
            makeBranch(name: "feature/Branch-Picker"),
            makeBranch(name: "fix/crash"),
        ]

        XCTAssertEqual(BranchPopoverLogic.filter(branches, query: "   ").map(\.name), [
            "main",
            "feature/Branch-Picker",
            "fix/crash",
        ])
        XCTAssertEqual(
            BranchPopoverLogic.filter(branches, query: "  branch ").map(\.name),
            ["feature/Branch-Picker"]
        )
    }
}
