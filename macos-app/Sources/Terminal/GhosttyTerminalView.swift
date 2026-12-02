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
            _ = await store.ensureDeck(for: activePath, in: tab)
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
                WorkspaceTerminalTabContent(tab: tab, deck: deck, terminalTab: current)
            } else {
                Text("No active terminal")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
    }

    private func addNewTab() {
        let targetTab = tab
        let path = deck.worktreePath
        Task {
            await WorkspaceTerminalStore.shared.addTab(for: path, in: targetTab)
        }
    }

    private func splitFocusedPane(in tabID: UUID, axis: TerminalSplitAxis) {
        let targetTab = tab
        let path = deck.worktreePath
        Task {
            await WorkspaceTerminalStore.shared.splitPane(
                nil,
                in: tabID,
                for: path,
                axis: axis,
                in: targetTab
            )
        }
    }

    private var subTabBar: some View {
        HStack(spacing: 4) {
            ForEach(deck.tabs) { item in
                let isSelected = item.id == (deck.selectedTab?.id)
                HStack(spacing: 0) {
                    Button {
                        deck.selectedTabID = item.id
                        tab.clearTerminalAttention(for: deck.worktreePath)
                        tab.requestTerminalFocus()
                    } label: {
                        Text(item.title)
                            .font(.system(size: 11, weight: isSelected ? .semibold : .regular))
                            .foregroundStyle(isSelected ? Color.primary : Color.secondary)
                            .lineLimit(1)
                            .padding(.leading, 8)
                            .padding(.trailing, deck.tabs.count > 1 ? 4 : 8)
                            .padding(.vertical, 3)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)

                    if deck.tabs.count > 1 {
                        Button {
                            deck.closeTab(item.id)
                        } label: {
                            Image(systemName: "xmark")
                                .font(.system(size: 8, weight: .semibold))
                                .foregroundStyle(.secondary)
                                .padding(.trailing, 8)
                                .padding(.vertical, 3)
                                .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .help("Close terminal tab")
                    }
                }
                .background(
                    RoundedRectangle(cornerRadius: 4)
                        .fill(isSelected ? Color.primary.opacity(0.1) : Color.clear)
                )
                .contextMenu {
                    Button("Split Right") {
                        deck.selectedTabID = item.id
                        splitFocusedPane(in: item.id, axis: .horizontal)
                    }
                    Button("Split Down") {
                        deck.selectedTabID = item.id
                        splitFocusedPane(in: item.id, axis: .vertical)
                    }
                    if deck.tabs.count > 1 {
                        Divider()
                        Button("Close Tab", role: .destructive) {
                            deck.closeTab(item.id)
                        }
                    }
                }
            }

            Button(action: addNewTab) {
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
                WorkspaceTerminalSplitToolbar(
                    terminalTab: selected,
                    canCloseFocusedPane: deck.canClosePane(in: selected.id),
                    onSplitRight: { splitFocusedPane(in: selected.id, axis: .horizontal) },
                    onSplitDown: { splitFocusedPane(in: selected.id, axis: .vertical) },
                    onSwapPanes: { selected.swapSibling() },
                    onCloseFocusedPane: { deck.closePane(selected.focusedSession.id, in: selected.id) }
                )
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

private struct WorkspaceTerminalSplitToolbar: View {
    @ObservedObject var terminalTab: WorkspaceTerminalTab
    let canCloseFocusedPane: Bool
    let onSplitRight: () -> Void
    let onSplitDown: () -> Void
    let onSwapPanes: () -> Void
    let onCloseFocusedPane: () -> Void

    var body: some View {
        HStack(spacing: 2) {
            Button(action: onSplitRight) {
                Image(systemName: "rectangle.split.2x1")
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
                    .frame(width: 22, height: 20)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help("Split focused pane right")
            .accessibilityLabel("Split Terminal Right")

            Button(action: onSplitDown) {
                Image(systemName: "rectangle.split.1x2")
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
                    .frame(width: 22, height: 20)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help("Split focused pane down")
            .accessibilityLabel("Split Terminal Down")

            if terminalTab.isSplit {
                Button(action: onSwapPanes) {
                    Image(systemName: "arrow.left.arrow.right")
                        .font(.system(size: 10))
                        .foregroundStyle(.secondary)
                        .frame(width: 22, height: 20)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help("Swap focused pane with sibling")
                .accessibilityLabel("Swap Split Panes")

                Button(action: onCloseFocusedPane) {
                    Image(systemName: "xmark.rectangle")
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                        .frame(width: 22, height: 20)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .disabled(!canCloseFocusedPane)
                .help("Close focused pane")
                .accessibilityLabel("Close Focused Pane")
            }
        }
    }
}

struct TerminalPaneActions {
    let isSplit: Bool
    let canClosePane: Bool
    let onSplitRight: () -> Void
    let onSplitDown: () -> Void
    let onSwapPanes: () -> Void
    let onClosePane: () -> Void
    let onNewTab: () -> Void
    let onRestartPane: () -> Void
}

private struct WorkspaceTerminalTabContent: View {
    @ObservedObject var tab: RepoTab
    @ObservedObject var deck: WorkspaceTerminalDeck
    @ObservedObject var terminalTab: WorkspaceTerminalTab

    private func paneActions(for session: PTYSession) -> TerminalPaneActions {
        let targetTab = tab
        let worktreePath = deck.worktreePath
        let tabID = terminalTab.id
        let sessionID = session.id
        return TerminalPaneActions(
            isSplit: terminalTab.isSplit,
            canClosePane: deck.canClosePane(in: tabID),
            onSplitRight: { [weak targetTab] in
                guard let targetTab else { return }
                Task {
                    await WorkspaceTerminalStore.shared.splitPane(
                        sessionID,
                        in: tabID,
                        for: worktreePath,
                        axis: .horizontal,
                        in: targetTab
                    )
                }
            },
            onSplitDown: { [weak targetTab] in
                guard let targetTab else { return }
                Task {
                    await WorkspaceTerminalStore.shared.splitPane(
                        sessionID,
                        in: tabID,
                        for: worktreePath,
                        axis: .vertical,
                        in: targetTab
                    )
                }
            },
            onSwapPanes: {
                terminalTab.swapSibling(of: sessionID)
            },
            onClosePane: {
                deck.closePane(sessionID, in: tabID)
            },
            onNewTab: { [weak targetTab] in
                guard let targetTab else { return }
                Task {
                    await WorkspaceTerminalStore.shared.addTab(for: worktreePath, in: targetTab)
                }
            },
            onRestartPane: { [weak targetTab] in
                guard let targetTab else { return }
                Task {
                    await WorkspaceTerminalStore.shared.restartPane(
                        sessionID,
                        in: tabID,
                        for: worktreePath,
                        in: targetTab
                    )
                }
            }
        )
    }

    var body: some View {
        TerminalSplitTreeView(
            node: terminalTab.root,
            isSplit: terminalTab.isSplit,
            focusedSessionID: terminalTab.focusedSession.id,
            focusToken: tab.terminalFocusToken,
            actionsForSession: paneActions(for:),
            onFocusSession: { session in
                terminalTab.focusedSessionID = session.id
                tab.clearTerminalAttention(for: session.worktreePath)
            },
            onClaimFocusToken: { token, session in
                guard tab.isTerminalTabSelected,
                      deck.selectedTab?.id == terminalTab.id,
                      terminalTab.focusedSession.id == session.id
                else {
                    return false
                }
                return tab.consumeTerminalFocus(token)
            }
        )
    }
}

private struct TerminalSplitTreeView: View {
    let node: TerminalSplitNode
    let isSplit: Bool
    let focusedSessionID: UUID
    let focusToken: UUID?
    let actionsForSession: (PTYSession) -> TerminalPaneActions
    let onFocusSession: (PTYSession) -> Void
    let onClaimFocusToken: (UUID, PTYSession) -> Bool

    var body: some View {
        switch node {
        case let .leaf(session):
            let isPaneFocused = focusedSessionID == session.id
            let paneFocusToken = isPaneFocused ? focusToken : nil
            if isSplit {
                TerminalSplitPaneChrome(
                    session: session,
                    isFocused: isPaneFocused,
                    focusToken: paneFocusToken,
                    actions: actionsForSession(session),
                    onFocusOrInput: { onFocusSession(session) },
                    onClaimFocusToken: { token in onClaimFocusToken(token, session) }
                )
                .id(session.id)
            } else {
                TerminalPaneSurfaceHost(
                    session: session,
                    focusToken: paneFocusToken,
                    actions: actionsForSession(session),
                    onFocusOrInput: { onFocusSession(session) },
                    onClaimFocusToken: { token in onClaimFocusToken(token, session) }
                )
                .id(session.id)
            }
        case let .split(id, axis, first, second):
            if axis == .horizontal {
                HSplitView {
                    TerminalSplitTreeView(
                        node: first,
                        isSplit: isSplit,
                        focusedSessionID: focusedSessionID,
                        focusToken: focusToken,
                        actionsForSession: actionsForSession,
                        onFocusSession: onFocusSession,
                        onClaimFocusToken: onClaimFocusToken
                    )
                    .frame(minWidth: 140)
                    TerminalSplitTreeView(
                        node: second,
                        isSplit: isSplit,
                        focusedSessionID: focusedSessionID,
                        focusToken: focusToken,
                        actionsForSession: actionsForSession,
                        onFocusSession: onFocusSession,
                        onClaimFocusToken: onClaimFocusToken
                    )
                    .frame(minWidth: 140)
                }
                .id(id)
            } else {
                VSplitView {
                    TerminalSplitTreeView(
                        node: first,
                        isSplit: isSplit,
                        focusedSessionID: focusedSessionID,
                        focusToken: focusToken,
                        actionsForSession: actionsForSession,
                        onFocusSession: onFocusSession,
                        onClaimFocusToken: onClaimFocusToken
                    )
                    .frame(minHeight: 70)
                    TerminalSplitTreeView(
                        node: second,
                        isSplit: isSplit,
                        focusedSessionID: focusedSessionID,
                        focusToken: focusToken,
                        actionsForSession: actionsForSession,
                        onFocusSession: onFocusSession,
                        onClaimFocusToken: onClaimFocusToken
                    )
                    .frame(minHeight: 70)
                }
                .id(id)
            }
        }
    }
}

private struct TerminalSplitPaneChrome: View {
    @ObservedObject var session: PTYSession
    let isFocused: Bool
    let focusToken: UUID?
    let actions: TerminalPaneActions
    let onFocusOrInput: () -> Void
    let onClaimFocusToken: (UUID) -> Bool
    @Environment(\.colorScheme) private var colorScheme

    private var headerBackground: Color {
        if colorScheme == .dark {
            return Color(nsColor: NSColor(calibratedWhite: isFocused ? 0.14 : 0.11, alpha: 1.0))
        }
        return Color(nsColor: NSColor(calibratedWhite: isFocused ? 0.92 : 0.95, alpha: 1.0))
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 6) {
                Circle()
                    .fill(isFocused ? Color.accentColor : Color.secondary.opacity(0.4))
                    .frame(width: 6, height: 6)

                Text(session.title)
                    .font(.system(size: 10.5, weight: isFocused ? .semibold : .regular))
                    .foregroundStyle(isFocused ? Color.primary : Color.secondary)
                    .lineLimit(1)

                if !session.isRunning {
                    Text("Exited")
                        .font(.system(size: 9.5, weight: .medium))
                        .foregroundStyle(Color.orange)
                }

                Spacer(minLength: 4)

                Button(action: actions.onClosePane) {
                    Image(systemName: "xmark")
                        .font(.system(size: 8.5, weight: .semibold))
                        .foregroundStyle(.secondary)
                        .frame(width: 16, height: 16)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help("Close pane")
                .accessibilityLabel("Close Pane")
            }
            .padding(.horizontal, 8)
            .frame(height: 20)
            .background(headerBackground)
            .contentShape(Rectangle())
            .onTapGesture(perform: onFocusOrInput)

            TerminalPaneSurfaceHost(
                session: session,
                focusToken: focusToken,
                actions: actions,
                onFocusOrInput: onFocusOrInput,
                onClaimFocusToken: onClaimFocusToken
            )
        }
        .overlay(alignment: .top) {
            if isFocused {
                Rectangle()
                    .fill(Color.accentColor.opacity(0.85))
                    .frame(height: 1.5)
            }
        }
    }
}

/// Routes a terminal pane to `GhosttyMetalPaneSurface` (`libghostty`) when available on the
/// session, falling back to the built-in AppKit PTY surface otherwise.
private struct TerminalPaneSurfaceHost: View {
    @ObservedObject var session: PTYSession
    let focusToken: UUID?
    let actions: TerminalPaneActions
    let onFocusOrInput: () -> Void
    let onClaimFocusToken: (UUID) -> Bool

    var body: some View {
        #if canImport(GhosttyKit)
        if let surfaceView = session.ghosttySurfaceView {
            GhosttyMetalPaneSurface(
                session: session,
                surfaceView: surfaceView,
                focusToken: focusToken,
                actions: actions,
                onFocusOrInput: onFocusOrInput,
                onClaimFocusToken: onClaimFocusToken
            )
        } else {
            TerminalPaneSurface(
                session: session,
                focusToken: focusToken,
                actions: actions,
                onFocusOrInput: onFocusOrInput,
                onClaimFocusToken: onClaimFocusToken
            )
        }
        #else
        TerminalPaneSurface(
            session: session,
            focusToken: focusToken,
            actions: actions,
            onFocusOrInput: onFocusOrInput,
            onClaimFocusToken: onClaimFocusToken
        )
        #endif
    }
}

/// Interactive AppKit terminal surface supporting `Shift+Enter` (`ESC[13;2u`), bracketed paste,
/// Ctrl+key combinations, right-click pane management, and live PTY resize.
private struct TerminalPaneSurface: NSViewRepresentable {
    private static let terminalFont = NSFont.monospacedSystemFont(ofSize: 12.5, weight: .regular)
    private static let containerInset = NSSize(width: 8, height: 8)
    private static let cellWidth: CGFloat = {
        let sample = ("MMMMMMMMMM" as NSString).size(withAttributes: [.font: terminalFont]).width / 10.0
        return max(6.0, sample)
    }()
    private static let cellHeight: CGFloat = {
        let lm = NSLayoutManager()
        return max(12.0, lm.defaultLineHeight(for: terminalFont))
    }()

    @ObservedObject var session: PTYSession
    let focusToken: UUID?
    let actions: TerminalPaneActions
    let onFocusOrInput: () -> Void
    let onClaimFocusToken: (UUID) -> Bool
    @Environment(\.colorScheme) private var colorScheme

    private var backgroundNSColor: NSColor {
        colorScheme == .dark
            ? NSColor(calibratedWhite: 0.09, alpha: 1.0)
            : NSColor(calibratedWhite: 0.98, alpha: 1.0)
    }

    private var foregroundNSColor: NSColor {
        colorScheme == .dark
            ? NSColor(calibratedWhite: 0.92, alpha: 1.0)
            : NSColor(calibratedWhite: 0.12, alpha: 1.0)
    }

    private static func gridDimensions(for contentSize: NSSize) -> (cols: UInt16, rows: UInt16) {
        let usableWidth = max(0, contentSize.width - containerInset.width * 2 - 2)
        let usableHeight = max(0, contentSize.height - containerInset.height * 2)
        let cols = clampedDimension(floor(usableWidth / cellWidth), min: 20, max: 500)
        let rows = clampedDimension(floor(usableHeight / cellHeight), min: 5, max: 200)
        return (cols, rows)
    }

    func makeNSView(context: Context) -> NSScrollView {
        let scrollView = ResizingTerminalScrollView()
        scrollView.hasVerticalScroller = true
        scrollView.autohidesScrollers = true
        scrollView.drawsBackground = true
        scrollView.backgroundColor = backgroundNSColor
        scrollView.onResize = { [weak session] size in
            guard let session else { return }
            let dims = Self.gridDimensions(for: size)
            session.resize(cols: dims.cols, rows: dims.rows)
        }
        scrollView.session = session
        scrollView.onFocusOrInput = onFocusOrInput
        scrollView.registerForDraggedTypes(TerminalDropHandler.supportedPasteboardTypes)

        let textView = InteractiveTerminalTextView()
        textView.session = session
        textView.paneActions = actions
        textView.onFocusOrInput = onFocusOrInput
        textView.isEditable = false
        textView.isSelectable = true
        textView.drawsBackground = true
        textView.backgroundColor = backgroundNSColor
        textView.textColor = foregroundNSColor
        textView.font = Self.terminalFont
        textView.textContainerInset = Self.containerInset
        textView.autoresizingMask = [.width]
        textView.isVerticallyResizable = true
        textView.isHorizontallyResizable = false
        // TerminalScreenBuffer already wraps lines to exact PTY columns; disabling NSTextView
        // soft-wrapping prevents phantom line wraps when wide Unicode glyphs exceed cellWidth.
        textView.textContainer?.lineFragmentPadding = 0
        textView.textContainer?.widthTracksTextView = false
        textView.textContainer?.containerSize = NSSize(
            width: CGFloat.greatestFiniteMagnitude,
            height: CGFloat.greatestFiniteMagnitude
        )
        textView.unregisterDraggedTypes()

        scrollView.documentView = textView
        if let focusToken {
            textView.requestFocus(token: focusToken, onClaim: onClaimFocusToken)
        } else {
            textView.cancelPendingFocus()
        }
        return scrollView
    }

    func updateNSView(_ scrollView: NSScrollView, context _: Context) {
        scrollView.backgroundColor = backgroundNSColor
        if let resizing = scrollView as? ResizingTerminalScrollView {
            resizing.session = session
            resizing.onFocusOrInput = onFocusOrInput
            resizing.onResize = { [weak session] size in
                guard let session else { return }
                let dims = Self.gridDimensions(for: size)
                session.resize(cols: dims.cols, rows: dims.rows)
            }
        }
        guard let textView = scrollView.documentView as? InteractiveTerminalTextView else { return }
        textView.session = session
        textView.paneActions = actions
        textView.onFocusOrInput = onFocusOrInput
        textView.backgroundColor = backgroundNSColor
        textView.textColor = foregroundNSColor
        if textView.string != session.outputBuffer {
            textView.string = session.outputBuffer
            textView.scrollToEndOfDocument(nil)
        }
        let dims = Self.gridDimensions(for: scrollView.contentView.bounds.size)
        session.resize(cols: dims.cols, rows: dims.rows)
        if let focusToken {
            textView.requestFocus(token: focusToken, onClaim: onClaimFocusToken)
        } else {
            textView.cancelPendingFocus()
        }
    }

    private static func clampedDimension(_ value: CGFloat, min minVal: UInt16, max maxVal: UInt16) -> UInt16 {
        guard value.isFinite else { return minVal }
        let clamped = Swift.max(Double(minVal), Swift.min(Double(maxVal), Double(value)))
        return UInt16(clamped)
    }
}

private final class ResizingTerminalScrollView: NSScrollView {
    weak var session: PTYSession?
    var onFocusOrInput: (() -> Void)?
    var onResize: ((NSSize) -> Void)?
    private var dropHighlightOverlay: TerminalDropHighlightOverlay?

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        onResize?(contentView.bounds.size)
        dropHighlightOverlay?.frame = bounds
    }

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
        guard TerminalDropHandler.canAcceptDrag(from: sender.draggingPasteboard) else {
            setDropHighlightVisible(false)
            return []
        }
        setDropHighlightVisible(true)
        return .copy
    }

    override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation {
        guard TerminalDropHandler.canAcceptDrag(from: sender.draggingPasteboard) else {
            setDropHighlightVisible(false)
            return []
        }
        setDropHighlightVisible(true)
        return .copy
    }

    override func draggingExited(_: NSDraggingInfo?) {
        setDropHighlightVisible(false)
    }

    override func draggingEnded(_: NSDraggingInfo) {
        setDropHighlightVisible(false)
    }

    override func prepareForDragOperation(_ sender: NSDraggingInfo) -> Bool {
        TerminalDropHandler.canAcceptDrag(from: sender.draggingPasteboard)
    }

    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        setDropHighlightVisible(false)
        guard let text = TerminalDropHandler.extractDropText(from: sender.draggingPasteboard),
              !text.isEmpty
        else { return false }

        if let documentView {
            window?.makeFirstResponder(documentView)
        }
        onFocusOrInput?()
        return session?.sendBracketedPaste(text, pressEnter: false) ?? false
    }

    private func setDropHighlightVisible(_ visible: Bool) {
        if visible {
            if let overlay = dropHighlightOverlay {
                overlay.frame = bounds
                overlay.isHidden = false
            } else {
                let overlay = TerminalDropHighlightOverlay(frame: bounds)
                addSubview(overlay)
                dropHighlightOverlay = overlay
            }
        } else {
            dropHighlightOverlay?.removeFromSuperview()
            dropHighlightOverlay = nil
        }
    }
}

final class InteractiveTerminalTextView: NSTextView {
    weak var session: PTYSession?
    var paneActions: TerminalPaneActions?
    var onFocusOrInput: (() -> Void)?
    private var pendingFocusToken: UUID?
    private var pendingFocusClaim: ((UUID) -> Bool)?

    override var acceptsFirstResponder: Bool { true }

    func requestFocus(token: UUID, onClaim: @escaping (UUID) -> Bool) {
        guard pendingFocusToken != token else { return }
        pendingFocusToken = token
        pendingFocusClaim = onClaim
        if window != nil {
            DispatchQueue.main.async { [weak self] in
                self?.applyPendingFocusIfAttached()
            }
        }
    }

    func cancelPendingFocus() {
        pendingFocusToken = nil
        pendingFocusClaim = nil
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if window == nil {
            cancelPendingFocus()
        } else if pendingFocusToken != nil {
            DispatchQueue.main.async { [weak self] in
                self?.applyPendingFocusIfAttached()
            }
        }
    }

    private func applyPendingFocusIfAttached() {
        guard let token = pendingFocusToken, let window, !isHiddenOrHasHiddenAncestor else { return }
        let claim = pendingFocusClaim
        pendingFocusToken = nil
        pendingFocusClaim = nil
        guard claim?(token) == true else { return }
        if window.firstResponder !== self {
            _ = window.makeFirstResponder(self)
        }
    }

    override func becomeFirstResponder() -> Bool {
        onFocusOrInput?()
        return super.becomeFirstResponder()
    }

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        onFocusOrInput?()
        super.mouseDown(with: event)
    }

    override func menu(for event: NSEvent) -> NSMenu? {
        window?.makeFirstResponder(self)
        onFocusOrInput?()

        let menu = NSMenu()
        menu.autoenablesItems = false

        let copyItem = NSMenuItem(title: "Copy", action: #selector(copy(_:)), keyEquivalent: "")
        copyItem.target = self
        copyItem.isEnabled = selectedRange().length > 0
        menu.addItem(copyItem)

        let pasteItem = NSMenuItem(title: "Paste", action: #selector(paste(_:)), keyEquivalent: "")
        pasteItem.target = self
        pasteItem.isEnabled = NSPasteboard.general.string(forType: .string)?.isEmpty == false
        menu.addItem(pasteItem)

        let clearItem = NSMenuItem(title: "Clear", action: #selector(handleClearTerminal), keyEquivalent: "")
        clearItem.target = self
        menu.addItem(clearItem)

        if let actions = paneActions {
            menu.addItem(.separator())

            let splitRightItem = NSMenuItem(title: "Split Right", action: #selector(handleSplitRight), keyEquivalent: "")
            splitRightItem.target = self
            menu.addItem(splitRightItem)

            let splitDownItem = NSMenuItem(title: "Split Down", action: #selector(handleSplitDown), keyEquivalent: "")
            splitDownItem.target = self
            menu.addItem(splitDownItem)

            if actions.isSplit {
                let swapItem = NSMenuItem(title: "Swap Panes", action: #selector(handleSwapPanes), keyEquivalent: "")
                swapItem.target = self
                menu.addItem(swapItem)
            }

            let closeItem = NSMenuItem(title: "Close Pane", action: #selector(handleClosePane), keyEquivalent: "")
            closeItem.target = self
            closeItem.isEnabled = actions.canClosePane
            menu.addItem(closeItem)

            menu.addItem(.separator())

            let newTabItem = NSMenuItem(title: "New Terminal Tab", action: #selector(handleNewTab), keyEquivalent: "")
            newTabItem.target = self
            menu.addItem(newTabItem)

            let restartItem = NSMenuItem(title: "Restart Session", action: #selector(handleRestartPane), keyEquivalent: "")
            restartItem.target = self
            menu.addItem(restartItem)
        }

        return menu
    }

    @objc private func handleClearTerminal() {
        session?.clearScreen()
    }

    @objc private func handleSplitRight() {
        paneActions?.onSplitRight()
    }

    @objc private func handleSplitDown() {
        paneActions?.onSplitDown()
    }

    @objc private func handleSwapPanes() {
        paneActions?.onSwapPanes()
    }

    @objc private func handleClosePane() {
        paneActions?.onClosePane()
    }

    @objc private func handleNewTab() {
        paneActions?.onNewTab()
    }

    @objc private func handleRestartPane() {
        paneActions?.onRestartPane()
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
