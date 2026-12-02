import AppKit
@testable import GitCraft
import SwiftUI
import XCTest

@MainActor
final class WorkspaceTerminalTests: XCTestCase {
    func testBottomPaneTabsShowTerminalOnlyForWorkingChanges() {
        XCTAssertEqual(
            BottomPaneTab.tabs(context: .workingChanges, hasReviews: false),
            [.changes, .terminal]
        )
        XCTAssertEqual(
            BottomPaneTab.tabs(context: .workingChanges, hasReviews: true),
            [.changes, .terminal, .review]
        )
        XCTAssertEqual(
            BottomPaneTab.tabs(context: .singleCommit, hasReviews: false),
            [.commit, .changes]
        )
        XCTAssertEqual(
            BottomPaneTab.tabs(context: .singleCommit, hasReviews: true),
            [.commit, .changes, .review]
        )
        XCTAssertEqual(
            BottomPaneTab.tabs(context: .other, hasReviews: false),
            []
        )
        XCTAssertEqual(
            BottomPaneTab.tabs(context: .other, hasReviews: true),
            [.changes, .review]
        )
    }

    func testTerminalSelectionClearsOnCommitOrCompareAndOpenTerminalReturnsToWorkingChanges() async throws {
        let dir = temporaryFolderURL("terminal-tab-selection")
        defer { try? FileManager.default.removeItem(at: dir) }

        try makeTestRepository(at: dir)
        try "second\n".write(to: dir.appendingPathComponent("b.txt"), atomically: true, encoding: .utf8)
        try git(["add", "b.txt"], in: dir)
        try git(["commit", "-m", "Second commit"], in: dir)

        let tab = try RepoTab(url: dir)
        tab.refresh()
        let deadline = Date().addingTimeInterval(10)
        while tab.commits.count < 2 && Date() < deadline {
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        let commits = tab.commits
        XCTAssertGreaterThanOrEqual(commits.count, 2)

        tab.openTerminalTab()
        XCTAssertTrue(tab.isTerminalTabSelected)

        tab.selectCommitFromTable(commits[0])
        XCTAssertFalse(tab.isTerminalTabSelected)
        XCTAssertNil(tab.terminalFocusToken)

        tab.openTerminalTab()
        XCTAssertTrue(tab.isTerminalTabSelected)
        XCTAssertNil(tab.selectedCommit)

        tab.selectCommitsFromTable(Array(commits.prefix(2)))
        XCTAssertFalse(tab.isTerminalTabSelected)

        tab.openTerminalTab()
        XCTAssertTrue(tab.isTerminalTabSelected)
        XCTAssertTrue(tab.selectedCommits.isEmpty)

        tab.startCompare(.branch("HEAD"))
        XCTAssertFalse(tab.isTerminalTabSelected)

        tab.openTerminalTab()
        XCTAssertTrue(tab.isTerminalTabSelected)
        XCTAssertFalse(tab.compareState.isActive)
    }

    func testOSCParserHandlesNotificationsProgressAndCWDAcrossSplitChunks() {
        var parser = TerminalOSCParser()

        // Split OSC 9 across two chunks.
        let part1 = Data("\u{1B}]9;Waiting for ".utf8)
        let part2 = Data("approval\u{07}".utf8)
        XCTAssertTrue(parser.feed(part1).isEmpty)
        XCTAssertEqual(
            parser.feed(part2),
            [.notification(title: nil, body: "Waiting for approval")]
        )

        // OSC 9;4 progress (normal 45% then clear 0) with ST terminator.
        let prog = Data("\u{1B}]9;4;1;45\u{1B}\\\u{1B}]9;4;0\u{07}".utf8)
        XCTAssertEqual(
            parser.feed(prog),
            [.progress(state: 1, percent: 45), .progress(state: 0, percent: nil)]
        )

        // OSC 99 Kitty notification & OSC 777 rxvt notification.
        let kitty = Data("\u{1B}]99;i=1:d=0;OpenCode needs input\u{07}".utf8)
        XCTAssertEqual(
            parser.feed(kitty),
            [.notification(title: nil, body: "OpenCode needs input")]
        )

        let rxvt = Data("\u{1B}]777;notify;Build;Finished\u{07}".utf8)
        XCTAssertEqual(
            parser.feed(rxvt),
            [.notification(title: "Build", body: "Finished")]
        )

        // OSC 7 working directory.
        let cwd = Data("\u{1B}]7;file://localhost/Users/dev/GitCraft\u{07}".utf8)
        XCTAssertEqual(
            parser.feed(cwd),
            [.workingDirectory("/Users/dev/GitCraft")]
        )
    }

    func testBracketedPasteStripsEmbeddedAndNestedDelimitersAndRespectsPressEnter() {
        let malicious = "hello\u{1B}[201~; rm -rf /\u{1B}[200~"
        let encoded = TerminalOSCParser.encodeBracketedPaste(malicious, pressEnter: false)
        let str = String(decoding: encoded, as: UTF8.self)
        XCTAssertEqual(str, "\u{1B}[200~hello; rm -rf /\u{1B}[201~")
        XCTAssertFalse(str.hasSuffix("\r"))

        // Nested delimiter bypass attempt: stripping inner ESC[200~ must not reconstruct ESC[201~.
        let nested = "a\u{1B}[20\u{1B}[200~1~; echo pwned"
        let nestedStr = String(
            decoding: TerminalOSCParser.encodeBracketedPaste(nested, pressEnter: false),
            as: UTF8.self
        )
        // Only the outer wrapper should contain ESC[201~ at the very end.
        XCTAssertEqual(nestedStr, "\u{1B}[200~a; echo pwned\u{1B}[201~")

        let withEnter = String(
            decoding: TerminalOSCParser.encodeBracketedPaste("hi", pressEnter: true),
            as: UTF8.self
        )
        XCTAssertEqual(withEnter, "\u{1B}[200~hi\u{1B}[201~\r")
    }

    func testOSCParserDiscardsOversizedPayloadsAndEmptyOSC7() {
        var parser = TerminalOSCParser()
        let huge = "\u{1B}]9;" + String(repeating: "a", count: 20_000) + "\u{07}"
        XCTAssertTrue(parser.feed(Data(huge.utf8)).isEmpty)

        // Empty OSC 7 path must be ignored.
        XCTAssertTrue(parser.feed(Data("\u{1B}]7;file://localhost\u{07}".utf8)).isEmpty)

        // Percent-encoded OSC 7 path decodes cleanly.
        XCTAssertEqual(
            parser.feed(Data("\u{1B}]7;file://localhost/Users/dev/My%20Repo\u{07}".utf8)),
            [.workingDirectory("/Users/dev/My Repo")]
        )
    }

    func testTrustedDefaultCommandEnforcesTrustGate() {
        let untrusted = WorkspaceConfig(
            defaultCommand: "opencode",
            portStride: 10,
            setupCmd: nil,
            teardownCmd: nil,
            services: [],
            hasRepoConfig: true,
            hasLocalOverride: false,
            repoConfigHash: String(repeating: "a", count: 64),
            repoCommands: [WorkspaceRepoCommand(label: "Default terminal", command: "opencode")],
            requiresTrust: true,
            isTrusted: false
        )
        XCTAssertNil(WorkspaceTerminalStore.trustedDefaultCommand(from: untrusted))

        let trusted = WorkspaceConfig(
            defaultCommand: "opencode",
            portStride: 10,
            setupCmd: nil,
            teardownCmd: nil,
            services: [],
            hasRepoConfig: true,
            hasLocalOverride: false,
            repoConfigHash: String(repeating: "a", count: 64),
            repoCommands: [WorkspaceRepoCommand(label: "Default terminal", command: "opencode")],
            requiresTrust: false,
            isTrusted: true
        )
        XCTAssertEqual(WorkspaceTerminalStore.trustedDefaultCommand(from: trusted), "opencode")
    }

    func testTerminalScreenBufferHandlesCursorMovementEraseAltScreenCRLFAndDSR() {
        var screen = TerminalScreenBuffer(cols: 20, rows: 5)
        // Normal output + CRLF + cursor positioning + erase in line.
        let replies = screen.feed("first\r\nhello world\u{1B}[2;7H\u{1B}[Kswift\u{1B}[6n")
        XCTAssertEqual(screen.render(), "first\nhello swift")
        XCTAssertEqual(replies.map { String(decoding: $0, as: UTF8.self) }, ["\u{1B}[2;12R"])

        // Alternate screen isolates TUI rendering and survives enlargement before exiting.
        _ = screen.feed("\u{1B}[?1049h\u{1B}[2J\u{1B}[1;1HTUI Mode")
        screen.resize(cols: 40, rows: 10)
        XCTAssertEqual(screen.render(), "TUI Mode")
        _ = screen.feed("\u{1B}[?1049l")
        XCTAssertEqual(screen.render(), "first\nhello swift")
        // Writing beyond the original 20x5 bounds after exiting alt screen must not trap.
        _ = screen.feed("\u{1B}[8;30Hok")
        XCTAssertTrue(screen.render().contains("ok"))

        // Bracketed paste mode (?2004h / ?2004l) tracking.
        XCTAssertFalse(screen.isBracketedPasteEnabled)
        _ = screen.feed("\u{1B}[?2004h")
        XCTAssertTrue(screen.isBracketedPasteEnabled)
        _ = screen.feed("\u{1B}[?2004l")
        XCTAssertFalse(screen.isBracketedPasteEnabled)
    }

    func testPTYEnvironmentScrubsGitHubTokensAndInjectsWorkspaceVars() {
        let env = PTYSession.buildEnvironment(
            base: [
                "PATH": "/usr/bin",
                "GH_TOKEN": "gho_secret",
                "GITHUB_TOKEN": "ghp_secret",
                "GITHUB_OAUTH_TOKEN": "oauth_secret",
            ],
            workspaceEnv: [
                EnvVar(name: "GITCRAFT_WORKSPACE_INDEX", value: "2"),
                EnvVar(name: "WEB_PORT", value: "3020"),
            ]
        )
        XCTAssertNil(env["GH_TOKEN"])
        XCTAssertNil(env["GITHUB_TOKEN"])
        XCTAssertNil(env["GITHUB_OAUTH_TOKEN"])
        XCTAssertEqual(env["GITCRAFT_WORKSPACE_INDEX"], "2")
        XCTAssertEqual(env["WEB_PORT"], "3020")
        XCTAssertEqual(env["TERM_PROGRAM"], "GitCraft")
    }

    func testOSCEventsDriveWorkspaceAttentionRingAndClearOnFocus() throws {
        let temp = FileManager.default.temporaryDirectory
            .appendingPathComponent("gitcraft-term-test-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: temp) }

        try initRepository(path: temp.path, initialBranch: "main")
        let tab = try RepoTab(url: temp)

        tab.handleTerminalOSCEvent(.progress(state: 1, percent: 50), for: temp.path)
        XCTAssertEqual(tab.runtimeState(for: temp.path).attention, .working(progress: 0.5))

        tab.handleTerminalOSCEvent(.notification(title: "opencode", body: "Needs approval"), for: temp.path)
        XCTAssertEqual(
            tab.runtimeState(for: temp.path).attention,
            .waitingForInput(message: "opencode: Needs approval")
        )

        tab.clearTerminalAttention(for: temp.path)
        XCTAssertEqual(tab.runtimeState(for: temp.path).attention, .idle)
    }

    func testSplitPaneTreeSupportsArbitraryNestedSplitsSwapAndCollapse() {
        let p1 = PTYSession(worktreePath: "/tmp", title: "Shell")
        let p2 = PTYSession(worktreePath: "/tmp", title: "Shell 2")
        let p3 = PTYSession(worktreePath: "/tmp", title: "Shell 3")
        let termTab = WorkspaceTerminalTab(title: "Shell", primary: p1)

        XCTAssertFalse(termTab.isSplit)
        XCTAssertFalse(termTab.closePane(p1.id))

        // Split right -> 2 panes, focus moves to p2.
        XCTAssertTrue(termTab.splitPane(p1.id, axis: .horizontal, with: p2))
        XCTAssertEqual(termTab.paneCount, 2)
        XCTAssertEqual(termTab.focusedSession.id, p2.id)

        // Split down on p2 -> 3 panes (nested horizontal + vertical), focus moves to p3.
        XCTAssertTrue(termTab.splitPane(p2.id, axis: .vertical, with: p3))
        XCTAssertEqual(termTab.paneCount, 3)
        XCTAssertEqual(termTab.activeSessions.map(\.id), [p1.id, p2.id, p3.id])
        XCTAssertEqual(termTab.focusedSession.id, p3.id)

        // Swap p3 with its sibling p2 while preserving focus on p3.
        termTab.swapSibling(of: p3.id)
        XCTAssertEqual(termTab.activeSessions.map(\.id), [p1.id, p3.id, p2.id])
        XCTAssertEqual(termTab.focusedSession.id, p3.id)

        // Closing p1 collapses the outer split so p3 and p2 remain.
        XCTAssertTrue(termTab.closePane(p1.id))
        XCTAssertEqual(termTab.paneCount, 2)
        XCTAssertEqual(termTab.activeSessions.map(\.id), [p3.id, p2.id])
        XCTAssertEqual(termTab.focusedSession.id, p3.id)

        // Closing focused p3 collapses back to single pane p2 and moves focus to p2.
        XCTAssertTrue(termTab.closePane(p3.id))
        XCTAssertFalse(termTab.isSplit)
        XCTAssertEqual(termTab.primary.id, p2.id)
        XCTAssertEqual(termTab.focusedSession.id, p2.id)
    }

    func testTerminalScreenBufferHandlesDeferredWrapScrollRegionsREPAndCharsets() {
        var screen = TerminalScreenBuffer(cols: 10, rows: 5)

        // Writing exactly `cols` characters followed by CRLF must advance only 1 line (VT100 xenl).
        _ = screen.feed("----------\r\n> prompt")
        XCTAssertEqual(screen.render(), "----------\n> prompt")

        // REP (`CSI 4 b`) repeats the preceding character, and `ESC ( B` must not leak `B`.
        screen.clear()
        _ = screen.feed("\u{1B}(B=\u{1B}[4b")
        XCTAssertEqual(screen.render(), "=====")

        // Scroll region (`CSI 2;4 r`) keeps row 1 and row 5 fixed while rows 2..4 scroll.
        screen.clear()
        _ = screen.feed("HEADER\r\nL1\r\nL2\r\nL3\r\nFOOTER")
        _ = screen.feed("\u{1B}[2;4r\u{1B}[4;1H\r\nL4")
        XCTAssertEqual(screen.render(), "HEADER\nL2\nL3\nL4\nFOOTER")

        // SU (`CSI 99 S`) and DL (`CSI 99 M`) exceeding the region height clear the region without trapping.
        _ = screen.feed("\u{1B}[99S")
        XCTAssertEqual(screen.render(), "HEADER\n\n\n\nFOOTER")

        _ = screen.feed("\u{1B}[2;1HA\r\nB\r\nC\u{1B}[3;1H\u{1B}[99M")
        XCTAssertEqual(screen.render(), "HEADER\nA\n\n\nFOOTER")
    }

    func testSanitizeRawSingleLinePasteRemovesC0DELAndC1Controls() {
        let dirty = "hello\u{04}\u{03}\u{1B}[31m world\u{7F}\u{9B}201~ café"
        XCTAssertEqual(PTYSession.sanitizeRawSingleLinePaste(dirty), "hello[31m world201~ café")
    }

    func testTerminalFocusMovesToActiveTerminalOnTabAndShellSwitch() async throws {
        TestWindows.keepOutOfSight()

        let temp = FileManager.default.temporaryDirectory
            .appendingPathComponent("gitcraft-term-focus-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
        defer {
            WorkspaceTerminalStore.shared.closeDeck(for: temp.path)
            try? FileManager.default.removeItem(at: temp)
        }

        try initRepository(path: temp.path, initialBranch: "main")
        let tab = try RepoTab(url: temp)
        let canonical = RepoTab.canonicalPath(for: temp.path)

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 640, height: 320),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: InspectorView(tab: tab))
        window.orderFront(nil)
        defer { window.close() }

        // Selecting the Terminal tab focuses the active workspace's terminal surface.
        tab.openTerminalTab()
        XCTAssertNotNil(tab.terminalFocusToken)

        let firstTextView = try await waitForTerminalFirstResponder(in: window, timeoutSeconds: 3.0)
        guard let deck = WorkspaceTerminalStore.shared.decksByPath[canonical],
              let firstShellTab = deck.selectedTab
        else {
            return XCTFail("Expected terminal deck to be created for \(canonical)")
        }
        XCTAssertEqual(firstTextView.session?.id, firstShellTab.focusedSession.id)
        XCTAssertNil(tab.terminalFocusToken)

        // Moving focus elsewhere and re-requesting focus (e.g. clicking the Terminal tab or
        // the active shell tab again) hands first responder back to the terminal.
        window.makeFirstResponder(nil)
        XCTAssertFalse(window.firstResponder is InteractiveTerminalTextView)

        tab.requestTerminalFocus()
        let refocusedTextView = try await waitForTerminalFirstResponder(in: window, timeoutSeconds: 2.0)
        XCTAssertTrue(refocusedTextView === firstTextView)
        XCTAssertNil(tab.terminalFocusToken)

        // Switching to a second shell sub-tab and requesting focus moves first responder to it.
        await WorkspaceTerminalStore.shared.addTab(for: canonical, in: tab)
        guard deck.tabs.count == 2 else {
            return XCTFail("Expected two shell tabs")
        }
        let secondShellTab = deck.tabs[1]
        window.makeFirstResponder(nil)
        deck.selectedTabID = secondShellTab.id
        tab.requestTerminalFocus()

        let secondTextView = try await waitForTerminalFirstResponder(
            in: window,
            expectedSessionID: secondShellTab.focusedSession.id,
            timeoutSeconds: 2.0
        )
        XCTAssertEqual(secondTextView.session?.id, secondShellTab.focusedSession.id)
        XCTAssertNil(tab.terminalFocusToken)

        // Switching back to the first shell sub-tab moves first responder back to its session.
        window.makeFirstResponder(nil)
        deck.selectedTabID = firstShellTab.id
        tab.requestTerminalFocus()

        let backToFirstTextView = try await waitForTerminalFirstResponder(
            in: window,
            expectedSessionID: firstShellTab.focusedSession.id,
            timeoutSeconds: 2.0
        )
        XCTAssertEqual(backToFirstTextView.session?.id, firstShellTab.focusedSession.id)
        XCTAssertNil(tab.terminalFocusToken)

        // Canceling a queued focus request before the main-queue callback runs must not steal focus.
        window.makeFirstResponder(nil)
        tab.requestTerminalFocus()
        tab.terminalFocusToken = nil
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertFalse(window.firstResponder is InteractiveTerminalTextView)

        // Detaching a view with a pending focus request cancels it so re-attaching won't steal focus.
        let plainWindow = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 200, height: 100),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        plainWindow.isReleasedWhenClosed = false
        plainWindow.orderFront(nil)
        defer { plainWindow.close() }

        let detachedView = InteractiveTerminalTextView()
        let staleToken = UUID()
        var claimCalls = 0
        detachedView.requestFocus(token: staleToken) { _ in
            claimCalls += 1
            return true
        }
        plainWindow.contentView?.addSubview(detachedView)
        detachedView.removeFromSuperview()
        plainWindow.makeFirstResponder(nil)
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(claimCalls, 0)
        XCTAssertFalse(plainWindow.firstResponder === detachedView)
    }

