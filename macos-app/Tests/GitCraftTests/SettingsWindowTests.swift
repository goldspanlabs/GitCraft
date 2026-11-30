import SwiftUI
import XCTest
@testable import GitCraft

/// How the Settings views behave in a window.
@MainActor
final class SettingsWindowTests: XCTestCase {
    private struct SheetHost: View {
        let model: AgentModel
        @State var isShown = true
        var body: some View {
            Color.clear.frame(width: 520, height: 520)
                .sheet(isPresented: $isShown) { ProfilesSheet(model: model) }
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
        try await Task.sleep(for: .seconds(1))
        let sheet = try XCTUnwrap(window.attachedSheet, "the sheet is shown")

        _ = sheet.performKeyEquivalent(with: try keyDown("\r", code: 36, in: sheet))
        try await Task.sleep(for: .seconds(1))

        XCTAssertNotNil(window.attachedSheet, "Return leaves the sheet open")

        _ = sheet.performKeyEquivalent(with: try keyDown("\u{1b}", code: 53, in: sheet))
        try await Task.sleep(for: .seconds(1))

        XCTAssertNil(window.attachedSheet, "Escape closes it")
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
