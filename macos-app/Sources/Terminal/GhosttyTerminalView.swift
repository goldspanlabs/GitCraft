import AppKit
import SwiftUI
#if canImport(GhosttyKit)
import GhosttyKit
#endif

/// Bottom-pane `Terminal` tab view for the active workspace.
///
/// Uses `GhosttyKit.xcframework` (`libghostty`) when bundled in `macos-app/Frameworks/GhosttyKit.xcframework`,
/// and falls back to the built-in interactive POSIX PTY terminal view so terminals, OSC attention
/// rings, `Shift+Enter`, bracketed paste, sub-tabs, and splits work out of the box.
struct GhosttyTerminalView: View {
    @ObservedObject var tab: RepoTab
    @ObservedObject private var store = WorkspaceTerminalStore.shared

    private var activePath: String { RepoTab.canonicalPath(for: tab.activeCheckoutPath) }

    var body: some View {
        Group {
            if let deck = store.decksByPath[activePath] {
                WorkspaceTerminalDeckView(tab: tab, deck: deck)
            } else {
                ProgressView("Starting terminal…")
                    .controlSize(.small)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .id(activePath)
        .task(id: activePath) {
            _ = store.ensureDeck(for: activePath, in: tab)
            tab.clearTerminalAttention(for: activePath)
        }
    }
}

private struct WorkspaceTerminalDeckView: View {
    @ObservedObject var tab: RepoTab
    @ObservedObject var deck: WorkspaceTerminalDeck

    var body: some View {
        VStack(spacing: 0) {
            subTabBar
            Divider()
            if let current = deck.selectedTab {
                WorkspaceTerminalTabContent(tab: tab, terminalTab: current)
            } else {
                Text("No active terminal")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
    }

    private var subTabBar: some View {
        HStack(spacing: 4) {
            ForEach(deck.tabs) { item in
                let isSelected = item.id == (deck.selectedTab?.id)
                HStack(spacing: 4) {
                    Button {
                        deck.selectedTabID = item.id
                        tab.clearTerminalAttention(for: deck.worktreePath)
                    } label: {
                        Text(item.title)
                            .font(.system(size: 11, weight: isSelected ? .semibold : .regular))
                            .foregroundStyle(isSelected ? Color.primary : Color.secondary)
                            .lineLimit(1)
                    }
                    .buttonStyle(.plain)

                    if deck.tabs.count > 1 {
                        Button {
                            deck.closeTab(item.id)
                        } label: {
                            Image(systemName: "xmark")
                                .font(.system(size: 8, weight: .semibold))
                                .foregroundStyle(.secondary)
                        }
                        .buttonStyle(.plain)
                        .help("Close terminal tab")
                    }
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 3)
                .background(
                    RoundedRectangle(cornerRadius: 4)
                        .fill(isSelected ? Color.primary.opacity(0.1) : Color.clear)
                )
            }

            Button {
                let targetTab = tab
                let env = WorkspaceTerminalStore.shared.workspaceEnv(for: deck.worktreePath, in: targetTab)
                deck.addTab(
                    workspaceEnv: env,
                    onOSCEvent: { [weak targetTab] event in
                        targetTab?.handleTerminalOSCEvent(event, for: deck.worktreePath)
                    }
                )
                WorkspaceServiceRunner.shared.ensurePortPolling(for: deck.worktreePath, in: targetTab)
            } label: {
                Image(systemName: "plus")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(.secondary)
                    .frame(width: 20, height: 20)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help("New terminal tab")
            .accessibilityLabel("New Terminal Tab")

            Spacer()

            if let selected = deck.selectedTab {
                Button {
                    let targetTab = tab
                    let env = WorkspaceTerminalStore.shared.workspaceEnv(for: deck.worktreePath, in: targetTab)
                    deck.toggleSplit(
                        for: selected.id,
                        workspaceEnv: env,
                        onOSCEvent: { [weak targetTab] event in
                            targetTab?.handleTerminalOSCEvent(event, for: deck.worktreePath)
                        }
                    )
                    WorkspaceServiceRunner.shared.ensurePortPolling(for: deck.worktreePath, in: targetTab)
                } label: {
                    Image(systemName: selected.split == nil ? "rectangle.split.2x1" : "rectangle")
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                        .frame(width: 22, height: 20)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help(selected.split == nil ? "Split terminal" : "Close split terminal")
                .accessibilityLabel(selected.split == nil ? "Split Terminal" : "Close Split")
            }

            #if canImport(GhosttyKit)
            Text("Ghostty")
                .font(.system(size: 10, weight: .medium))
                .foregroundStyle(.tertiary)
                .padding(.trailing, 4)
            #endif
        }
        .padding(.horizontal, 8)
        .frame(height: 26)
        .background(Color(nsColor: .underPageBackgroundColor))
    }
}

private struct WorkspaceTerminalTabContent: View {
    @ObservedObject var tab: RepoTab
    @ObservedObject var terminalTab: WorkspaceTerminalTab

    var body: some View {
        if let split = terminalTab.split {
            HSplitView {
                TerminalPaneSurface(session: terminalTab.primary) {
                    terminalTab.focusedSessionID = terminalTab.primary.id
                    tab.clearTerminalAttention(for: terminalTab.primary.worktreePath)
                }
                TerminalPaneSurface(session: split) {
                    terminalTab.focusedSessionID = split.id
                    tab.clearTerminalAttention(for: split.worktreePath)
                }
            }
        } else {
            TerminalPaneSurface(session: terminalTab.primary) {
                terminalTab.focusedSessionID = terminalTab.primary.id
                tab.clearTerminalAttention(for: terminalTab.primary.worktreePath)
            }
        }
    }
}

/// Interactive AppKit terminal surface supporting `Shift+Enter` (`ESC[13;2u`), bracketed paste,
/// Ctrl+key combinations, and live PTY resize.
private struct TerminalPaneSurface: NSViewRepresentable {
    @ObservedObject var session: PTYSession
    let onFocusOrInput: () -> Void

    func makeNSView(context: Context) -> NSScrollView {
        let scrollView = ResizingTerminalScrollView()
        scrollView.hasVerticalScroller = true
        scrollView.autohidesScrollers = true
        scrollView.drawsBackground = true
        scrollView.backgroundColor = NSColor(calibratedWhite: 0.09, alpha: 1.0)
        scrollView.onResize = { [weak session] size in
            guard let session else { return }
            let cols = Self.clampedDimension(size.width / 7.8, min: 20, max: 500)
            let rows = Self.clampedDimension(size.height / 16.0, min: 5, max: 200)
            session.resize(cols: cols, rows: rows)
        }

        let textView = InteractiveTerminalTextView()
        textView.session = session
        textView.onFocusOrInput = onFocusOrInput
        textView.isEditable = false
        textView.isSelectable = true
        textView.drawsBackground = true
        textView.backgroundColor = NSColor(calibratedWhite: 0.09, alpha: 1.0)
        textView.textColor = NSColor(calibratedWhite: 0.92, alpha: 1.0)
        textView.font = NSFont.monospacedSystemFont(ofSize: 12.5, weight: .regular)
        textView.textContainerInset = NSSize(width: 8, height: 8)
        textView.autoresizingMask = [.width]
        textView.isVerticallyResizable = true
        textView.isHorizontallyResizable = false
        textView.textContainer?.widthTracksTextView = true

        scrollView.documentView = textView
        return scrollView
    }

    func updateNSView(_ scrollView: NSScrollView, context _: Context) {
        if let resizing = scrollView as? ResizingTerminalScrollView {
            resizing.onResize = { [weak session] size in
                guard let session else { return }
                let cols = Self.clampedDimension(size.width / 7.8, min: 20, max: 500)
                let rows = Self.clampedDimension(size.height / 16.0, min: 5, max: 200)
                session.resize(cols: cols, rows: rows)
            }
        }
        guard let textView = scrollView.documentView as? InteractiveTerminalTextView else { return }
        textView.session = session
        textView.onFocusOrInput = onFocusOrInput
        if textView.string != session.outputBuffer {
            textView.string = session.outputBuffer
            textView.scrollToEndOfDocument(nil)
        }
        let bounds = scrollView.contentView.bounds
        let cols = Self.clampedDimension(bounds.width / 7.8, min: 20, max: 500)
        let rows = Self.clampedDimension(bounds.height / 16.0, min: 5, max: 200)
        session.resize(cols: cols, rows: rows)
    }

    private static func clampedDimension(_ value: CGFloat, min minVal: UInt16, max maxVal: UInt16) -> UInt16 {
        guard value.isFinite else { return minVal }
        let clamped = Swift.max(Double(minVal), Swift.min(Double(maxVal), Double(value)))
        return UInt16(clamped)
    }
}

private final class ResizingTerminalScrollView: NSScrollView {
    var onResize: ((NSSize) -> Void)?

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        onResize?(contentView.bounds.size)
    }
}

private final class InteractiveTerminalTextView: NSTextView {
    weak var session: PTYSession?
    var onFocusOrInput: (() -> Void)?

    override var acceptsFirstResponder: Bool { true }

    override func becomeFirstResponder() -> Bool {
        onFocusOrInput?()
        return super.becomeFirstResponder()
    }

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        onFocusOrInput?()
        super.mouseDown(with: event)
    }

    override func paste(_: Any?) {
        guard let text = NSPasteboard.general.string(forType: .string), !text.isEmpty else { return }
        onFocusOrInput?()
        session?.sendBracketedPaste(text, pressEnter: false)
    }

    override func keyDown(with event: NSEvent) {
        guard let session else { return }
        onFocusOrInput?()

        let flags = event.modifierFlags.intersection(.deviceIndependentFlagsMask)

        // Let standard Cmd+C / Cmd+V / Cmd+A pass to AppKit responder actions.
        if flags.contains(.command) {
            super.keyDown(with: event)
            return
        }

        // Shift+Enter -> Kitty/Ghostty CSI u sequence so TUI agents (opencode, claude) insert newline.
        if event.keyCode == 36, flags.contains(.shift) {
            session.writeText("\u{1B}[13;2u")
            return
        }

        // Special navigation & editing keys.
        switch event.keyCode {
        case 36: // Return
            session.writeText("\r")
            return
        case 51: // Delete / Backspace
            session.writeText("\u{7F}")
            return
        case 53: // Escape
            session.writeText("\u{1B}")
            return
        case 48: // Tab
            session.writeText(flags.contains(.shift) ? "\u{1B}[Z" : "\t")
            return
        case 123: // Left
            session.writeText("\u{1B}[D")
            return
        case 124: // Right
            session.writeText("\u{1B}[C")
            return
        case 125: // Down
            session.writeText("\u{1B}[B")
            return
        case 126: // Up
            session.writeText("\u{1B}[A")
            return
        default:
            break
        }

        // Control+A .. Control+Z
        if flags.contains(.control), let scalar = event.charactersIgnoringModifiers?.lowercased().unicodeScalars.first {
            let v = scalar.value
            if v >= 0x61 && v <= 0x7A {
                let ctrlByte = UInt8(v - 0x60)
                session.write(Data([ctrlByte]))
                return
            }
        }

        if let chars = event.characters, !chars.isEmpty {
            session.writeText(chars)
        }
    }
}
