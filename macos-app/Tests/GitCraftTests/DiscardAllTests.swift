import Foundation
import XCTest
@testable import GitCraft

@MainActor
final class DiscardAllTests: XCTestCase {
    private var root: URL!
    private var repo: URL!

    override func setUp() async throws {
        root = temporaryFolderURL("discard-all")
        repo = root.appendingPathComponent("repo", isDirectory: true)
    }

    override func tearDown() async throws {
        try? FileManager.default.removeItem(at: root)
    }

    func testMenuPutsDiscardBelowCompareAfterASeparator() async throws {
        try makeTestRepository(at: repo)
        try write("edited\n", to: "README.md")
        let tab = try await openTab(changes: 1)
        defer { tab.stopWatcher() }

        let menu = tab.workingChangesMenu

        XCTAssertEqual(menu.count, 3)
        guard case let .submenu(compare, _) = menu[0] else { return XCTFail("Expected the compare submenu") }
        XCTAssertEqual(compare, "Compare Common Base with Working Tree")
        guard case .separator = menu[1] else { return XCTFail("Expected a separator") }
        guard case let .item(title, enabled, _, _) = menu[2] else { return XCTFail("Expected an item") }
        XCTAssertEqual(title, "Discard All Changes…")
        XCTAssertTrue(enabled)
    }

    func testDiscardIsDisabledWhenCleanBusyOrMidOperation() async throws {
        try makeTestRepository(at: repo)
        let tab = try await openTab(changes: 0)
        defer { tab.stopWatcher() }
        XCTAssertFalse(try discardItem(tab).enabled, "nothing to discard")

        try write("edited\n", to: "README.md")
        tab.refreshStatus()
        try await waitUntil { tab.totalChangesCount == 1 }
        XCTAssertTrue(try discardItem(tab).enabled)

        let blockers: [ReferenceWritableKeyPath<RepoTab, Bool>] = [
            \.isBusy, \.isMerging, \.isRebasing, \.isCherryPicking, \.isReverting,
        ]
        for blocker in blockers {
            tab[keyPath: blocker] = true
            XCTAssertFalse(try discardItem(tab).enabled, "\(blocker) blocks discarding")
            tab[keyPath: blocker] = false
        }

        tab.hasConflicts = true
        XCTAssertTrue(try discardItem(tab).enabled, "conflicts alone don't block discarding")
    }

    func testChoosingDiscardAsksFirstAndChangesNothing() async throws {
        try makeTestRepository(at: repo)
        try write("edited\n", to: "README.md")
        try write("new\n", to: "notes.txt")
        let tab = try await openTab(changes: 2)
        defer { tab.stopWatcher() }

        try discardItem(tab).action()

        let confirmation = try XCTUnwrap(tab.pendingConfirmation)
        guard case .discardAll(fileCount: 2, folderCount: 0) = confirmation else { return XCTFail("got \(confirmation)") }
        XCTAssertEqual(confirmation.title, "Discard all changes?")
        XCTAssertEqual(confirmation.confirmLabel, "Discard All")
        XCTAssertEqual(
            confirmation.message,
            "This discards all staged and unstaged changes in 2 files and deletes untracked files. Ignored files are kept. Discarded changes can't be recovered from GitCraft."
        )
        XCTAssertEqual(try read("README.md"), "edited\n")
        XCTAssertTrue(exists("notes.txt"))
    }

    /// Git lists an untracked folder as one entry however much it holds, so it isn't "a file".
    func testDialogDoesNotCountAnUntrackedFolderAsOneFile() async throws {
        try makeTestRepository(at: repo)
        try write("edited\n", to: "README.md")
        try write("one\n", to: "folder/one.txt")
        try write("two\n", to: "folder/deep/two.txt")
        let tab = try await openTab(changes: 2)
        defer { tab.stopWatcher() }

        try discardItem(tab).action()

        XCTAssertEqual(
            try XCTUnwrap(tab.pendingConfirmation).message,
            "This discards all staged and unstaged changes and deletes untracked files. Affected: 1 file and 1 untracked folder with everything in it. Ignored files are kept. Discarded changes can't be recovered from GitCraft."
        )
    }

    func testDialogMessageNamesOnlyFoldersWhenNoFilesChanged() {
        XCTAssertTrue(
            RepoTab.DestructiveAction.discardAll(fileCount: 0, folderCount: 2).message
                .contains("Affected: 2 untracked folders with everything in them. ")
        )
    }

    func testDialogMessageUsesTheSingularForOneFile() {
        XCTAssertTrue(
            RepoTab.DestructiveAction.discardAll(fileCount: 1, folderCount: 0).message
                .hasPrefix("This discards all staged and unstaged changes in 1 file ")
        )
    }

    func testConfirmingDiscardsStagedUnstagedAndUntrackedButKeepsIgnored() async throws {
        try makeTestRepository(at: repo)
        try write("ignored.log\n", to: ".git/info/exclude")
        try write("staged\n", to: "staged.txt")
        try git(["add", "staged.txt"], in: repo)
        try write("edited\n", to: "README.md")
        try write("new\n", to: "folder/deep/new.txt")
        try write("keep\n", to: "ignored.log")
        let tab = try await openTab(changes: 3)
        defer { tab.stopWatcher() }

        try await confirmDiscard(tab)

        XCTAssertEqual(try git(["status", "--porcelain"], in: repo), "")
        XCTAssertEqual(try read("README.md"), "hello\n")
        XCTAssertFalse(exists("staged.txt"))
        XCTAssertFalse(exists("folder"))
        XCTAssertTrue(exists("ignored.log"))
    }