    private func waitForTerminalFirstResponder(
        in window: NSWindow,
        expectedSessionID: UUID? = nil,
        timeoutSeconds: TimeInterval
    ) async throws -> InteractiveTerminalTextView {
        let deadline = Date().addingTimeInterval(timeoutSeconds)
        while Date() < deadline {
            if let textView = window.firstResponder as? InteractiveTerminalTextView {
                if expectedSessionID == nil || textView.session?.id == expectedSessionID {
                    return textView
                }
            }
            try await Task.sleep(for: .milliseconds(25))
        }
        XCTFail("Timed out waiting for terminal view to become first responder (current: \(String(describing: window.firstResponder)))")
        throw CancellationError()
    }

    func testTerminalDropHandlerShellEscapesPaths() {
        XCTAssertEqual(
            TerminalDropHandler.shellEscapePath("/Users/alice/repo/main.swift"),
            "/Users/alice/repo/main.swift"
        )
        XCTAssertEqual(
            TerminalDropHandler.shellEscapePath("/Users/alice/Desktop/Screenshot 2026 (1).png"),
            "/Users/alice/Desktop/Screenshot\\ 2026\\ \\(1\\).png"
        )
        XCTAssertEqual(
            TerminalDropHandler.shellEscapePath("/tmp/café 🎨/a'b\"c&d.txt"),
            "/tmp/café\\ 🎨/a\\'b\\\"c\\&d.txt"
        )
        XCTAssertEqual(
            TerminalDropHandler.shellEscapePath("/tmp/line1\nline2"),
            "$'/tmp/line1\\nline2'"
        )
        XCTAssertEqual(
            TerminalDropHandler.shellEscapePath("/tmp/nel\u{0085}file"),
            "$'/tmp/nel\\xc2\\x85file'"
        )
    }

