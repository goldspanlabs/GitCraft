import AppKit

/// Keeps the windows that tests put up out of sight, so that running the tests does not
/// disturb whoever is using the computer. Windows still lay out and draw as usual.
///
/// Call it from `setUp` in any test class that shows a window, directly or through the app.
@MainActor
enum TestWindows {
    static func keepOutOfSight() {
        _ = installed
    }

    private static let installed: Void = {
        // No Dock icon, and never the active app, so typing is not taken away.
        NSApplication.shared.setActivationPolicy(.prohibited)
        // Every public way of showing a window makes it invisible first.
        exchange(#selector(NSWindow.makeKeyAndOrderFront(_:)), #selector(NSWindow.unseen_makeKeyAndOrderFront(_:)))
        exchange(#selector(NSWindow.orderFront(_:)), #selector(NSWindow.unseen_orderFront(_:)))
        exchange(#selector(NSWindow.orderFrontRegardless), #selector(NSWindow.unseen_orderFrontRegardless))
        exchange(#selector(NSWindow.orderBack(_:)), #selector(NSWindow.unseen_orderBack(_:)))
        exchange(#selector(NSWindow.order(_:relativeTo:)), #selector(NSWindow.unseen_order(_:relativeTo:)))
        exchange(#selector(NSWindow.beginSheet(_:completionHandler:)), #selector(NSWindow.unseen_beginSheet(_:completionHandler:)))
        exchange(
            #selector(NSWindow.beginCriticalSheet(_:completionHandler:)),
            #selector(NSWindow.unseen_beginCriticalSheet(_:completionHandler:)))
    }()

    private static func exchange(_ original: Selector, _ replacement: Selector) {
        guard let first = class_getInstanceMethod(NSWindow.self, original),
              let second = class_getInstanceMethod(NSWindow.self, replacement)
        else { return assertionFailure("NSWindow has no \(original)") }
        method_exchangeImplementations(first, second)
    }
}

/// After the exchange, a call to one of these names runs AppKit's own method.
private extension NSWindow {
    func makeUnseen() {
        alphaValue = 0
        // Clicks go through to whatever is under it.
        ignoresMouseEvents = true
    }

    @objc func unseen_makeKeyAndOrderFront(_ sender: Any?) {
        makeUnseen()
        unseen_makeKeyAndOrderFront(sender)
    }

    @objc func unseen_orderFront(_ sender: Any?) {
        makeUnseen()
        unseen_orderFront(sender)
    }

    @objc func unseen_orderFrontRegardless() {
        makeUnseen()
        unseen_orderFrontRegardless()
    }

    @objc func unseen_orderBack(_ sender: Any?) {
        makeUnseen()
        unseen_orderBack(sender)
    }

    @objc func unseen_order(_ place: NSWindow.OrderingMode, relativeTo other: Int) {
        if place != .out { makeUnseen() }
        unseen_order(place, relativeTo: other)
    }

    @objc func unseen_beginSheet(_ sheet: NSWindow, completionHandler: ((NSApplication.ModalResponse) -> Void)?) {
        sheet.makeUnseen()
        unseen_beginSheet(sheet, completionHandler: completionHandler)
    }

    @objc func unseen_beginCriticalSheet(
        _ sheet: NSWindow, completionHandler: ((NSApplication.ModalResponse) -> Void)?
    ) {
        sheet.makeUnseen()
        unseen_beginCriticalSheet(sheet, completionHandler: completionHandler)
    }
}