    func testDiscardWorksInARepositoryWithNoCommits() async throws {
        try makeTestRepository(at: repo, commit: false)
        try write("staged\n", to: "staged.txt")
        try git(["add", "staged.txt"], in: repo)
        let tab = try await openTab(changes: 2)
        defer { tab.stopWatcher() }

        try await confirmDiscard(tab)

        XCTAssertFalse(exists("staged.txt"))
        XCTAssertFalse(exists("README.md"))
        XCTAssertNil(tab.errorMessage)
    }

    func testNothingIsDiscardedIfAMergeStartsWhileTheDialogIsOpen() async throws {
        try makeTestRepository(at: repo)
        try git(["switch", "-c", "other"], in: repo)
        try write("other\n", to: "README.md")
        try git(["commit", "-am", "other edit"], in: repo)
        try git(["switch", "main"], in: repo)
        try write("main\n", to: "README.md")
        try git(["commit", "-am", "main edit"], in: repo)
        try write("new\n", to: "notes.txt")
        let tab = try await openTab(changes: 1)
        defer { tab.stopWatcher() }
        try discardItem(tab).action()
        let confirmation = try XCTUnwrap(tab.pendingConfirmation)

        try gitExpectingConflict(["merge", "other"])
        tab.executeConfirmed(confirmation)
        try await waitUntil { tab.isMerging && !tab.isBusy }

        XCTAssertTrue(exists(".git/MERGE_HEAD"))
        XCTAssertTrue(exists("notes.txt"))
    }

    func testDiscardClearsConflictsLeftByApplyingAStash() async throws {
        try makeTestRepository(at: repo)
        try write("stashed\n", to: "README.md")
        try git(["stash"], in: repo)
        try write("committed\n", to: "README.md")
        try git(["commit", "-am", "other edit"], in: repo)
        try gitExpectingConflict(["stash", "apply"])
        let tab = try await openTab(changes: 1)
        defer { tab.stopWatcher() }
        XCTAssertTrue(tab.hasConflicts)
        XCTAssertTrue(try discardItem(tab).enabled)

        try await confirmDiscard(tab)

        XCTAssertEqual(try git(["status", "--porcelain"], in: repo), "")
        XCTAssertEqual(try read("README.md"), "committed\n")
    }

    func testDiscardInALinkedWorktreeLeavesTheMainCheckoutAlone() async throws {
        try makeTestRepository(at: repo)
        let linked = root.appendingPathComponent("linked", isDirectory: true)
        try git(["worktree", "add", "-b", "linked", linked.path], in: repo)
        try write("main work\n", to: "notes.txt")
        try "linked work\n".write(
            to: linked.appendingPathComponent("notes.txt"), atomically: true, encoding: .utf8
        )
        let tab = try await openTab(changes: 1, at: linked)
        defer { tab.stopWatcher() }

        try await confirmDiscard(tab)

        XCTAssertFalse(FileManager.default.fileExists(atPath: linked.appendingPathComponent("notes.txt").path))
        XCTAssertTrue(exists("notes.txt"))
    }

    // MARK: Helpers

    private func openTab(changes: Int, at url: URL? = nil) async throws -> RepoTab {
        let tab = try RepoTab(url: url ?? repo)
        tab.refreshStatus()
        try await waitUntil { !tab.currentBranch.isEmpty && tab.totalChangesCount == changes }
        return tab
    }

    private func discardItem(_ tab: RepoTab) throws -> (enabled: Bool, action: () -> Void) {
        guard case let .item(_, enabled, _, action) = try XCTUnwrap(tab.workingChangesMenu.last) else {
            throw CocoaError(.featureUnsupported, userInfo: [NSLocalizedDescriptionKey: "the last menu entry isn't an item"])
        }
        return (enabled, action)
    }

    private func confirmDiscard(_ tab: RepoTab) async throws {
        try discardItem(tab).action()
        tab.executeConfirmed(try XCTUnwrap(tab.pendingConfirmation))
        try await waitUntil { !tab.isBusy }
    }

    private func write(_ contents: String, to path: String) throws {
        let url = repo.appendingPathComponent(path)
        try FileManager.default.createDirectory(
            at: url.deletingLastPathComponent(), withIntermediateDirectories: true
        )
        try contents.write(to: url, atomically: true, encoding: .utf8)
    }

    private func read(_ path: String) throws -> String {
        try String(contentsOf: repo.appendingPathComponent(path), encoding: .utf8)
    }

    private func exists(_ path: String) -> Bool {
        FileManager.default.fileExists(atPath: repo.appendingPathComponent(path).path)
    }

    /// Runs a git command that is meant to stop on a conflict, which `git(_:in:)` would fail.
    private func gitExpectingConflict(_ arguments: [String]) throws {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/git")
        process.arguments = arguments
        process.currentDirectoryURL = repo
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        try process.run()
        process.waitUntilExit()
        XCTAssertNotEqual(process.terminationStatus, 0, "expected a conflict")
    }

    private func waitUntil(_ condition: () -> Bool) async throws {
        for _ in 0..<1000 {
            if condition() { return }
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTFail("Timed out waiting for the tab")
    }
}
