import AppKit
import SwiftUI
import XCTest
@testable import GitCraft

/// Tests that put windows up must not disturb whoever is using the computer.
@MainActor
final class OffScreenWindowTests: XCTestCase {
    override func setUp() async throws {
        TestWindows.keepOutOfSight()
    }

    /// How opaque each of this process's windows on screen is, by window number.
    private func onScreen() -> [Int: Double] {
        let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
        let mine = list.filter { ($0[kCGWindowOwnerPID as String] as? Int32) == getpid() }
        return Dictionary(
            mine.compactMap { entry in
                guard let number = entry[kCGWindowNumber as String] as? Int,
                      let alpha = entry[kCGWindowAlpha as String] as? Double
                else { return nil }
                return (number, alpha)
            }, uniquingKeysWith: { first, _ in first })
    }

    /// Tiny, so that even a failure shows next to nothing.
    private func tinyWindow() -> NSWindow {
        _ = NSApplication.shared
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 2, height: 2), styleMask: [.borderless],
            backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        return window
    }

    func testEveryWayOfShowingAWindowLeavesItInvisible() async throws {
        let ways: [(String, (NSWindow) -> Void)] = [
            ("makeKeyAndOrderFront", { $0.makeKeyAndOrderFront(nil) }),
            ("orderFront", { $0.orderFront(nil) }),
            ("orderFrontRegardless", { $0.orderFrontRegardless() }),
            ("orderBack", { $0.orderBack(nil) }),
            ("order", { $0.order(.above, relativeTo: 0) }),
        ]
        for (name, show) in ways {
            let window = tinyWindow()
            show(window)
            try await Task.sleep(nanoseconds: 200_000_000)

            XCTAssertEqual(window.alphaValue, 0, name)
            XCTAssertTrue(window.ignoresMouseEvents, name)
            XCTAssertEqual(onScreen().values.filter { $0 > 0 }, [], name)
            window.close()
        }
    }

    func testASheetIsInvisibleToo() async throws {
        let window = tinyWindow()
        window.orderFront(nil)
        let sheet = tinyWindow()
        window.beginSheet(sheet) { _ in }
        try await Task.sleep(nanoseconds: 500_000_000)

        XCTAssertEqual(sheet.alphaValue, 0)
        XCTAssertEqual(onScreen().values.filter { $0 > 0 }, [])
        window.endSheet(sheet)
        window.close()
    }

    func testTheTestsNeverTakeOverAsTheActiveApp() {
        XCTAssertEqual(NSApplication.shared.activationPolicy(), .prohibited)
    }
}
