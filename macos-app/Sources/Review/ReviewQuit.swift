import AppKit
import Combine

/// Decides what quitting does while reviews are running: finish them in the background and
/// quit afterwards, cancel them and quit, or stay.
@MainActor
final class ReviewQuit {
    enum Answer {
        case finishInBackground, quitAndCancel, stay
    }

    private let runner: ReviewRunner
    /// How many reviews are under way.
    private let reviews: () -> Int
    /// Whether a window is showing, asked before the app hides itself.
    private let hasWindows: () -> Bool
    private let ask: (_ reviews: Int) -> Answer
    private let isSystemShuttingDown: () -> Bool
    private let hide: () -> Void
    private let terminate: () -> Void
    /// Set while the app only waits for its reviews to end before it quits.
    private var waiting: AnyCancellable?

    /// The app hid itself with no window to come back to, so the person returning needs one.
    private(set) var hidWithoutWindows = false

    init(
        runner: ReviewRunner, reviews: (() -> Int)? = nil,
        hasWindows: @escaping () -> Bool = {
            NSApplication.shared.windows.contains { $0.isVisible && $0.canBecomeMain }
        },
        ask: @escaping (Int) -> Answer,
        isSystemShuttingDown: @escaping () -> Bool, hide: @escaping () -> Void,
        terminate: @escaping () -> Void
    ) {
        self.runner = runner
        self.reviews = reviews ?? { runner.runCount }
        self.hasWindows = hasWindows
        self.ask = ask
        self.isSystemShuttingDown = isSystemShuttingDown
        self.hide = hide
        self.terminate = terminate
    }

    /// The answer to a request to quit.
    func reply() -> NSApplication.TerminateReply {
        // A shutdown or log out is never held up.
        guard reviews() > 0, !isSystemShuttingDown() else { return .terminateNow }
        switch ask(reviews()) {
        case .quitAndCancel:
            return .terminateNow
        case .stay:
            waiting = nil
            return .terminateCancel
        case .finishInBackground:
            // Reviews carry on while the question shows. With none left, no run will end to
            // say it is time to quit.
            guard reviews() > 0 else { return .terminateNow }
            // What waits for a run would start new ones in a hidden app.
            runner.stopQueueing()
            hidWithoutWindows = !hasWindows()
            waiting = runner.ended
                // In a later step, once the run that ended is fully cleared away.
                .receive(on: DispatchQueue.main)
                .sink { [weak self] _ in self?.quitIfDone() }
            hide()
            return .terminateCancel
        }
    }

    /// The person opened the app again, so it stays. Says whether it had hidden itself to
    /// finish, in which case its windows are still there.
    @discardableResult
    func personReturned() -> Bool {
        defer {
            if waiting != nil { runner.resumeQueueing() }
            waiting = nil
            hidWithoutWindows = false
        }
        return waiting != nil
    }

    private func quitIfDone() {
        guard waiting != nil, reviews() == 0 else { return }
        waiting = nil
        terminate()
    }

    nonisolated static func question(_ reviews: Int) -> String {
        reviews == 1 ? "A review is still running." : "\(reviews) reviews are still running."
    }

    nonisolated static func cancelButton(_ reviews: Int) -> String {
        reviews == 1 ? "Quit and Cancel Review" : "Quit and Cancel Reviews"
    }

    /// The app's own: asks with an alert, hides the app, and quits it.
    static func forApp() -> ReviewQuit {
        ReviewQuit(
            runner: .shared,
            ask: { reviews in
                let alert = NSAlert()
                alert.messageText = question(reviews)
                alert.informativeText =
                    "GitCraft can finish in the background and quit when it is done, or quit now and cancel."
                alert.addButton(withTitle: "Finish in Background")
                alert.addButton(withTitle: cancelButton(reviews))
                alert.addButton(withTitle: "Don't Quit").keyEquivalent = "\u{1b}"
                NSApp.activate()
                switch alert.runModal() {
                case .alertFirstButtonReturn: return .finishInBackground
                case .alertSecondButtonReturn: return .quitAndCancel
                default: return .stay
                }
            },
            isSystemShuttingDown: { quitReasonIsShutdown },
            hide: { NSApp.hide(nil) },
            terminate: { NSApp.terminate(nil) })
    }

    /// Whether the request to quit came from macOS shutting down, restarting, or logging out.
    private static var quitReasonIsShutdown: Bool {
        let reason = NSAppleEventManager.shared().currentAppleEvent?
            .attributeDescriptor(forKeyword: AEKeyword(kAEQuitReason))?.enumCodeValue
        guard let reason else { return false }
        return [
            kAELogOut, kAEReallyLogOut, kAEShowRestartDialog, kAERestart, kAEShowShutdownDialog,
            kAEShutDown,
        ].contains { OSType($0) == reason }
    }
}
