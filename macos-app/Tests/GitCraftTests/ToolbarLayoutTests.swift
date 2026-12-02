import AppKit
import XCTest
@testable import GitCraft

final class ToolbarLayoutTests: XCTestCase {
    override func setUp() async throws {
        await TestWindows.keepOutOfSight()
    }

    /// Pumps the main run loop and updates `window` until `condition` holds or `timeout` elapses.
    /// A running app calls `window.update()` after every event; tests have no event loop.
    @MainActor
    private func waitForLayout(
        in window: NSWindow,
        timeout: TimeInterval = 2.0,
        _ condition: () -> Bool
    ) {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            window.layoutIfNeeded()
            window.update()
            if condition() { return }
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }
        window.layoutIfNeeded()
        window.update()
    }

    @MainActor
    func testActionButtonsStayCenteredInTheTopBar() throws {
        _ = NSApplication.shared
        let suite = "gitcraft-toolbar-\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let root = temporaryFolderURL("gitcraft-toolbar")
        defer { try? FileManager.default.removeItem(at: root) }
        let repo = try makeTestRepository(at: root.appendingPathComponent("repo", isDirectory: true))
        let workspace = WorkspaceState(defaults: defaults)
        XCTAssertTrue(workspace.openRepository(at: URL(fileURLWithPath: RepoTab.canonicalPath(for: repo.path))))
        let window = try XCTUnwrap(NSApp.windows.first {
            ($0.windowController as? RepoWindowController)?.tab.repoPath.hasSuffix(root.lastPathComponent + "/repo") == true
        })
        defer { window.close() }
        let split = try XCTUnwrap(window.contentViewController as? NSSplitViewController)
        let sidebar = split.splitViewItems[0].viewController.view
        let toolbar = try XCTUnwrap(window.toolbar)
        let item = try XCTUnwrap(toolbar.items.first { $0.itemIdentifier == .repoActions })
        let actionsView = try XCTUnwrap(item.view)

        func toolbarItemFrames() -> [NSRect] {
            toolbar.items.compactMap { item -> NSRect? in
                guard [.repoTitle, .repoActions, .repoSearch].contains(item.itemIdentifier) else { return nil }
                let view = (item as? NSSearchToolbarItem)?.searchField ?? item.view
                guard let view, view.window != nil else { return nil }
                return view.convert(view.bounds, to: nil)
            }
        }

        for collapsed in [true, false] {
            split.splitViewItems[0].isCollapsed = collapsed
            for (width, sidebarWidth) in [(1040.0, 220.0), (1040, 340), (1180, 260), (1800, 220), (1040, 220)] {
                window.setFrame(NSRect(x: 0, y: 0, width: width, height: 700), display: true)
                if !collapsed { split.splitView.setPosition(sidebarWidth, ofDividerAt: 0) }
                waitForLayout(in: window) {
                    guard actionsView.window != nil else { return false }
                    let leading = collapsed ? 0 : sidebar.convert(sidebar.bounds, to: nil).maxX
                    let centered = abs(actionsView.convert(actionsView.bounds, to: nil).midX - (leading + window.frame.width) / 2) <= 3
                    let frames = toolbarItemFrames()
                    let ordered = frames.count == 3 && zip(frames, frames.dropFirst()).allSatisfy { $0.maxX <= $1.minX }
                    return centered && ordered
                }
                // The top bar starts at the sidebar's edge while the sidebar is showing.
                let leading = collapsed ? 0 : sidebar.convert(sidebar.bounds, to: nil).maxX
                XCTAssertNotNil(actionsView.window, "actions overflowed at \(width)")
                XCTAssertEqual(
                    actionsView.convert(actionsView.bounds, to: nil).midX, (leading + window.frame.width) / 2, accuracy: 3,
                    "width \(width), sidebar \(leading)"
                )

                // The neighbours make room rather than disappearing or overlapping.
                let frames = toolbarItemFrames()
                XCTAssertEqual(frames.count, 3, "width \(width), sidebar \(leading)")
                for (left, right) in zip(frames, frames.dropFirst()) {
                    XCTAssertLessThanOrEqual(left.maxX, right.minX, "width \(width), sidebar \(leading)")
                }
            }
        }
    }

    @MainActor
    func testFilterCollapsesToAButtonOnNarrowWindowsUnlessInUse() throws {
        _ = NSApplication.shared
        let suite = "gitcraft-toolbar-\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let root = temporaryFolderURL("gitcraft-toolbar")
        defer { try? FileManager.default.removeItem(at: root) }
        let repo = try makeTestRepository(at: root.appendingPathComponent("repo", isDirectory: true))
        let workspace = WorkspaceState(defaults: defaults)
        XCTAssertTrue(workspace.openRepository(at: URL(fileURLWithPath: RepoTab.canonicalPath(for: repo.path))))
        let window = try XCTUnwrap(NSApp.windows.first {
            ($0.windowController as? RepoWindowController)?.tab.repoPath.hasSuffix(root.lastPathComponent + "/repo") == true
        })
        defer { window.close() }
        let controller = try XCTUnwrap(window.windowController as? RepoWindowController)
        let split = try XCTUnwrap(window.contentViewController as? NSSplitViewController)
        split.splitViewItems[0].isCollapsed = true
        let search = try XCTUnwrap(window.toolbar?.items.lazy.compactMap { $0 as? NSSearchToolbarItem }.first)
        let field = search.searchField

        func settle(width: Double? = nil, until condition: () -> Bool) {
            if let width { window.setFrame(NSRect(x: 0, y: 0, width: width, height: 700), display: true) }
            waitForLayout(in: window, condition)
        }

        settle(width: 1040) { field.isHidden }
        XCTAssertTrue(field.isHidden, "narrow window")
        settle(width: 1400) { !field.isHidden }
        XCTAssertFalse(field.isHidden, "wide window")
        controller.focusSearchField()
        XCTAssertNotNil(field.currentEditor(), "visible filter gets keyboard focus immediately")
        window.makeFirstResponder(nil)
        settle(width: 1040) { field.isHidden }
        XCTAssertTrue(field.isHidden, "narrow again")

        controller.focusSearchField()
        settle { !field.isHidden && field.frame.width > 200 && field.currentEditor() != nil }
        XCTAssertFalse(field.isHidden, "searching")
        XCTAssertGreaterThan(field.frame.width, 200, "searching")
        XCTAssertNotNil(field.currentEditor(), "expanding keeps the cursor in the field")

        window.makeFirstResponder(nil)
        settle { field.isHidden }
        XCTAssertTrue(field.isHidden, "left empty")

        controller.focusSearchField()
        settle { !field.isHidden }
        field.stringValue = "initial"
        window.makeFirstResponder(nil)
        // Negative check: give any erroneous collapse a chance to run.
        for _ in 0 ..< 2 {
            RunLoop.main.run(until: Date().addingTimeInterval(0.1))
            window.update()
        }
        XCTAssertFalse(field.isHidden, "a filter in effect stays visible")
    }
}
