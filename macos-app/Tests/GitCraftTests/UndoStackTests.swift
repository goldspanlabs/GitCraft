import XCTest
@testable import GitCraft

/// The undo stack against a real repository: what gets recorded, what Undo puts back, and when
/// steps are dropped.
final class UndoStackTests: XCTestCase {
    private var root: URL!
    private var repo: URL!

    private static let repoTemplate = CachedRepoTemplate("gitcraft-undo-repo") { url in
        try makeTestRepository(at: url)
        try git(["checkout", "-q", "-b", "other"], in: url)
        try "picked\n".write(to: url.appendingPathComponent("picked.txt"), atomically: true, encoding: .utf8)
        try git(["add", "picked.txt"], in: url)
        try git(["commit", "-q", "-m", "pick me"], in: url)
        try git(["checkout", "-q", "main"], in: url)
    }

    override func setUpWithError() throws {
        root = temporaryFolderURL("gitcraft-undo-test")
        repo = try Self.repoTemplate.clone(to: root.appendingPathComponent("repo", isDirectory: true))
    }

    override func tearDownWithError() throws {
        try? FileManager.default.removeItem(at: root)
    }

    private func rev(_ name: String) throws -> String {
        try git(["rev-parse", name], in: repo).trimmingCharacters(in: .whitespacesAndNewlines)
    }

    @MainActor
    private func waitFor(_ what: String, timeout: TimeInterval = 15, _ condition: () throws -> Bool) async throws {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            if try condition() { return }
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTFail("timed out waiting for \(what)")
    }

    @MainActor
    private func cherryPickOther(_ tab: RepoTab) async throws {
        tab.cherryPick(try rev("other"))
        try await waitFor("the cherry-pick to be recorded") { tab.latestUndo != nil && !tab.isBusy }
    }