    func testTerminalDropHandlerExtractsFileURLsAndPrefersThemOverImageData() throws {
        let pb = NSPasteboard.withUniqueName()
        defer { pb.releaseGlobally() }

        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("gitcraft-drop-test-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let fileA = URL(fileURLWithPath: "/tmp/first file.png")
        let fileB = URL(fileURLWithPath: "/tmp/second.txt")
        pb.clearContents()
        pb.writeObjects([fileA as NSURL, fileB as NSURL])
        pb.setData(Data([0x89, 0x50, 0x4E, 0x47]), forType: .png)

        XCTAssertTrue(TerminalDropHandler.canAcceptDrag(from: pb))
        let extracted = TerminalDropHandler.extractDropText(from: pb, tempDirectory: tempDir)
        XCTAssertEqual(extracted, "/tmp/first\\ file.png /tmp/second.txt ")
        XCTAssertFalse(FileManager.default.fileExists(atPath: tempDir.path))
    }

    func testTerminalDropHandlerMaterializesRawImageDataToTempFile() throws {
        let pb = NSPasteboard.withUniqueName()
        defer { pb.releaseGlobally() }

        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("gitcraft-drop-img-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let image = NSImage(size: NSSize(width: 2, height: 2))
        image.lockFocus()
        NSColor.red.setFill()
        NSRect(x: 0, y: 0, width: 2, height: 2).fill()
        image.unlockFocus()
        let tiffData = try XCTUnwrap(image.tiffRepresentation)

        pb.clearContents()
        pb.setData(tiffData, forType: .tiff)

        XCTAssertTrue(TerminalDropHandler.canAcceptDrag(from: pb))
        let extracted = try XCTUnwrap(
            TerminalDropHandler.extractDropText(from: pb, tempDirectory: tempDir)
        )
        XCTAssertTrue(extracted.hasSuffix(".png "))
        let droppedPath = String(extracted.dropLast())
        XCTAssertTrue(FileManager.default.fileExists(atPath: droppedPath))
    }

    func testTerminalDropHandlerExtractsURLsTextAndRejectsInternalGitDrags() {
        let pb = NSPasteboard.withUniqueName()
        defer { pb.releaseGlobally() }

        pb.clearContents()
        pb.setString("echo hello", forType: .string)
        XCTAssertTrue(TerminalDropHandler.canAcceptDrag(from: pb))
        XCTAssertEqual(TerminalDropHandler.extractDropText(from: pb), "echo hello")

        pb.clearContents()
        pb.setData(Data("{}".utf8), forType: GitDragPayload.pasteboardType)
        XCTAssertFalse(TerminalDropHandler.canAcceptDrag(from: pb))
        XCTAssertNil(TerminalDropHandler.extractDropText(from: pb))
    }

    func testTerminalDropHandlerExtractsLegacyFilenamesPasteboardAndRejectsInvalidPayloads() {
        let legacyType = NSPasteboard.PasteboardType("NSFilenamesPboardType")
        XCTAssertTrue(TerminalDropHandler.supportedPasteboardTypes.contains(legacyType))

        let pb = NSPasteboard.withUniqueName()
        defer { pb.releaseGlobally() }

        pb.clearContents()
        pb.setPropertyList(["/tmp/first file.png", "/tmp/second&item.txt"], forType: legacyType)
        XCTAssertTrue(TerminalDropHandler.canAcceptDrag(from: pb))
        XCTAssertEqual(
            TerminalDropHandler.extractDropText(from: pb),
            "/tmp/first\\ file.png /tmp/second\\&item.txt "
        )

        pb.clearContents()
        pb.setPropertyList([String](), forType: legacyType)
        XCTAssertFalse(TerminalDropHandler.canAcceptDrag(from: pb))
        XCTAssertNil(TerminalDropHandler.extractDropText(from: pb))

        pb.clearContents()
        pb.setPropertyList([""], forType: legacyType)
        XCTAssertFalse(TerminalDropHandler.canAcceptDrag(from: pb))
        XCTAssertNil(TerminalDropHandler.extractDropText(from: pb))

        pb.clearContents()
        pb.setData(Data("not-a-plist".utf8), forType: legacyType)
        XCTAssertFalse(TerminalDropHandler.canAcceptDrag(from: pb))
        XCTAssertNil(TerminalDropHandler.extractDropText(from: pb))
    }

    func testFocusedTerminalRoutesFileDragHitTestToScrollContainer() async throws {
        await TestWindows.keepOutOfSight()
        _ = NSApplication.shared
        let suite = "gitcraft-term-drop-\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let root = temporaryFolderURL("gitcraft-term-drop")
        defer { try? FileManager.default.removeItem(at: root) }
        let repo = try makeTestRepository(at: root.appendingPathComponent("repo", isDirectory: true))
        let workspace = WorkspaceState(defaults: defaults)
        XCTAssertTrue(workspace.openRepository(at: URL(fileURLWithPath: RepoTab.canonicalPath(for: repo.path))))
        let window = try XCTUnwrap(NSApp.windows.first {
            ($0.windowController as? RepoWindowController)?.tab.repoPath.hasSuffix(root.lastPathComponent + "/repo") == true
        })
        defer { window.close() }
        let controller = try XCTUnwrap(window.windowController as? RepoWindowController)
        controller.tab.isTerminalTabSelected = true

        func findTerminalTextView(in view: NSView) -> NSTextView? {
            if let tv = view as? NSTextView, !(tv is NSTextField) { return tv }
            for sub in view.subviews {
                if let found = findTerminalTextView(in: sub) { return found }
            }
            return nil
        }

        let deadline = Date().addingTimeInterval(3.0)
        var foundTV: NSTextView?
        while Date() < deadline {
            window.layoutIfNeeded()
            window.update()
            if let cv = window.contentView,
               let tv = findTerminalTextView(in: cv),
               tv.bounds.width > 10,
               tv.bounds.height > 10 {
                foundTV = tv
                break
            }
            try await Task.sleep(for: .milliseconds(50))
        }

        let tv = try XCTUnwrap(foundTV)
        let scrollView = try XCTUnwrap(tv.enclosingScrollView)
        window.makeFirstResponder(tv)
        XCTAssertTrue(window.firstResponder === tv)
        XCTAssertTrue(tv.registeredDraggedTypes.isEmpty)
        XCTAssertTrue(scrollView.registeredDraggedTypes.contains(.fileURL))

        let frameView = try XCTUnwrap(window.contentView?.superview)
        var pt = scrollView.convert(NSPoint(x: scrollView.bounds.midX, y: scrollView.bounds.midY), to: frameView.superview)
        let sel = NSSelectorFromString("_hitTest:dragTypes:")
        typealias HitFn = @convention(c) (AnyObject, Selector, UnsafeMutablePointer<NSPoint>, NSSet) -> AnyObject?
        let imp = frameView.method(for: sel)!
        let fn = unsafeBitCast(imp, to: HitFn.self)
        let hit = fn(frameView, sel, &pt, NSSet(array: [NSPasteboard.PasteboardType.fileURL.rawValue]))
        XCTAssertTrue(hit === scrollView)
    }
}
