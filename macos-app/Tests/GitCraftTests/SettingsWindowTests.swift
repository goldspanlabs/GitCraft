import SwiftUI
import XCTest
@testable import GitCraft

/// How the Settings views behave in a window.
@MainActor
final class SettingsWindowTests: XCTestCase {
    override func setUp() async throws {
        await TestWindows.keepOutOfSight()
    }

    private struct SheetHost: View {
        let model: AgentModel
        @State var isShown = true
        var body: some View {
            Color.clear.frame(width: 520, height: 520)
                .sheet(isPresented: $isShown) { ProfilesSheet(model: model) }
        }
    }

    private func waitUntil(timeout: TimeInterval = 2.0, _ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            if condition() { return }
            try await Task.sleep(for: .milliseconds(20))
        }
    }

    /// Return belongs to the field being typed in: it saves a secret or ends a name. A sheet
    /// that closed on it would drop what was typed.
    func testReturnDoesNotCloseTheProfilesSheet() async throws {
        let url = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString).appendingPathComponent("agents.json")
        defer { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }
        let model = AgentModel(
            store: AgentSettingsStore(url: url), secrets: InMemoryAgentSecretStore(),
            supervisor: AgentSupervisor(maxConcurrent: 1))
        let window = open(SheetHost(model: model))
        defer { window.close() }
        try await waitUntil { window.attachedSheet != nil }
        let sheet = try XCTUnwrap(window.attachedSheet, "the sheet is shown")

        _ = sheet.performKeyEquivalent(with: try keyDown("\r", code: 36, in: sheet))
        try await Task.sleep(for: .milliseconds(200))

        XCTAssertNotNil(window.attachedSheet, "Return leaves the sheet open")

        _ = sheet.performKeyEquivalent(with: try keyDown("\u{1b}", code: 53, in: sheet))
        try await waitUntil { window.attachedSheet == nil }

        XCTAssertNil(window.attachedSheet, "Escape closes it")
    }

    /// The window's toolbar insets the form, and the insets move with the window's height. A
    /// height that counted them resized the window without end, which crashed the app.
    func testAgentsPaneHeightLeavesOutTheToolbarInsets() async throws {
        let url = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString).appendingPathComponent("agents.json")
        defer { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }
        let model = AgentModel(
            store: AgentSettingsStore(url: url), secrets: InMemoryAgentSecretStore(),
            supervisor: AgentSupervisor(maxConcurrent: 1))
        let host = NSHostingController(rootView: AgentsSettingsView(model: model))
        _ = NSApplication.shared
        let window = NSWindow(contentViewController: host)
        window.isReleasedWhenClosed = false
        window.styleMask.insert(.fullSizeContentView)
        window.toolbar = NSToolbar()
        window.toolbarStyle = .preference
        window.setFrameOrigin(NSPoint(x: -4000, y: -4000))
        window.orderBack(nil)
        defer { window.close() }
        try await waitUntil { host.view.safeAreaInsets.top > 0 }

        let inset = host.view.safeAreaInsets.top
        XCTAssertGreaterThan(inset, 0, "the toolbar insets the form")
        // With AI features off the form is one toggle and its explanation, about 120 points. The
        // fitting size adds the inset once, so a pane that counts it too is that much taller.
        XCTAssertLessThan(host.view.fittingSize.height - inset, 150)
    }

    private func open<V: View>(_ view: V) -> NSWindow {
        _ = NSApplication.shared
        let window = NSWindow(contentViewController: NSHostingController(rootView: view))
        window.isReleasedWhenClosed = false
        window.setFrameOrigin(NSPoint(x: -4000, y: -4000))
        window.orderBack(nil)
        return window
    }

    private func keyDown(_ characters: String, code: UInt16, in window: NSWindow) throws -> NSEvent {
        try XCTUnwrap(NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
            windowNumber: window.windowNumber, context: nil, characters: characters,
            charactersIgnoringModifiers: characters, isARepeat: false, keyCode: code))
    }
}