    @MainActor
    func testCherryPickRecordsAStepAndShowsAnUndoButton() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }

        try await cherryPickOther(tab)

        XCTAssertEqual(tab.undoStack.map(\.actionName), ["Cherry Pick"])
        let toast = try XCTUnwrap(tab.toasts.last)
        XCTAssertEqual(toast.action?.title, "Undo")
        XCTAssertEqual(toast.action?.undoEntryID, tab.latestUndo?.id)
        XCTAssertTrue(tab.toastActionEnabled(toast))
    }

    @MainActor
    func testUndoPutsTheBranchBackAndClearsTheStep() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        let before = try rev("main")

        try await cherryPickOther(tab)
        XCTAssertNotEqual(try rev("main"), before)

        tab.undo()
        try await waitFor("the undo") { try !tab.isBusy && self.rev("main") == before }

        XCTAssertTrue(tab.undoStack.isEmpty)
        XCTAssertFalse(FileManager.default.fileExists(atPath: repo.appendingPathComponent("picked.txt").path))
        XCTAssertFalse(tab.toasts.contains { $0.action != nil }, "the Undo note goes with its step")
        XCTAssertNil(tab.errorMessage)
    }

    @MainActor
    func testStepsUndoNewestFirst() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        let start = try rev("main")

        try await cherryPickOther(tab)
        let afterPick = try rev("main")
        let first = try XCTUnwrap(tab.latestUndo)
        tab.revertCommit(afterPick)
        try await waitFor("the revert") { tab.undoStack.count == 2 && !tab.isBusy }

        // The older step's button waits for the newer one.
        let olderToast = try XCTUnwrap(tab.toasts.first { $0.action?.undoEntryID == first.id })
        XCTAssertFalse(tab.toastActionEnabled(olderToast))
        tab.undo(first.id)
        XCTAssertEqual(tab.undoStack.count, 2, "undoing an older step directly does nothing")

        tab.undo()
        try await waitFor("the revert to be undone") { try !tab.isBusy && self.rev("main") == afterPick }
        XCTAssertEqual(tab.latestUndo?.id, first.id)
        XCTAssertTrue(tab.toastActionEnabled(olderToast))

        tab.undo()
        try await waitFor("the cherry-pick to be undone") { try !tab.isBusy && self.rev("main") == start }
        XCTAssertTrue(tab.undoStack.isEmpty)
    }

    @MainActor
    func testAChangeMadeElsewhereClearsTheStack() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }

        try await cherryPickOther(tab)
        try "more\n".write(to: repo.appendingPathComponent("README.md"), atomically: true, encoding: .utf8)
        try git(["commit", "-q", "-am", "made in a terminal"], in: repo)
        tab.refresh()

        try await waitFor("the stale step to be dropped") { tab.undoStack.isEmpty }
        XCTAssertFalse(tab.toasts.contains { $0.action != nil })
    }

    @MainActor
    func testResettingToTheCurrentCommitRecordsNothing() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }

        tab.resetTo(try rev("main"), mode: .soft)
        try await waitFor("the reset's note") { !tab.toasts.isEmpty && !tab.isBusy }

        XCTAssertTrue(tab.undoStack.isEmpty)
        XCTAssertNil(tab.toasts.last?.action, "nothing moved, so no Undo button")
    }

    private func write(_ name: String, _ contents: String) throws {
        try contents.write(to: repo.appendingPathComponent(name), atomically: true, encoding: .utf8)
    }

    private func read(_ name: String) throws -> String {
        try String(contentsOf: repo.appendingPathComponent(name), encoding: .utf8)
    }

    /// `git status --porcelain`, which tells staged, unstaged and untracked apart.
    private func porcelain() throws -> [String] {
        try git(["status", "--porcelain"], in: repo).split(separator: "\n").map(String.init)
    }

    /// A second commit on main, then a staged and an unstaged edit on top: the state a reset
    /// back to the first commit changes, and its undo must put back.
    private func commitAndEditOnMain() throws -> (first: String, second: String) {
        let first = try rev("main")
        try write("README.md", "second\n")
        try git(["commit", "-q", "-am", "second"], in: repo)
        try write("staged.txt", "staged\n")
        try git(["add", "staged.txt"], in: repo)
        try write("README.md", "unstaged edit\n")
        return (first, try rev("main"))
    }

    // MARK: Each undoable action

    @MainActor
    func testUndoingASoftResetRestoresTheBranchAndItsStagedChanges() async throws {
        let (first, second) = try commitAndEditOnMain()
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        let statusBefore = try porcelain()

        tab.resetTo(first, mode: .soft)
        try await waitFor("the soft reset") { try !tab.isBusy && self.rev("main") == first && tab.latestUndo != nil }
        XCTAssertEqual(tab.undoMenuTitle, "Undo Reset")

        tab.undo()
        try await waitFor("the undo") { try !tab.isBusy && self.rev("main") == second && tab.undoStack.isEmpty }
        XCTAssertEqual(try porcelain(), statusBefore, "staged and unstaged changes are as they were")
        XCTAssertEqual(try read("README.md"), "unstaged edit\n")
        XCTAssertNil(tab.errorMessage)
    }

    @MainActor
    func testUndoingAMixedResetRestoresTheBranchAndKeepsTheFiles() async throws {
        let (first, second) = try commitAndEditOnMain()
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }

        tab.resetTo(first, mode: .mixed)
        try await waitFor("the mixed reset") { try !tab.isBusy && self.rev("main") == first && tab.latestUndo != nil }

        tab.undo()
        try await waitFor("the undo") { try !tab.isBusy && self.rev("main") == second && tab.undoStack.isEmpty }
        // Git doesn't keep the earlier staging, so the staged file comes back unstaged.
        XCTAssertEqual(try porcelain(), [" M README.md", "?? staged.txt"])
        XCTAssertEqual(try read("README.md"), "unstaged edit\n")
        XCTAssertEqual(try read("staged.txt"), "staged\n")
        tab.redo()
        try await waitFor("the mixed reset to be redone") {
            try !tab.isBusy && self.rev("main") == first
        }
        XCTAssertEqual(try porcelain(), [" M README.md", "?? staged.txt"])
        XCTAssertEqual(try read("README.md"), "unstaged edit\n")
        XCTAssertEqual(try read("staged.txt"), "staged\n")
    }

    @MainActor
    func testUndoingARevertBringsTheChangeBack() async throws {
        try write("README.md", "changed\n")
        try git(["commit", "-q", "-am", "change readme"], in: repo)
        let change = try rev("main")
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }

        tab.revertCommit(change)
        try await waitFor("the revert") { tab.latestUndo != nil && !tab.isBusy }
        XCTAssertEqual(try read("README.md"), "hello\n")
        XCTAssertEqual(tab.undoMenuTitle, "Undo Revert")
        let reverted = try rev("main")

        tab.undo()
        try await waitFor("the undo") { try !tab.isBusy && self.rev("main") == change && tab.undoStack.isEmpty }
        XCTAssertEqual(try read("README.md"), "changed\n")
        XCTAssertEqual(try porcelain(), [])
        tab.redo()
        try await waitFor("the revert to be redone") {
            try !tab.isBusy && self.rev("main") == reverted
        }
        XCTAssertEqual(try read("README.md"), "hello\n")
        XCTAssertEqual(try porcelain(), [])
    }

    @MainActor
    func testUndoingACherryPickKeepsUnrelatedLocalEdits() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        let before = try rev("main")
        try write("README.md", "local edit\n")

        try await cherryPickOther(tab)
        tab.undo()
        try await waitFor("the undo") { try !tab.isBusy && self.rev("main") == before && tab.undoStack.isEmpty }

        XCTAssertFalse(FileManager.default.fileExists(atPath: repo.appendingPathComponent("picked.txt").path))
        XCTAssertEqual(try read("README.md"), "local edit\n", "an edit to another file survives the undo")
        XCTAssertEqual(try porcelain(), [" M README.md"])
    }

    // MARK: What isn't undoable

    @MainActor
    func testAHardResetRecordsNoUndo() async throws {
        let (first, _) = try commitAndEditOnMain()
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }

        tab.resetTo(first, mode: .hard)
        let confirmation = try XCTUnwrap(tab.pendingConfirmation, "a hard reset asks first")
        tab.executeConfirmed(confirmation)
        try await waitFor("the hard reset") { try !tab.isBusy && self.rev("main") == first }

        XCTAssertTrue(tab.undoStack.isEmpty, "the discarded changes can't be brought back")
        XCTAssertFalse(tab.canUndo)
    }

    @MainActor
    func testAConflictingCherryPickRecordsNoUndo() async throws {
        try git(["checkout", "-q", "other"], in: repo)
        try write("README.md", "other side\n")
        try git(["commit", "-q", "-am", "other readme"], in: repo)
        try git(["checkout", "-q", "main"], in: repo)
        try write("README.md", "main side\n")
        try git(["commit", "-q", "-am", "main readme"], in: repo)
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }

        tab.cherryPick(try rev("other"))
        try await waitFor("the conflict to be reported") { tab.errorMessage != nil && !tab.isBusy }

        XCTAssertTrue(tab.undoStack.isEmpty, "the banner's Abort covers a stopped cherry-pick")
        XCTAssertFalse(tab.toasts.contains { $0.action != nil })
        try git(["cherry-pick", "--abort"], in: repo)
    }

    // MARK: Refusal and labels

    @MainActor
    func testAStaleUndoIsRefusedAndChangesNothing() async throws {
        let tab = try RepoTab(url: repo)
        // Let the first load finish (it prunes the stack once), and stop the watcher, so
        // nothing prunes the stale step before the undo runs.
        tab.refresh()
        try await waitFor("the first load") { !tab.branches.isEmpty && !tab.isBusy }
        tab.stopWatcher()
        let main = try rev("main")

        // A step whose "after" isn't where HEAD is: what's left once the branch moved on.
        let stale = HeadMove(
            before: HeadPosition(oid: main, branch: "refs/heads/main"),
            after: HeadPosition(oid: try rev("other"), branch: "refs/heads/main")
        )
        tab.recordUndo(actionName: "Cherry Pick", step: .moveHead(stale, mode: .keep), message: "Cherry-picked.")
        tab.undo()
        try await waitFor("the refusal") { tab.errorMessage != nil && !tab.isBusy }
        // Checked after the refusal, off the main thread, so it goes a moment later.
        try await waitFor("the stale step to go") { tab.undoStack.isEmpty }

        XCTAssertEqual(try rev("main"), main, "the refused undo leaves the branch alone")
        XCTAssertFalse(tab.toasts.contains { $0.action != nil }, "and its note goes too")
        XCTAssertTrue(tab.errorMessage?.contains("nothing to undo") == true, tab.errorMessage ?? "")
    }

    @MainActor
    func testTheMenuTitleNamesTheLatestStep() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        XCTAssertEqual(tab.undoMenuTitle, RepoTab.genericUndoTitle)
        XCTAssertFalse(tab.canUndo)

        try await cherryPickOther(tab)

        XCTAssertEqual(tab.undoMenuTitle, "Undo Cherry Pick")
        XCTAssertTrue(tab.canUndo)
    }

    @MainActor
    func testTheDoneNoteSaysWhereTheBranchIsNow() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        let before = try rev("main")

        try await cherryPickOther(tab)
        tab.undo()
        try await waitFor("the undo") { tab.undoStack.isEmpty && !tab.isBusy }

        XCTAssertEqual(
            tab.toasts.last?.message,
            "Undid Cherry Pick. \"main\" is back at \(before.shortOid)."
        )
    }

    @MainActor
    func testAnUndoRefusedOverALocalEditIsKeptForLater() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        let before = try rev("main")

        try await cherryPickOther(tab)
        let picked = try rev("main")
        // An edit on top of the picked file: `reset --keep` won't overwrite it.
        try write("picked.txt", "edited after the pick\n")
        tab.undo()
        try await waitFor("the refusal") { tab.errorMessage != nil && !tab.isBusy }
        // Give the after-refusal check time to run; it must keep the step.
        try await Task.sleep(nanoseconds: 500_000_000)

        XCTAssertEqual(try rev("main"), picked, "nothing moved")
        XCTAssertEqual(tab.undoStack.count, 1, "the step still applies, so it stays")
        XCTAssertEqual(try read("picked.txt"), "edited after the pick\n")

        // Once the edit is out of the way, the same Undo works.
        try git(["checkout", "--", "picked.txt"], in: repo)
        tab.errorMessage = nil
        tab.undo()
        try await waitFor("the undo") { try !tab.isBusy && self.rev("main") == before && tab.undoStack.isEmpty }
    }

    @MainActor
    func testUndoWaitsWhileOtherChangesAreStaged() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        let before = try rev("main")

        try await cherryPickOther(tab)
        try write("README.md", "staged edit\n")
        try git(["add", "README.md"], in: repo)
        tab.undo()
        try await waitFor("the refusal") { tab.errorMessage != nil && !tab.isBusy }
        try await Task.sleep(nanoseconds: 500_000_000)

        XCTAssertTrue(tab.errorMessage?.contains("staged") == true, tab.errorMessage ?? "")
        XCTAssertEqual(try porcelain(), ["M  README.md"], "the staging is untouched")
        XCTAssertEqual(tab.undoStack.count, 1, "the step waits for the staging to go")

        try git(["reset", "-q", "README.md"], in: repo)
        tab.errorMessage = nil
        tab.undo()
        try await waitFor("the undo") { try !tab.isBusy && self.rev("main") == before }
    }

    @MainActor
    func testASecondHistoryChangeWaitsForTheFirst() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        let main = try rev("main")

        tab.isBusy = true
        tab.cherryPick(try rev("other"))
        tab.isBusy = false
        try await Task.sleep(nanoseconds: 500_000_000)

        XCTAssertEqual(try rev("main"), main, "nothing ran while busy")
        XCTAssertTrue(tab.undoStack.isEmpty)
    }

    @MainActor
    func testSwitchingCheckoutClearsUndoHistory() async throws {
        let linked = root.appendingPathComponent("linked", isDirectory: true)
        try git(["worktree", "add", "-q", "-b", "linked", linked.path], in: repo)
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }

        try await cherryPickOther(tab)
        XCTAssertNotNil(tab.latestUndo)

        let target = try XCTUnwrap(tab.worktrees.first { !$0.isMain && !$0.isPrunable })
        tab.switchCheckout(to: target.path)
        XCTAssertEqual(tab.activeCheckoutPath, target.path)

        XCTAssertTrue(tab.undoStack.isEmpty, "steps don't follow the tab to another checkout")
        XCTAssertTrue(tab.redoStack.isEmpty)
        XCTAssertFalse(tab.toasts.contains { $0.action != nil })
    }

    @MainActor
    func testPruningWaitsWhileAnActionRuns() async throws {
        let tab = try RepoTab(url: repo)
        tab.refresh()
        try await waitFor("the first load") { !tab.branches.isEmpty && !tab.isBusy }
        tab.stopWatcher()
        let main = try rev("main")
        // Stale on purpose: HEAD isn't at its "after".
        let stale = HeadMove(
            before: HeadPosition(oid: main, branch: "refs/heads/main"),
            after: HeadPosition(oid: try rev("other"), branch: "refs/heads/main")
        )
        tab.recordUndo(actionName: "Cherry Pick", step: .moveHead(stale, mode: .keep), message: "Cherry-picked.")

        // While busy, an action may have moved HEAD without having recorded its step yet.
        tab.isBusy = true
        tab.pruneUndoStack()
        try await Task.sleep(nanoseconds: 500_000_000)
        XCTAssertEqual(tab.undoStack.count, 1, "nothing is pruned mid-action")

        tab.isBusy = false
        tab.pruneUndoStack()
        try await waitFor("the prune") { tab.undoStack.isEmpty }
    }

    // MARK: Redo

    @MainActor
    func testRedoDoesACherryPickAgainAndOffersUndo() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        let before = try rev("main")
        try write("README.md", "local edit\n")

        try await cherryPickOther(tab)
        let picked = try rev("main")
        tab.undo()
        try await waitFor("the undo") { try !tab.isBusy && self.rev("main") == before && tab.latestRedo != nil }
        XCTAssertEqual(tab.redoMenuTitle, "Redo Cherry Pick")
        XCTAssertTrue(tab.canRedo)

        tab.redo()
        try await waitFor("the redo") { try !tab.isBusy && self.rev("main") == picked && tab.latestUndo != nil }

        XCTAssertTrue(tab.redoStack.isEmpty)
        XCTAssertEqual(tab.undoMenuTitle, "Undo Cherry Pick")
        XCTAssertTrue(FileManager.default.fileExists(atPath: repo.appendingPathComponent("picked.txt").path))
        XCTAssertEqual(try read("README.md"), "local edit\n", "redo keeps local edits too")
        let note = try XCTUnwrap(tab.toasts.last)
        XCTAssertTrue(note.message.hasPrefix("Redid Cherry Pick."), note.message)
        XCTAssertEqual(note.action?.undoEntryID, tab.latestUndo?.id, "the redo can be undone again")
    }

    @MainActor
    func testRedoingASoftResetMovesTheBranchBackDown() async throws {
        let (first, second) = try commitAndEditOnMain()
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }

        tab.resetTo(first, mode: .soft)
        try await waitFor("the reset") { try !tab.isBusy && self.rev("main") == first && tab.latestUndo != nil }
        let statusAfterReset = try porcelain()
        tab.undo()
        try await waitFor("the undo") { try !tab.isBusy && self.rev("main") == second && tab.latestRedo != nil }

        tab.redo()
        try await waitFor("the redo") { try !tab.isBusy && self.rev("main") == first }
        XCTAssertEqual(try porcelain(), statusAfterReset, "the reset's changes are staged again")
    }

    @MainActor
    func testANewActionClearsRedo() async throws {
        try write("README.md", "changed\n")
        try git(["commit", "-q", "-am", "change readme"], in: repo)
        let change = try rev("main")
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }

        try await cherryPickOther(tab)
        tab.undo()
        try await waitFor("the undo") { tab.latestRedo != nil && !tab.isBusy }

        tab.revertCommit(change)
        try await waitFor("the revert") { tab.latestUndo?.actionName == "Revert" && !tab.isBusy }
        XCTAssertTrue(tab.redoStack.isEmpty)
        XCTAssertFalse(tab.canRedo)
        XCTAssertEqual(tab.redoMenuTitle, RepoTab.genericRedoTitle)
    }

    @MainActor
    func testAResetThatDoesntMoveHeadStillClearsRedo() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }

        try await cherryPickOther(tab)
        tab.undo()
        try await waitFor("the undo") { tab.latestRedo != nil && !tab.isBusy }

        // A mixed reset to where HEAD already is moves nothing, but still unstages.
        tab.resetTo(try rev("main"), mode: .mixed)
        try await waitFor("the reset") { tab.redoStack.isEmpty && !tab.isBusy }
        XCTAssertFalse(tab.canRedo)
    }

    @MainActor
    func testAHardResetClearsRedo() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }

        try await cherryPickOther(tab)
        tab.undo()
        try await waitFor("the undo") { tab.latestRedo != nil && !tab.isBusy }

        tab.resetTo(try rev("main"), mode: .hard)
        tab.executeConfirmed(try XCTUnwrap(tab.pendingConfirmation))
        try await waitFor("the hard reset") { tab.redoStack.isEmpty && !tab.isBusy }
    }

    @MainActor
    func testAStaleRedoIsRefusedAndDropped() async throws {
        let tab = try RepoTab(url: repo)
        tab.refresh()
        try await waitFor("the first load") { !tab.branches.isEmpty && !tab.isBusy }
        tab.stopWatcher()
        let main = try rev("main")

        // Redo would move main from `other` to here, but main isn't at `other`.
        let stale = HeadMove(
            before: HeadPosition(oid: main, branch: "refs/heads/main"),
            after: HeadPosition(oid: try rev("other"), branch: "refs/heads/main")
        )
        tab.redoStack.append(RepoTab.UndoEntry(actionName: "Cherry Pick", step: .moveHead(stale, mode: .keep)))
        tab.redo()
        try await waitFor("the refusal") { tab.errorMessage != nil && !tab.isBusy }
        try await waitFor("the stale step to go") { tab.redoStack.isEmpty }

        XCTAssertEqual(try rev("main"), main)
    }

    func testAnInverseRunsTheSameMoveBackwards() {
        let a = HeadPosition(oid: String(repeating: "a", count: 40), branch: "refs/heads/main")
        let b = HeadPosition(oid: String(repeating: "b", count: 40), branch: "refs/heads/main")
        guard case let .moveHead(move, mode) = UndoStep.moveHead(HeadMove(before: a, after: b), mode: .soft).inverse else {
            return XCTFail("a head move's inverse is a head move")
        }
        XCTAssertEqual(move, HeadMove(before: b, after: a))
        XCTAssertEqual(mode, .soft, "redo uses the same mode as the undo")
    }

    // MARK: Keys and menu titles

    func testTextFocusKeepsTheUndoKeys() {
        XCTAssertEqual(
            UndoKeyRouting.route(firstResponderIsText: false, keyWindowIsRepository: true, hasRepositoryStep: true),
            .repository
        )
        XCTAssertEqual(
            UndoKeyRouting.route(firstResponderIsText: true, keyWindowIsRepository: true, hasRepositoryStep: true),
            .text,
            "typing in the commit message undoes typing"
        )
        XCTAssertEqual(
            UndoKeyRouting.route(firstResponderIsText: false, keyWindowIsRepository: false, hasRepositoryStep: true),
            .text,
            "a sheet or Settings window keeps standard undo"
        )
        XCTAssertEqual(
            UndoKeyRouting.route(firstResponderIsText: false, keyWindowIsRepository: true, hasRepositoryStep: false),
            .text,
            "with nothing to undo in the repository, the key does what it normally does"
        )
    }

    @MainActor
    func testTitlesStopNamingTheStepWhileEditingText() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        try await cherryPickOther(tab)
        XCTAssertEqual(tab.undoMenuTitle, "Undo Cherry Pick")

        tab.isEditingText = true
        XCTAssertEqual(tab.undoMenuTitle, RepoTab.genericUndoTitle)

        tab.isEditingText = false
        XCTAssertEqual(tab.undoMenuTitle, "Undo Cherry Pick")
    }

    @MainActor
    func testTheUndoButtonShowsItsShortcut() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        try await cherryPickOther(tab)
        XCTAssertEqual(tab.toasts.last?.action?.help, "Undo Cherry Pick (⌘Z)")
    }

    @MainActor
    func testTheStackForgetsTheOldestPastItsLimit() throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        let position = HeadPosition(oid: try rev("main"), branch: "refs/heads/main")
        let step = UndoStep.moveHead(HeadMove(before: position, after: position), mode: .keep)

        for index in 1 ... RepoTab.maxUndoSteps + 2 {
            tab.recordUndo(actionName: "Step \(index)", step: step, message: "Note \(index)")
        }

        XCTAssertEqual(tab.undoStack.count, RepoTab.maxUndoSteps)
        XCTAssertEqual(tab.undoStack.first?.actionName, "Step 3")
        XCTAssertEqual(tab.latestUndo?.actionName, "Step \(RepoTab.maxUndoSteps + 2)")
    }

    @MainActor
    func testCommitAndAmendCanBeUndoneAndRedone() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        let start = try rev("main")

        try write("note.txt", "hello\n")
        tab.stagePath("note.txt")
        try await waitFor("note.txt to be staged") { tab.stagedFiles.count == 1 && !tab.isBusy }

        tab.commitSummary = "Add note"
        tab.commitChanges()
        try await waitFor("the commit to be recorded") {
            tab.latestUndo?.actionName == "Commit" && !tab.isBusy
        }
        let committed = try rev("main")
        XCTAssertNotEqual(committed, start)

        tab.undo()
        try await waitFor("the commit to be undone") {
            try !tab.isBusy && self.rev("main") == start
        }
        XCTAssertTrue(try porcelain().contains("A  note.txt"), "soft reset keeps the file staged")

        tab.redo()
        try await waitFor("the commit to be redone") {
            try !tab.isBusy && self.rev("main") == committed
        }

        // Amend the commit, then undo back to the pre-amend commit.
        tab.amendCommit = true
        tab.commitSummary = "Add note (amended)"
        tab.commitChanges()
        try await waitFor("the amend to be recorded") {
            tab.latestUndo?.actionName == "Amend" && !tab.isBusy
        }
        let amended = try rev("main")
        XCTAssertNotEqual(amended, committed)

        tab.undo()
        try await waitFor("the amend to be undone") {
            try !tab.isBusy && self.rev("main") == committed
        }

        tab.redo()
        try await waitFor("the amend to be redone") {
            try !tab.isBusy && self.rev("main") == amended
        }
        XCTAssertEqual(try porcelain(), [])
    }

    @MainActor
    func testMergeAndRebaseCanBeUndoneAndRedone() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        let start = try rev("main")

        tab.mergeBranch("other")
        try await waitFor("the merge to be recorded") {
            tab.latestUndo?.actionName == "Merge" && !tab.isBusy
        }
        let merged = try rev("main")
        XCTAssertNotEqual(merged, start)

        tab.undo()
        try await waitFor("the merge to be undone") {
            try !tab.isBusy && self.rev("main") == start
        }

        tab.redo()
        try await waitFor("the merge to be redone") {
            try !tab.isBusy && self.rev("main") == merged
        }

        // Rebase onto a new branch commit.
        tab.undo()
        try await waitFor("reset before rebase") {
            try !tab.isBusy && self.rev("main") == start
        }
        try write("main.txt", "main\n")
        try git(["add", "main.txt"], in: repo)
        try git(["commit", "-q", "-m", "main work"], in: repo)
        let beforeRebase = try rev("main")
        tab.refresh()
        try await waitFor("stale undo pruned after external commit") { tab.undoStack.isEmpty }

        tab.rebaseOnto(try rev("other"))
        try await waitFor("the rebase to be recorded") {
            tab.latestUndo?.actionName == "Rebase" && !tab.isBusy
        }
        let rebased = try rev("main")
        XCTAssertNotEqual(rebased, beforeRebase)

        tab.undo()
        try await waitFor("the rebase to be undone") {
            try !tab.isBusy && self.rev("main") == beforeRebase
        }

        tab.redo()
        try await waitFor("the rebase to be redone") {
            try !tab.isBusy && self.rev("main") == rebased
        }
        XCTAssertEqual(try read("main.txt"), "main\n")
        XCTAssertEqual(try read("picked.txt"), "picked\n")
        XCTAssertEqual(try porcelain(), [])
    }

    @MainActor
    func testCheckoutBranchAndTagCanBeUndoneAndRedone() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        let mainTip = try rev("main")

        // Checkout another branch, undo, redo.
        tab.checkoutBranch("other")
        try await waitFor("checkout to be recorded") {
            tab.latestUndo?.actionName == "Checkout" && tab.currentBranch == "other" && !tab.isBusy
        }

        tab.undo()
        try await waitFor("checkout to be undone") {
            tab.currentBranch == "main" && !tab.isBusy
        }

        tab.redo()
        try await waitFor("checkout to be redone") {
            tab.currentBranch == "other" && !tab.isBusy
        }

        tab.undo()
        try await waitFor("back on main") {
            tab.currentBranch == "main" && !tab.isBusy
        }

        // Create and delete a branch.
        tab.createBranch(name: "temp-branch", startPoint: nil, checkout: false)
        try await waitFor("create branch to be recorded") {
            tab.latestUndo?.actionName == "Create Branch" && !tab.isBusy
        }
        XCTAssertEqual(tab.session.refOid(fullRef: "refs/heads/temp-branch"), mainTip)

        tab.undo()
        try await waitFor("create branch to be undone") {
            tab.session.refOid(fullRef: "refs/heads/temp-branch") == nil && !tab.isBusy
        }

        tab.redo()
        try await waitFor("create branch to be redone") {
            tab.session.refOid(fullRef: "refs/heads/temp-branch") == mainTip && !tab.isBusy
        }

        tab.deleteBranch("temp-branch", force: false)
        try await waitFor("delete branch to be recorded") {
            tab.latestUndo?.actionName == "Delete Branch" && !tab.isBusy
        }
        XCTAssertNil(tab.session.refOid(fullRef: "refs/heads/temp-branch"))

        tab.undo()
        try await waitFor("delete branch to be undone") {
            tab.session.refOid(fullRef: "refs/heads/temp-branch") == mainTip && !tab.isBusy
        }

        tab.redo()
        try await waitFor("delete branch to be redone") {
            tab.session.refOid(fullRef: "refs/heads/temp-branch") == nil && !tab.isBusy
        }

        // Create and delete a local annotated tag.
        tab.createTag(name: "v1.0", target: nil, message: "Release 1.0", pushToRemote: false)
        try await waitFor("create tag to be recorded") {
            tab.latestUndo?.actionName == "Create Tag" && !tab.isBusy
        }
        XCTAssertNotNil(tab.session.refOid(fullRef: "refs/tags/v1.0"))

        tab.undo()
        try await waitFor("create tag to be undone") {
            tab.session.refOid(fullRef: "refs/tags/v1.0") == nil && !tab.isBusy
        }

        tab.redo()
        try await waitFor("create tag to be redone") {
            tab.session.refOid(fullRef: "refs/tags/v1.0") != nil && !tab.isBusy
        }

        tab.deleteTag("v1.0", deleteRemote: false)
        try await waitFor("delete tag to be recorded") {
            tab.latestUndo?.actionName == "Delete Tag" && !tab.isBusy
        }
        XCTAssertNil(tab.session.refOid(fullRef: "refs/tags/v1.0"))

        tab.undo()
        try await waitFor("delete tag to be undone") {
            tab.session.refOid(fullRef: "refs/tags/v1.0") != nil && !tab.isBusy
        }

        tab.redo()
        try await waitFor("delete tag to be redone") {
            tab.session.refOid(fullRef: "refs/tags/v1.0") == nil && !tab.isBusy
        }
    }

    @MainActor
    func testFastForwardCanBeUndoneAndRedoneWithoutChangingTheCheckout() async throws {
        let before = try rev("main")
        let upstream = try rev("other")
        try git(["update-ref", "refs/remotes/origin/main", upstream], in: repo)
        try git(["checkout", "-q", "other"], in: repo)
        try write("README.md", "local edit\n")
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }

        tab.fastForwardBranch("main")
        try await waitFor("the fast-forward") {
            try !tab.isBusy && self.rev("main") == upstream && tab.latestUndo?.actionName == "Fast-Forward"
        }
        tab.undo()
        try await waitFor("the fast-forward undo") {
            try !tab.isBusy && self.rev("main") == before && tab.canRedo
        }
        XCTAssertEqual(try rev("HEAD"), upstream)
        XCTAssertEqual(try read("README.md"), "local edit\n")
        XCTAssertEqual(try porcelain(), [" M README.md"])

        tab.redo()
        try await waitFor("the fast-forward redo") {
            try !tab.isBusy && self.rev("main") == upstream && tab.latestUndo?.actionName == "Fast-Forward"
        }
        XCTAssertEqual(try git(["symbolic-ref", "--short", "HEAD"], in: repo).trimmed, "other")
        XCTAssertEqual(try read("README.md"), "local edit\n")
        XCTAssertEqual(try porcelain(), [" M README.md"])
    }

    @MainActor
    func testRedoRefusalPreservesTheEntryAndLocalBytesUntilRetry() async throws {
        try git(["checkout", "-q", "other"], in: repo)
        try write("README.md", "picked readme\n")
        try git(["commit", "-q", "-am", "change readme"], in: repo)
        try git(["checkout", "-q", "main"], in: repo)
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        try await cherryPickOther(tab)
        let picked = try rev("HEAD")
        tab.undo()
        try await waitFor("undo") { tab.canRedo && !tab.isBusy }
        let entry = try XCTUnwrap(tab.latestRedo?.id)

        for staged in [false, true] {
            try write("README.md", "valuable edit\n")
            if staged { try git(["add", "README.md"], in: repo) }
            let index = try git(["ls-files", "--stage"], in: repo)
            tab.redo()
            try await waitFor("refused redo") { tab.errorMessage != nil && !tab.isBusy }
            XCTAssertEqual(tab.latestRedo?.id, entry)
            XCTAssertEqual(try read("README.md"), "valuable edit\n")
            XCTAssertEqual(try git(["ls-files", "--stage"], in: repo), index)
            try git(["reset", "-q", "--", "README.md"], in: repo)
            try git(["checkout", "--", "README.md"], in: repo)
            tab.errorMessage = nil
        }
        tab.redo()
        try await waitFor("redo retry") { try !tab.isBusy && self.rev("HEAD") == picked }
        XCTAssertTrue(tab.redoStack.isEmpty)
    }

    @MainActor
    func testRedoAfterAnIndexLockFailureRemainsRetryable() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        try await cherryPickOther(tab)
        let picked = try rev("HEAD")
        tab.undo()
        try await waitFor("undo") { tab.canRedo && !tab.isBusy }
        let entry = try XCTUnwrap(tab.latestRedo?.id)
        let lock = repo.appendingPathComponent(".git/index.lock")
        try Data().write(to: lock)
        defer { try? FileManager.default.removeItem(at: lock) }
        tab.redo()
        try await waitFor("lock refusal") { tab.errorMessage != nil && !tab.isBusy }
        XCTAssertEqual(tab.latestRedo?.id, entry)
        XCTAssertFalse(FileManager.default.fileExists(atPath: repo.appendingPathComponent("picked.txt").path))
        try FileManager.default.removeItem(at: lock)
        tab.redo()
        try await waitFor("redo retry") { try !tab.isBusy && self.rev("HEAD") == picked }
    }

    @MainActor
    func testMixedActionsUndoAllAndRedoAllRepeatedly() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        let before = try rev("HEAD")
        try await cherryPickOther(tab)
        tab.revertCommit(try rev("HEAD"))
        try await waitFor("revert") { tab.undoStack.count == 2 && !tab.isBusy }
        let after = try rev("HEAD")
        for _ in 0..<3 {
            for remaining in [1, 0] {
                tab.undo()
                try await waitFor("undo step") { tab.undoStack.count == remaining && !tab.isBusy }
            }
            XCTAssertEqual(try rev("HEAD"), before)
            XCTAssertEqual(try porcelain(), [])
            for remaining in [1, 0] {
                tab.redo()
                try await waitFor("redo step") { tab.redoStack.count == remaining && !tab.isBusy }
            }
            XCTAssertEqual(try rev("HEAD"), after)
            XCTAssertEqual(try porcelain(), [])
        }
    }

    @MainActor
    func testBusyRedoAndUndoLeaveBothStacksAndTheRepositoryAlone() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        try await cherryPickOther(tab)
        tab.undo()
        try await waitFor("undo") { tab.canRedo && !tab.isBusy }
        let before = try rev("HEAD")
        let redo = tab.redoStack.map(\.id)
        tab.isBusy = true
        tab.redo()
        tab.undo()
        XCTAssertEqual(try rev("HEAD"), before)
        XCTAssertEqual(tab.redoStack.map(\.id), redo)
        XCTAssertTrue(tab.undoStack.isEmpty)
        tab.isBusy = false
        tab.redo()
        try await waitFor("redo after busy") { tab.redoStack.isEmpty && !tab.isBusy }
    }

    @MainActor
    func testStackCapacitySurvivesUndoAllAndRedoAll() async throws {
        XCTAssertEqual(RepoTab.maxUndoSteps, 20)
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        let capacity = 3
        tab.maxUndoSteps = capacity
        for index in 0..<(capacity + 1) {
            try write("cycle.txt", "\(index)\n")
            tab.stagePath("cycle.txt")
            try await waitFor("stage") { !tab.isBusy && !tab.stagedFiles.isEmpty }
            tab.commitSummary = "step \(index)"
            let before = try rev("HEAD")
            tab.commitChanges()
            try await waitFor("commit") { try !tab.isBusy && self.rev("HEAD") != before }
        }
        let final = try rev("HEAD")
        XCTAssertEqual(tab.undoStack.count, capacity)
        for remaining in stride(from: capacity - 1, through: 0, by: -1) {
            tab.undo()
            try await waitFor("undo") { !tab.isBusy && tab.undoStack.count == remaining }
        }
        XCTAssertEqual(tab.redoStack.count, capacity)
        for remaining in stride(from: capacity - 1, through: 0, by: -1) {
            tab.redo()
            try await waitFor("redo") { !tab.isBusy && tab.redoStack.count == remaining }
        }
        XCTAssertEqual(try rev("HEAD"), final)
        XCTAssertEqual(try read("cycle.txt"), "\(capacity)\n")
        XCTAssertEqual(try porcelain(), [])
    }

    @MainActor
    func testFirstCommitAndCreateBranchWithCheckoutDoNotOfferUndo() async throws {
        let unborn = root.appendingPathComponent("unborn", isDirectory: true)
        try FileManager.default.createDirectory(at: unborn, withIntermediateDirectories: true)
        try git(["init", "-b", "main"], in: unborn)
        try git(["config", "user.name", "Tester"], in: unborn)
        try git(["config", "user.email", "tester@example.com"], in: unborn)
        let tab = try RepoTab(url: unborn)
        defer { tab.stopWatcher() }
        try "first\n".write(to: unborn.appendingPathComponent("first.txt"), atomically: true, encoding: .utf8)
        tab.stagePath("first.txt")
        try await waitFor("first staging") { tab.stagedFiles.count == 1 && !tab.isBusy }
        tab.commitSummary = "first"
        tab.commitChanges()
        try await waitFor("first commit") { tab.session.headPosition() != nil && !tab.isBusy }
        XCTAssertFalse(tab.canUndo, "there is no earlier HEAD position to restore")
        tab.createBranch(name: "new", startPoint: nil, checkout: true)
        try await waitFor("create and switch") { tab.currentBranch == "new" && !tab.isBusy }
        XCTAssertFalse(tab.canUndo, "compound create-and-checkout has no undo record")
        XCTAssertTrue(tab.toasts.allSatisfy { $0.action == nil })
    }

    @MainActor
    func testConflictingOperationsAndAbortKeepLocalBytesWithoutRecordingUndo() async throws {
        try git(["checkout", "-q", "other"], in: repo)
        try write("README.md", "other side\n")
        try git(["commit", "-q", "-am", "other side"], in: repo)
        let other = try rev("HEAD")
        try git(["checkout", "-q", "main"], in: repo)
        try write("README.md", "main side\n")
        try git(["commit", "-q", "-am", "main side"], in: repo)
        let main = try rev("HEAD")
        try write("untracked.txt", "keep me\n")
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        tab.createTag(name: "keep-undo", target: nil, message: nil, pushToRemote: false)
        try await waitFor("undo tag") { tab.undoStack.count == 1 && !tab.isBusy }
        tab.createTag(name: "keep-redo", target: nil, message: nil, pushToRemote: false)
        try await waitFor("redo tag") { tab.undoStack.count == 2 && !tab.isBusy }
        tab.undo()
        try await waitFor("tag undo") { tab.canRedo && !tab.isBusy }
        let undoIDs = tab.undoStack.map(\.id)
        let redoIDs = tab.redoStack.map(\.id)
        for operation in ["merge", "rebase", "pick", "revert"] {
            switch operation {
            case "merge": tab.mergeBranch("other")
            case "rebase": tab.rebaseOnto(other)
            case "pick": tab.cherryPick(other)
            default:
                // Reverting the base conflicts with the rewritten README.
                tab.revertCommit(try rev("main~1"))
            }
            try await waitFor("conflict") { tab.errorMessage != nil && !tab.isBusy }
            XCTAssertEqual(tab.undoStack.map(\.id), undoIDs)
            switch operation {
            case "merge": tab.abortMerge()
            case "rebase": tab.abortRebase()
            case "pick": tab.abortCherryPick()
            default: tab.abortRevert()
            }
            try await waitFor("abort") { tab.errorMessage == nil && !tab.isBusy }
            XCTAssertEqual(try rev("HEAD"), main)
            XCTAssertEqual(try read("README.md"), "main side\n")
            XCTAssertEqual(try read("untracked.txt"), "keep me\n")
            XCTAssertEqual(tab.undoStack.map(\.id), undoIDs)
            XCTAssertEqual(tab.redoStack.map(\.id), redoIDs)
        }
    }

    @MainActor
    func testContinuingAResolvedRebaseCanBeUndoneAndRedone() async throws {
        try git(["checkout", "-q", "other"], in: repo)
        try write("README.md", "other side\n")
        try git(["commit", "-q", "-am", "other side"], in: repo)
        try git(["checkout", "-q", "main"], in: repo)
        try write("README.md", "main side\n")
        try git(["commit", "-q", "-am", "main side"], in: repo)
        let original = try rev("main")
        try write("untracked.txt", "keep me\n")
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        tab.rebaseOnto(try rev("other"))
        try await waitFor("conflict") { tab.errorMessage != nil && !tab.isBusy }
        try write("README.md", "resolved\n")
        try git(["add", "README.md"], in: repo)
        tab.continueRebase()
        try await waitFor("continuation") {
            !FileManager.default.fileExists(atPath: self.repo.appendingPathComponent(".git/rebase-merge").path) && !tab.isBusy
        }
        XCTAssertNil(tab.errorMessage)
        XCTAssertEqual(tab.undoMenuTitle, "Undo Rebase")
        XCTAssertEqual(try read("README.md"), "resolved\n")
        let rebased = try rev("main")

        tab.undo()
        try await waitFor("the undo") { try !tab.isBusy && self.rev("main") == original && tab.undoStack.isEmpty }
        XCTAssertNil(tab.errorMessage)
        XCTAssertEqual(try git(["symbolic-ref", "--short", "HEAD"], in: repo), "main\n")
        XCTAssertEqual(try read("README.md"), "main side\n")
        XCTAssertEqual(try read("untracked.txt"), "keep me\n")

        tab.redo()
        try await waitFor("the redo") { try !tab.isBusy && self.rev("main") == rebased && tab.latestUndo != nil }
        XCTAssertNil(tab.errorMessage)
        XCTAssertEqual(try read("README.md"), "resolved\n")
        XCTAssertEqual(try read("untracked.txt"), "keep me\n")
    }

    @MainActor
    func testContinuingResolvedCherryPickAndRevertDoesNotOfferUndo() async throws {
        try git(["checkout", "-q", "other"], in: repo)
        try write("README.md", "other side\n")
        try git(["commit", "-q", "-am", "other side"], in: repo)
        let other = try rev("HEAD")
        try git(["checkout", "-q", "main"], in: repo)
        try write("README.md", "main side\n")
        try git(["commit", "-q", "-am", "main side"], in: repo)
        let main = try rev("HEAD")
        for reverting in [false, true] {
            try git(["reset", "--hard", main], in: repo)
            let tab = try RepoTab(url: repo)
            defer { tab.stopWatcher() }
            if reverting { tab.revertCommit(try rev("main~1")) }
            else { tab.cherryPick(other) }
            try await waitFor("conflict") { tab.errorMessage != nil && !tab.isBusy }
            try write("README.md", "resolved\n")
            try git(["add", "README.md"], in: repo)
            if reverting { tab.continueRevert() } else { tab.continueCherryPick() }
            try await waitFor("continuation") {
                try !tab.isBusy && self.rev("HEAD") != main
            }
            XCTAssertNil(tab.errorMessage)
            XCTAssertFalse(tab.canUndo)
            XCTAssertEqual(try read("README.md"), "resolved\n")
            tab.stopWatcher()
        }
    }

    @MainActor
    func testStashAndDiscardDoNotCreateUndoAndPreserveUnrelatedData() async throws {
        let tab = try RepoTab(url: repo)
        defer { tab.stopWatcher() }
        let head = try rev("HEAD")
        try write("README.md", "stash me\n")
        try write("untracked.txt", "keep me\n")
        tab.stashPush(message: "coverage", includeUntracked: false)
        try await waitFor("stash") { !tab.stashes.isEmpty && !tab.isBusy }
        XCTAssertEqual(try read("README.md"), "hello\n")
        XCTAssertEqual(try read("untracked.txt"), "keep me\n")
        XCTAssertFalse(tab.canUndo)
        tab.stashApply(0)
        try await waitFor("apply stash") { try !tab.isBusy && self.read("README.md") == "stash me\n" }
        XCTAssertFalse(tab.canUndo)
        tab.discardFile("README.md")
        try await waitFor("discard") { try !tab.isBusy && self.read("README.md") == "hello\n" }
        XCTAssertFalse(tab.canUndo)
        XCTAssertEqual(try rev("HEAD"), head)
        XCTAssertEqual(try read("untracked.txt"), "keep me\n")
    }
}
