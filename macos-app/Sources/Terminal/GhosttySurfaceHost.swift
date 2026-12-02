#if canImport(GhosttyKit)
import AppKit
import Carbon
import GhosttyKit
import SwiftUI

private struct UncheckedSendablePointer: @unchecked Sendable {
    let rawValue: UnsafeMutableRawPointer?
}

/// Singleton host for `libghostty` (`ghostty_app_t`), managing its lifecycle, Light/Dark
/// theme files, clipboard callbacks, and OSC/action dispatch to `GhosttyMetalSurfaceView` instances.
@MainActor
final class GhosttyAppRuntime {
    static let shared = GhosttyAppRuntime()

    private(set) var app: ghostty_app_t?
    private var config: ghostty_config_t?
    private var configPath: String?
    private var configDirectory: URL?
    private var tickScheduled = false
    private var pendingTeardowns: [ObjectIdentifier: (
        surface: ghostty_surface_t,
        view: GhosttyMetalSurfaceView,
        group: DispatchGroup,
        rootPID: pid_t,
        jobPGIDs: [pid_t]
    )] = [:]
    private var currentColorScheme: ghostty_color_scheme_e = {
        let match = NSApp?.effectiveAppearance.bestMatch(from: [.aqua, .darkAqua])
        return match == .aqua ? GHOSTTY_COLOR_SCHEME_LIGHT : GHOSTTY_COLOR_SCHEME_DARK
    }()

    /// True when running under XCTest so headless unit tests don't spin up Metal/GPU pipelines.
    static var isRunningTests: Bool {
        ProcessInfo.processInfo.environment["XCTestConfigurationFilePath"] != nil
            || NSClassFromString("XCTestCase") != nil
    }

    var isAvailable: Bool {
        guard !Self.isRunningTests else { return false }
        ensureInitialized()
        return app != nil
    }

    private init() {}

    func ensureInitialized() {
        guard app == nil, !Self.isRunningTests else { return }

        configureResourcesEnvironmentIfNeeded()
        _ = ghostty_init(UInt(CommandLine.argc), CommandLine.unsafeArgv)

        guard let cfg = ghostty_config_new() else { return }
        if let configPath = writeDefaultConfigFiles() {
            self.configPath = configPath
            configPath.withCString { cPath in
                ghostty_config_load_file(cfg, cPath)
            }
        }
        ghostty_config_finalize(cfg)

        var runtimeCfg = ghostty_runtime_config_s(
            userdata: Unmanaged.passUnretained(self).toOpaque(),
            supports_selection_clipboard: false,
            wakeup_cb: { userdata in
                GhosttyAppRuntime.handleWakeup(userdata)
            },
            action_cb: { app, target, action in
                GhosttyAppRuntime.handleAction(app, target: target, action: action)
            },
            read_clipboard_cb: { userdata, location, state, mimes, mimesLen, list in
                GhosttyAppRuntime.handleReadClipboard(
                    userdata,
                    location: location,
                    state: state,
                    mimes: mimes,
                    mimesLen: mimesLen,
                    list: list
                )
            },
            confirm_read_clipboard_cb: { userdata, confirm, state, request in
                GhosttyAppRuntime.handleConfirmReadClipboard(
                    userdata,
                    confirm: confirm,
                    state: state,
                    request: request
                )
            },
            write_clipboard_cb: { userdata, location, content, len, confirm in
                GhosttyAppRuntime.handleWriteClipboard(
                    userdata,
                    location: location,
                    content: content,
                    len: len,
                    confirm: confirm
                )
            },
            close_surface_cb: { userdata, processAlive in
                GhosttyAppRuntime.handleCloseSurface(userdata, processAlive: processAlive)
            }
        )

        guard let created = ghostty_app_new(&runtimeCfg, cfg) else {
            ghostty_config_free(cfg)
            return
        }

        self.config = cfg
        self.app = created

        if let nsApp = NSApp {
            ghostty_app_set_focus(created, nsApp.isActive)
        }
        ghostty_app_set_color_scheme(created, currentColorScheme)

        let center = NotificationCenter.default
        center.addObserver(
            self,
            selector: #selector(applicationDidBecomeActive),
            name: NSApplication.didBecomeActiveNotification,
            object: nil
        )
        center.addObserver(
            self,
            selector: #selector(applicationDidResignActive),
            name: NSApplication.didResignActiveNotification,
            object: nil
        )
        center.addObserver(
            self,
            selector: #selector(keyboardSelectionDidChange),
            name: NSTextInputContext.keyboardSelectionDidChangeNotification,
            object: nil
        )
    }

    func setColorScheme(_ scheme: ColorScheme) {
        let mapped: ghostty_color_scheme_e = (scheme == .light)
            ? GHOSTTY_COLOR_SCHEME_LIGHT
            : GHOSTTY_COLOR_SCHEME_DARK
        guard mapped != currentColorScheme else { return }
        currentColorScheme = mapped
        if let app {
            ghostty_app_set_color_scheme(app, mapped)
        }
    }

    func reloadConfig(soft: Bool, surface: ghostty_surface_t? = nil) {
        guard let app else { return }
        let targetConfig: ghostty_config_t?
        if soft {
            targetConfig = config
        } else if let newCfg = ghostty_config_new() {
            if let configPath {
                configPath.withCString { cPath in
                    ghostty_config_load_file(newCfg, cPath)
                }
            }
            ghostty_config_finalize(newCfg)
            if let old = config {
                ghostty_config_free(old)
            }
            config = newCfg
            targetConfig = newCfg
        } else {
            targetConfig = config
        }

        guard let targetConfig else { return }
        if let surface {
            ghostty_surface_update_config(surface, targetConfig)
        } else {
            ghostty_app_update_config(app, targetConfig)
        }
    }

    func registerPendingTeardown(
        _ surface: ghostty_surface_t,
        view: GhosttyMetalSurfaceView,
        group: DispatchGroup,
        rootPID: pid_t,
        jobPGIDs: [pid_t]
    ) -> ObjectIdentifier {
        let key = ObjectIdentifier(view)
        pendingTeardowns[key] = (surface, view, group, rootPID, jobPGIDs)
        return key
    }

    func finishPendingTeardown(_ key: ObjectIdentifier) {
        guard let entry = pendingTeardowns.removeValue(forKey: key) else { return }
        ghostty_surface_free(entry.surface)
        withExtendedLifetime(entry.view) {}
    }

    func shutdown() {
        NotificationCenter.default.removeObserver(self)
        // Drain any asynchronous surface teardowns (completing remaining PGID escalation
        // synchronously if the background worker hasn't finished yet) before freeing `ghostty_app_t`.
        let pending = pendingTeardowns
        pendingTeardowns.removeAll()
        for (_, entry) in pending {
            if entry.group.wait(timeout: .now() + .milliseconds(650)) == .timedOut, entry.rootPID > 0 {
                PTYSession.terminateShellAndJobs(
                    shellPID: entry.rootPID,
                    jobPGIDs: entry.jobPGIDs,
                    timeoutMs: 250
                )
            }
            ghostty_surface_free(entry.surface)
            withExtendedLifetime(entry.view) {}
        }
        if let app {
            ghostty_app_free(app)
            self.app = nil
        }
        if let config {
            ghostty_config_free(config)
            self.config = nil
        }
        if let dir = configDirectory {
            try? FileManager.default.removeItem(at: dir)
            configDirectory = nil
        }
    }

    @objc private func applicationDidBecomeActive() {
        if let app {
            ghostty_app_set_focus(app, true)
        }
    }

    @objc private func applicationDidResignActive() {
        if let app {
            ghostty_app_set_focus(app, false)
        }
    }

    @objc private func keyboardSelectionDidChange() {
        if let app {
            ghostty_app_keyboard_changed(app)
        }
    }

    private func configureResourcesEnvironmentIfNeeded() {
        let fm = FileManager.default
        if let bundleRes = Bundle.main.resourceURL {
            let ghosttyDir = bundleRes.appendingPathComponent("ghostty", isDirectory: true)
            let terminfoDir = bundleRes.appendingPathComponent("terminfo", isDirectory: true)
            if fm.fileExists(atPath: ghosttyDir.appendingPathComponent("shell-integration").path) {
                setenv("GHOSTTY_RESOURCES_DIR", ghosttyDir.path, 0)
            }
            if fm.fileExists(atPath: terminfoDir.appendingPathComponent("78/xterm-ghostty").path) {
                setenv("TERMINFO_DIRS", terminfoDir.path, 0)
            }
        }
    }

    private func scheduleTick() {
        guard !tickScheduled else { return }
        tickScheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.tickScheduled = false
            if let app = self.app {
                ghostty_app_tick(app)
            }
        }
    }

    /// Writes GitCraft's built-in Light and Dark Ghostty theme files and base config to a
    /// private temporary directory so Ghostty switches themes live with macOS appearance.
    private func writeDefaultConfigFiles() -> String? {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("gitcraft-ghostty-\(ProcessInfo.processInfo.processIdentifier)", isDirectory: true)
        do {
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            let darkURL = dir.appendingPathComponent("gitcraft-dark")
            let lightURL = dir.appendingPathComponent("gitcraft-light")
            let configURL = dir.appendingPathComponent("config")

            let darkTheme = """
            background = #171717
            foreground = #ebebeb
            cursor-color = #ebebeb
            cursor-text = #171717
            selection-background = #264f78
            selection-foreground = #ffffff
            palette = 0=#1f1f1f
            palette = 1=#f14c4c
            palette = 2=#23d18b
            palette = 3=#f5f543
            palette = 4=#3b8eea
            palette = 5=#d670d6
            palette = 6=#29b8db
            palette = 7=#e5e5e5
            palette = 8=#666666
            palette = 9=#f14c4c
            palette = 10=#23d18b
            palette = 11=#f5f543
            palette = 12=#3b8eea
            palette = 13=#d670d6
            palette = 14=#29b8db
            palette = 15=#ffffff
            """

            let lightTheme = """
            background = #fafafa
            foreground = #1f1f1f
            cursor-color = #1f1f1f
            cursor-text = #fafafa
            selection-background = #b4d5fe
            selection-foreground = #1f1f1f
            palette = 0=#1f1f1f
            palette = 1=#cd3131
            palette = 2=#008000
            palette = 3=#949800
            palette = 4=#0451a5
            palette = 5=#bc05bc
            palette = 6=#0598bc
            palette = 7=#555555
            palette = 8=#666666
            palette = 9=#cd3131
            palette = 10=#14ce14
            palette = 11=#b5ba00
            palette = 12=#0451a5
            palette = 13=#bc05bc
            palette = 14=#0598bc
            palette = 15=#a5a5a5
            """

            let baseConfig = """
            theme = light:\(lightURL.path),dark:\(darkURL.path)
            font-size = 12.5
            window-padding-x = 8
            window-padding-y = 8
            confirm-close-surface = false
            shell-integration = detect
            mouse-hide-while-typing = true
            scrollback-limit = 10000000
            keybind = shift+enter=text:\\x1b[13;2u
            """

            try darkTheme.write(to: darkURL, atomically: true, encoding: .utf8)
            try lightTheme.write(to: lightURL, atomically: true, encoding: .utf8)
            try baseConfig.write(to: configURL, atomically: true, encoding: .utf8)
            configDirectory = dir
            return configURL.path
        } catch {
            return nil
        }
    }

    // MARK: - C Callbacks

    private nonisolated static func handleWakeup(_ userdata: UnsafeMutableRawPointer?) {
        guard let userdata else { return }
        let runtime = Unmanaged<GhosttyAppRuntime>.fromOpaque(userdata).takeUnretainedValue()
        DispatchQueue.main.async {
            MainActor.assumeIsolated {
                runtime.scheduleTick()
            }
        }
    }

    private nonisolated static func surfaceView(from userdata: UnsafeMutableRawPointer?) -> GhosttyMetalSurfaceView? {
        guard let userdata else { return nil }
        let view = Unmanaged<GhosttyMetalSurfaceView>.fromOpaque(userdata).takeUnretainedValue()
        return view.isClosing ? nil : view
    }

    private nonisolated static func surfaceView(from target: ghostty_target_s) -> GhosttyMetalSurfaceView? {
        guard target.tag == GHOSTTY_TARGET_SURFACE,
              let surface = target.target.surface,
              let ud = ghostty_surface_userdata(surface)
        else { return nil }
        return surfaceView(from: ud)
    }

    private nonisolated static func handleCloseSurface(_ userdata: UnsafeMutableRawPointer?, processAlive: Bool) {
        guard let view = surfaceView(from: userdata) else { return }
        DispatchQueue.main.async {
            MainActor.assumeIsolated {
                view.handleSurfaceClosed(processAlive: processAlive)
            }
        }
    }

    private nonisolated static func handleAction(
        _: ghostty_app_t?,
        target: ghostty_target_s,
        action: ghostty_action_s
    ) -> Bool {
        let targetView = surfaceView(from: target)

        switch action.tag {
        case GHOSTTY_ACTION_DESKTOP_NOTIFICATION:
            let notif = action.action.desktop_notification
            let title = notif.title.map { String(cString: $0) }
            let body = notif.body.map { String(cString: $0) } ?? ""
            let cleanedTitle = title?.trimmingCharacters(in: .whitespacesAndNewlines)
            let cleanedBody = body.trimmingCharacters(in: .whitespacesAndNewlines)
            let finalBody = cleanedBody.isEmpty ? (cleanedTitle ?? "") : cleanedBody
            guard !finalBody.isEmpty, let view = targetView else { return true }
            let event = TerminalOSCEvent.notification(
                title: (cleanedTitle?.isEmpty == false) ? cleanedTitle : nil,
                body: finalBody
            )
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    view.emitOSCEvent(event)
                }
            }
            return true

        case GHOSTTY_ACTION_PROGRESS_REPORT:
            let report = action.action.progress_report
            let stateInt: Int
            switch report.state {
            case GHOSTTY_PROGRESS_STATE_REMOVE: stateInt = 0
            case GHOSTTY_PROGRESS_STATE_SET: stateInt = 1
            case GHOSTTY_PROGRESS_STATE_ERROR: stateInt = 2
            case GHOSTTY_PROGRESS_STATE_INDETERMINATE: stateInt = 3
            case GHOSTTY_PROGRESS_STATE_PAUSE: stateInt = 4
            default: stateInt = 0
            }
            let percent: Int? = report.progress >= 0 ? Int(report.progress) : nil
            guard let view = targetView else { return true }
            let event = TerminalOSCEvent.progress(state: stateInt, percent: percent)
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    view.emitOSCEvent(event)
                }
            }
            return true

        case GHOSTTY_ACTION_PWD:
            guard let pwdPtr = action.action.pwd.pwd, let view = targetView else { return true }
            let pwd = String(cString: pwdPtr)
            guard !pwd.isEmpty else { return true }
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    view.emitOSCEvent(.workingDirectory(pwd))
                }
            }
            return true

        case GHOSTTY_ACTION_SET_TITLE:
            guard let titlePtr = action.action.set_title.title, let view = targetView else { return true }
            let title = String(cString: titlePtr).trimmingCharacters(in: .whitespacesAndNewlines)
            guard !title.isEmpty else { return true }
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    view.handleTitleChange(title)
                }
            }
            return true

        case GHOSTTY_ACTION_SET_TAB_TITLE:
            guard let titlePtr = action.action.set_tab_title.title, let view = targetView else { return true }
            let title = String(cString: titlePtr).trimmingCharacters(in: .whitespacesAndNewlines)
            guard !title.isEmpty else { return true }
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    view.handleTitleChange(title)
                }
            }
            return true

        case GHOSTTY_ACTION_SHOW_CHILD_EXITED:
            guard let view = targetView else { return false }
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    view.handleChildExited()
                }
            }
            // Return `false` so Ghostty preserves its built-in child-exited notice.
            return false

        case GHOSTTY_ACTION_SELECTION_CHANGED:
            guard let view = targetView else { return false }
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    NSAccessibility.post(element: view, notification: .selectedTextChanged)
                }
            }
            return true

        case GHOSTTY_ACTION_OPEN_URL:
            let open = action.action.open_url
            guard let urlPtr = open.url, open.len > 0 else { return false }
            let raw = String(
                bytes: UnsafeBufferPointer(
                    start: UnsafeRawPointer(urlPtr).assumingMemoryBound(to: UInt8.self),
                    count: Int(open.len)
                ),
                encoding: .utf8
            )
            guard let raw, let url = URL(string: raw),
                  let scheme = url.scheme?.lowercased(),
                  scheme == "http" || scheme == "https" || scheme == "file"
            else { return false }
            DispatchQueue.main.async {
                NSWorkspace.shared.open(url)
            }
            return true

        case GHOSTTY_ACTION_MOUSE_SHAPE:
            let shape = action.action.mouse_shape
            guard let view = targetView else { return true }
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    view.handleMouseShape(shape)
                }
            }
            return true

        case GHOSTTY_ACTION_RELOAD_CONFIG:
            let reload = action.action.reload_config
            let surfacePtr = (target.tag == GHOSTTY_TARGET_SURFACE)
                ? UncheckedSendablePointer(rawValue: target.target.surface)
                : UncheckedSendablePointer(rawValue: nil)
            if Thread.isMainThread {
                MainActor.assumeIsolated {
                    GhosttyAppRuntime.shared.reloadConfig(soft: reload.soft, surface: surfacePtr.rawValue)
                }
            } else {
                DispatchQueue.main.async {
                    MainActor.assumeIsolated {
                        GhosttyAppRuntime.shared.reloadConfig(soft: reload.soft, surface: surfacePtr.rawValue)
                    }
                }
            }
            return true

        case GHOSTTY_ACTION_NEW_TAB:
            guard let view = targetView else { return false }
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    view.paneActions?.onNewTab()
                }
            }
            return true

        case GHOSTTY_ACTION_NEW_SPLIT:
            guard let view = targetView else { return false }
            let direction = action.action.new_split
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    switch direction {
                    case GHOSTTY_SPLIT_DIRECTION_DOWN, GHOSTTY_SPLIT_DIRECTION_UP:
                        view.paneActions?.onSplitDown()
                    default:
                        view.paneActions?.onSplitRight()
                    }
                }
            }
            return true

        default:
            return false
        }
    }

    private nonisolated static func handleReadClipboard(
        _ userdata: UnsafeMutableRawPointer?,
        location: ghostty_clipboard_e,
        state: UnsafeMutableRawPointer?,
        mimes: UnsafePointer<UnsafePointer<CChar>?>?,
        mimesLen: Int,
        list: Bool
    ) -> ghostty_clipboard_read_result_e {
        guard location == GHOSTTY_CLIPBOARD_STANDARD,
              let view = surfaceView(from: userdata)
        else {
            return GHOSTTY_CLIPBOARD_READ_UNSUPPORTED
        }

        // Read on main thread synchronously if already on main, otherwise unavailable.
        let perform: () -> ghostty_clipboard_read_result_e = {
            MainActor.assumeIsolated {
                guard let surface = view.surface else {
                    return GHOSTTY_CLIPBOARD_READ_UNSUPPORTED
                }
                let text = NSPasteboard.general.string(forType: .string)
                let hasText = (text != nil)
                // For listing-only requests (`list == true` with no requested MIME types),
                // advertise `text/plain` in `available` without sending `contents`.
                if list, mimesLen == 0 {
                    if hasText {
                        "text/plain".withCString { mimePtr in
                            let mimeConst: UnsafePointer<CChar>? = mimePtr
                            withUnsafePointer(to: mimeConst) { availPtr in
                                var complete = ghostty_clipboard_complete_s(
                                    contents: nil,
                                    contents_len: 0,
                                    available: availPtr,
                                    available_len: 1,
                                    confirmed: false,
                                    remember: false
                                )
                                ghostty_surface_complete_clipboard_request(surface, &complete, state)
                            }
                        }
                    } else {
                        var complete = ghostty_clipboard_complete_s(
                            contents: nil,
                            contents_len: 0,
                            available: nil,
                            available_len: 0,
                            confirmed: false,
                            remember: false
                        )
                        ghostty_surface_complete_clipboard_request(surface, &complete, state)
                    }
                    return GHOSTTY_CLIPBOARD_READ_STARTED
                }

                var wantsText = (mimesLen == 0)
                if let mimes, mimesLen > 0 {
                    for i in 0..<mimesLen {
                        if let ptr = mimes[i], String(cString: ptr).hasPrefix("text/plain") {
                            wantsText = true
                            break
                        }
                    }
                }
                guard wantsText, let text else {
                    if list {
                        var complete = ghostty_clipboard_complete_s(
                            contents: nil,
                            contents_len: 0,
                            available: nil,
                            available_len: 0,
                            confirmed: false,
                            remember: false
                        )
                        ghostty_surface_complete_clipboard_request(surface, &complete, state)
                        return GHOSTTY_CLIPBOARD_READ_STARTED
                    }
                    return GHOSTTY_CLIPBOARD_READ_UNAVAILABLE
                }

                let utf8 = Array(text.utf8)
                "text/plain".withCString { mimePtr in
                    utf8.withUnsafeBufferPointer { buf in
                        let dataPtr = buf.baseAddress.map {
                            UnsafeRawPointer($0).assumingMemoryBound(to: CChar.self)
                        }
                        let content = ghostty_clipboard_content_s(
                            mime: mimePtr,
                            data: dataPtr,
                            len: buf.count
                        )
                        let mimeConst: UnsafePointer<CChar>? = mimePtr
                        withUnsafePointer(to: content) { contentPtr in
                            withUnsafePointer(to: mimeConst) { availPtr in
                                var complete = ghostty_clipboard_complete_s(
                                    contents: contentPtr,
                                    contents_len: 1,
                                    available: list ? availPtr : nil,
                                    available_len: list ? 1 : 0,
                                    confirmed: false,
                                    remember: false
                                )
                                ghostty_surface_complete_clipboard_request(surface, &complete, state)
                            }
                        }
                    }
                }
                return GHOSTTY_CLIPBOARD_READ_STARTED
            }
        }

        if Thread.isMainThread {
            return perform()
        }
        return DispatchQueue.main.sync(execute: perform)
    }

    private nonisolated static func handleConfirmReadClipboard(
        _ userdata: UnsafeMutableRawPointer?,
        confirm: UnsafePointer<ghostty_clipboard_confirm_s>?,
        state: UnsafeMutableRawPointer?,
        request: ghostty_clipboard_request_e
    ) {
        guard let view = surfaceView(from: userdata) else { return }

        // Copy borrowed contents before returning if we approve a user-initiated paste.
        var copiedText: [UInt8]?
        if request == GHOSTTY_CLIPBOARD_REQUEST_PASTE,
           let confirm,
           let contents = confirm.pointee.contents
        {
            for i in 0..<confirm.pointee.contents_len {
                let item = contents[i]
                if let mime = item.mime, String(cString: mime).hasPrefix("text/plain"),
                   let data = item.data, item.len > 0
                {
                    let raw = UnsafeRawBufferPointer(start: data, count: item.len)
                    copiedText = Array(raw)
                    break
                }
            }
        }

        let sendableState = UncheckedSendablePointer(rawValue: state)

        // If this confirmation came synchronously on the main thread from a programmatic paste
        // (e.g. Send to Terminal), reject it immediately rather than auto-approving unsafe
        // multiline or control-delimited pastes.
        if Thread.isMainThread, MainActor.assumeIsolated({ view.isProgrammaticPaste }) {
            MainActor.assumeIsolated {
                view.programmaticPasteRejected = true
                if let surface = view.surface {
                    ghostty_surface_deny_clipboard_request(surface, sendableState.rawValue)
                }
            }
            return
        }

        // Only interactive user paste requests can prompt for confirmation; deny unsolicited
        // OSC 52 / Kitty clipboard reads from terminal programs.
        guard request == GHOSTTY_CLIPBOARD_REQUEST_PASTE, let bytes = copiedText else {
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    if let surface = view.surface {
                        ghostty_surface_deny_clipboard_request(surface, sendableState.rawValue)
                    }
                }
            }
            return
        }

        let previewString = String(decoding: bytes, as: UTF8.self)
        DispatchQueue.main.async {
            MainActor.assumeIsolated {
                guard !view.isClosing, view.surface != nil else { return }
                let alert = NSAlert()
                alert.alertStyle = .warning
                alert.messageText = "Unsafe Paste"
                alert.informativeText = "This text contains newlines or escape sequences while bracketed paste mode is disabled, which may execute commands in your shell.\n\n\(previewString.prefix(240))"
                alert.addButton(withTitle: "Paste Anyway")
                alert.addButton(withTitle: "Cancel")
                let response = alert.runModal()
                // `runModal()` pumps the run loop; revalidate that the surface wasn't closed/freed
                // while the dialog was open before touching `state` or `surface`.
                guard !view.isClosing, let currentSurface = view.surface else { return }
                guard response == .alertFirstButtonReturn else {
                    ghostty_surface_deny_clipboard_request(currentSurface, sendableState.rawValue)
                    return
                }
                "text/plain".withCString { mimePtr in
                    bytes.withUnsafeBufferPointer { buf in
                        let dataPtr = buf.baseAddress.map {
                            UnsafeRawPointer($0).assumingMemoryBound(to: CChar.self)
                        }
                        let content = ghostty_clipboard_content_s(
                            mime: mimePtr,
                            data: dataPtr,
                            len: buf.count
                        )
                        withUnsafePointer(to: content) { contentPtr in
                            var complete = ghostty_clipboard_complete_s(
                                contents: contentPtr,
                                contents_len: 1,
                                available: nil,
                                available_len: 0,
                                confirmed: true,
                                remember: false
                            )
                            ghostty_surface_complete_clipboard_request(currentSurface, &complete, sendableState.rawValue)
                        }
                    }
                }
            }
        }
    }

    private nonisolated static func handleWriteClipboard(
        _: UnsafeMutableRawPointer?,
        location: ghostty_clipboard_e,
        content: UnsafePointer<ghostty_clipboard_content_s>?,
        len: Int,
        confirm _: Bool
    ) {
        guard location == GHOSTTY_CLIPBOARD_STANDARD, let content, len > 0 else { return }
        var textToCopy: String?
        for i in 0..<len {
            let item = content[i]
            if let mime = item.mime,
               String(cString: mime).hasPrefix("text/plain"),
               let data = item.data
            {
                let bytes = UnsafeRawBufferPointer(start: data, count: item.len)
                textToCopy = String(decoding: bytes, as: UTF8.self)
                break
            }
        }
        guard let textToCopy else { return }
        DispatchQueue.main.async {
            let pb = NSPasteboard.general
            pb.clearContents()
            pb.setString(textToCopy, forType: .string)
        }
    }
}

/// Native Metal-rendered Ghostty `NSView` owned by a `PTYSession` so it survives workspace,
/// tab, and split-pane re-parenting without restarting the shell or agent inside.
@MainActor
final class GhosttyMetalSurfaceView: NSView, @preconcurrency NSTextInputClient {
    private(set) var surface: ghostty_surface_t?
    weak var session: PTYSession?
    var paneActions: TerminalPaneActions?
    var onFocusOrInput: (() -> Void)?

    private var markedText = NSMutableAttributedString()
    private var keyTextAccumulator: [String]?
    private var isFocused = false
    private var pendingFocusToken: UUID?
    private var pendingFocusClaim: ((UUID) -> Bool)?
    private var activeCursor: NSCursor = .iBeam
    private var cachedShellPID: pid_t = -1
    private let closingLock = NSLock()
    private nonisolated(unsafe) var _isClosing = false
    nonisolated var isClosing: Bool {
        closingLock.lock()
        defer { closingLock.unlock() }
        return _isClosing
    }
    var isProgrammaticPaste = false
    var programmaticPasteRejected = false
    private let createdAt = Date()
    private var pendingStartupPastes: [(text: String, pressEnter: Bool)] = []
    private var startupFlushTask: Task<Void, Never>?
    private var dropHighlightOverlay: TerminalDropHighlightOverlay?

    override var acceptsFirstResponder: Bool { true }

    init(
        session: PTYSession,
        worktreePath: String,
        workspaceEnv: [EnvVar],
        initialCommand: String?
    ) {
        self.session = session
        // Non-zero initial frame so libghostty's Metal renderer initializes cleanly before
        // SwiftUI lays out the container. Do NOT set `wantsLayer = true` before
        // `ghostty_surface_new`: libghostty attaches its own IOSurfaceLayer/CAMetalLayer.
        super.init(frame: NSRect(x: 0, y: 0, width: 800, height: 600))
        createSurface(
            worktreePath: worktreePath,
            workspaceEnv: workspaceEnv,
            initialCommand: initialCommand
        )
        registerForDraggedTypes(TerminalDropHandler.supportedPasteboardTypes)
        NotificationCenter.default.addObserver(
            self,
            selector: #selector(windowDidChangeScreen(_:)),
            name: NSWindow.didChangeScreenNotification,
            object: nil
        )
        updateTrackingAreas()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not supported")
    }

    deinit {
        NotificationCenter.default.removeObserver(self)
        if let surface {
            ghostty_surface_free(surface)
        }
    }

    private func createSurface(
        worktreePath: String,
        workspaceEnv: [EnvVar],
        initialCommand: String?
    ) {
        // Fail closed if the workspace directory vanished or is inaccessible so Ghostty
        // never falls back to launching a command in the app's inherited directory.
        var isDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: worktreePath, isDirectory: &isDir),
              isDir.boolValue,
              access(worktreePath, R_OK | X_OK) == 0
        else { return }

        GhosttyAppRuntime.shared.ensureInitialized()
        guard let app = GhosttyAppRuntime.shared.app else { return }

        // Build env vars: include workspace vars + explicitly scrub forbidden GitHub tokens
        // with empty overrides so libghostty's env_override replaces any inherited values.
        var envPairs: [(String, String)] = []
        for forbidden in PTYSession.forbiddenInheritedEnvKeys {
            envPairs.append((forbidden, ""))
        }
        envPairs.append(("TERM_PROGRAM", "GitCraft"))
        envPairs.append(("COLORTERM", "truecolor"))
        for item in workspaceEnv {
            envPairs.append((item.name, item.value))
        }

        let trimmedCmd = initialCommand?.trimmingCharacters(in: .whitespacesAndNewlines)
        let shellCommand: String?
        if let trimmedCmd, !trimmedCmd.isEmpty {
            // Ghostty wraps `command` with `exec -l <command>`, which alters compound commands
            // and builtins (`&&`, `cd`, etc.). Wrap in `<shell> -l -c <cmd>` to match PTYSession.
            let shell = ProcessInfo.processInfo.environment["SHELL"].flatMap { $0.isEmpty ? nil : $0 } ?? "/bin/zsh"
            let escapedShell = "'" + shell.replacingOccurrences(of: "'", with: "'\\''") + "'"
            let escapedCmd = "'" + trimmedCmd.replacingOccurrences(of: "'", with: "'\\''") + "'"
            shellCommand = "\(escapedShell) -l -c \(escapedCmd)"
        } else {
            shellCommand = nil
        }

        let cEnvStrings: [(UnsafeMutablePointer<CChar>?, UnsafeMutablePointer<CChar>?)] = envPairs.map {
            (strdup($0.0), strdup($0.1))
        }
        var cEnvVars: [ghostty_env_var_s] = cEnvStrings.compactMap { pair in
            guard let k = pair.0, let v = pair.1 else { return nil }
            return ghostty_env_var_s(key: k, value: v)
        }
        let cWorkdir = strdup(worktreePath)
        let cCommand = shellCommand.flatMap { strdup($0) }
        defer {
            free(cWorkdir)
            free(cCommand)
            for pair in cEnvStrings {
                free(pair.0)
                free(pair.1)
            }
        }

        var cfg = ghostty_surface_config_new()
        cfg.platform_tag = GHOSTTY_PLATFORM_MACOS
        cfg.platform = ghostty_platform_u(
            macos: ghostty_platform_macos_s(nsview: Unmanaged.passUnretained(self).toOpaque())
        )
        cfg.userdata = Unmanaged.passUnretained(self).toOpaque()
        cfg.scale_factor = Double(window?.backingScaleFactor ?? NSScreen.main?.backingScaleFactor ?? 2.0)
        cfg.working_directory = UnsafePointer(cWorkdir)
        cfg.command = UnsafePointer(cCommand)
        cfg.wait_after_command = false
        cfg.context = GHOSTTY_SURFACE_CONTEXT_SPLIT

        let created: ghostty_surface_t? = cEnvVars.withUnsafeMutableBufferPointer { buf in
            cfg.env_vars = buf.baseAddress
            cfg.env_var_count = buf.count
            return ghostty_surface_new(app, &cfg)
        }
        self.surface = created
        if let created {
            // Ghostty defaults new surfaces to focused; start unfocused until responder takes focus.
            ghostty_surface_set_focus(created, false)
        }
    }

    // MARK: - Lifecycle & Teardown

    /// Stable shell/session leader PID for this surface's PTY (never shifts with foreground jobs),
    /// resolved via `tcgetsid` on the surface's TTY device.
    var shellPID: pid_t {
        if cachedShellPID > 0 && kill(cachedShellPID, 0) == 0 {
            return cachedShellPID
        }
        guard let surface else { return -1 }
        let tty = ghostty_surface_tty_name(surface)
        defer { ghostty_string_free(tty) }
        if let ptr = tty.ptr, tty.len > 0 {
            let ttyPath = String(
                bytes: UnsafeBufferPointer(
                    start: UnsafeRawPointer(ptr).assumingMemoryBound(to: UInt8.self),
                    count: Int(tty.len)
                ),
                encoding: .utf8
            )
            if let ttyPath {
                let fd = Darwin.open(ttyPath, O_RDONLY | O_NOCTTY | O_NONBLOCK)
                if fd >= 0 {
                    let sid = Darwin.tcgetsid(fd)
                    Darwin.close(fd)
                    if sid > 0 {
                        cachedShellPID = sid
                        return sid
                    }
                }
            }
        }
        let fg = pid_t(ghostty_surface_foreground_pid(surface))
        if fg > 0 {
            let sid = getsid(fg)
            if sid > 0 {
                cachedShellPID = sid
                return sid
            }
        }
        return fg
    }

    var foregroundPID: pid_t {
        guard let surface else { return -1 }
        return pid_t(ghostty_surface_foreground_pid(surface))
    }

    private func beginClosing() -> Bool {
        closingLock.lock()
        defer { closingLock.unlock() }
        if _isClosing { return false }
        _isClosing = true
        return true
    }

    func terminate(synchronous: Bool = false) {
        guard beginClosing(), let surface else { return }
        let leaderPID = shellPID
        let fgPID = foregroundPID
        var jobPGIDs = leaderPID > 0 ? PTYSession.collectJobProcessGroups(forShellPID: leaderPID) : []
        if fgPID > 0 {
            let fgPGID = getpgid(fgPID)
            if fgPGID > 0 && !jobPGIDs.contains(fgPGID) {
                jobPGIDs.append(fgPGID)
            }
        }

        paneActions = nil
        onFocusOrInput = nil
        cancelPendingFocus()
        session = nil
        startupFlushTask?.cancel()
        startupFlushTask = nil
        pendingStartupPastes.removeAll()
        removeFromSuperview()
        self.surface = nil
        cachedShellPID = -1
        let sendableSurface = UncheckedSendablePointer(rawValue: surface)
        let timeoutMs = synchronous ? 300 : 500
        let rootPID = leaderPID > 0 ? leaderPID : fgPID

        if synchronous {
            if rootPID > 0 {
                PTYSession.terminateShellAndJobs(shellPID: rootPID, jobPGIDs: jobPGIDs, timeoutMs: timeoutMs)
            }
            if let ptr = sendableSurface.rawValue {
                ghostty_surface_free(ptr)
            }
        } else {
            // Register with GhosttyAppRuntime so `shutdown()` drains this teardown before freeing
            // `ghostty_app_t`, and retain `self` until `ghostty_surface_free` completes.
            let bgGroup = DispatchGroup()
            bgGroup.enter()
            let key = GhosttyAppRuntime.shared.registerPendingTeardown(
                surface,
                view: self,
                group: bgGroup,
                rootPID: rootPID,
                jobPGIDs: jobPGIDs
            )
            DispatchQueue.global(qos: .utility).async {
                if rootPID > 0 {
                    PTYSession.terminateShellAndJobs(shellPID: rootPID, jobPGIDs: jobPGIDs, timeoutMs: timeoutMs)
                }
                bgGroup.leave()
                DispatchQueue.main.async {
                    GhosttyAppRuntime.shared.finishPendingTeardown(key)
                }
            }
        }
    }

    func setColorScheme(_ scheme: ColorScheme) {
        GhosttyAppRuntime.shared.setColorScheme(scheme)
        guard let surface else { return }
        let mapped: ghostty_color_scheme_e = (scheme == .light)
            ? GHOSTTY_COLOR_SCHEME_LIGHT
            : GHOSTTY_COLOR_SCHEME_DARK
        ghostty_surface_set_color_scheme(surface, mapped)
    }

    @discardableResult
    func pasteText(_ text: String, pressEnter: Bool = false) -> Bool {
        guard !isClosing, let surface, !ghostty_surface_process_exited(surface) else { return false }
        if attemptProgrammaticPaste(text, pressEnter: pressEnter, on: surface) {
            return true
        }
        // If the shell is still starting up (within 1.5s of surface creation), queue multiline
        // pastes so they land as soon as the shell negotiates CSI ?2004h, matching PTYSession.
        let isMultiline = text.contains("\n") || text.contains("\r")
        if isMultiline, !pressEnter, Date().timeIntervalSince(createdAt) < 1.5 {
            pendingStartupPastes.append((text: text, pressEnter: pressEnter))
            scheduleStartupPasteFlush()
            return true
        }
        return false
    }

    private func attemptProgrammaticPaste(
        _ text: String,
        pressEnter: Bool,
        on surface: ghostty_surface_t
    ) -> Bool {
        isProgrammaticPaste = true
        programmaticPasteRejected = false
        defer { isProgrammaticPaste = false }

        text.withCString { cStr in
            ghostty_surface_paste_text(surface, cStr, UInt(strlen(cStr)))
        }
        if programmaticPasteRejected {
            return false
        }
        if pressEnter {
            "\r".withCString { cStr in
                ghostty_surface_text(surface, cStr, 1)
            }
        }
        return true
    }

    private func scheduleStartupPasteFlush() {
        guard startupFlushTask == nil else { return }
        startupFlushTask = Task { @MainActor [weak self] in
            var attempt = 0
            while true {
                let delayMs = attempt < 10 ? 200 : 500
                try? await Task.sleep(for: .milliseconds(delayMs))
                attempt += 1
                guard let self, !Task.isCancelled, !self.isClosing,
                      let surface = self.surface,
                      !ghostty_surface_process_exited(surface)
                else { break }
                while let next = self.pendingStartupPastes.first {
                    if self.attemptProgrammaticPaste(next.text, pressEnter: next.pressEnter, on: surface) {
                        self.pendingStartupPastes.removeFirst()
                    } else {
                        break
                    }
                }
                if self.pendingStartupPastes.isEmpty { break }
            }
            self?.pendingStartupPastes.removeAll()
            self?.startupFlushTask = nil
        }
    }

    func sendText(_ text: String) {
        guard let surface, !ghostty_surface_process_exited(surface) else { return }
        text.withCString { cStr in
            ghostty_surface_text(surface, cStr, UInt(strlen(cStr)))
        }
    }

    func copySelection() {
        performBindingAction("copy_to_clipboard")
    }

    func pasteFromClipboard() {
        performBindingAction("paste_from_clipboard")
    }

    func clearScreen() {
        performBindingAction("clear_screen")
    }

    @discardableResult
    private func performBindingAction(_ action: String) -> Bool {
        guard let surface else { return false }
        return action.withCString { cStr in
            ghostty_surface_binding_action(surface, cStr, UInt(strlen(cStr)))
        }
    }

    // MARK: - Callbacks from GhosttyAppRuntime

    func emitOSCEvent(_ event: TerminalOSCEvent) {
        session?.receiveExternalOSCEvent(event)
    }

    func handleTitleChange(_ newTitle: String) {
        session?.title = newTitle
    }

    func handleChildExited() {
        session?.markExternalExited()
    }

    func handleSurfaceClosed(processAlive _: Bool) {
        if let actions = paneActions, actions.canClosePane {
            actions.onClosePane()
        } else {
            session?.terminate()
        }
    }

    func handleMouseShape(_ shape: ghostty_action_mouse_shape_e) {
        switch shape {
        case GHOSTTY_MOUSE_SHAPE_POINTER:
            activeCursor = .pointingHand
        case GHOSTTY_MOUSE_SHAPE_DEFAULT:
            activeCursor = .arrow
        case GHOSTTY_MOUSE_SHAPE_TEXT:
            activeCursor = .iBeam
        case GHOSTTY_MOUSE_SHAPE_CROSSHAIR:
            activeCursor = .crosshair
        case GHOSTTY_MOUSE_SHAPE_GRAB:
            activeCursor = .openHand
        case GHOSTTY_MOUSE_SHAPE_GRABBING:
            activeCursor = .closedHand
        default:
            activeCursor = .iBeam
        }
        window?.invalidateCursorRects(for: self)
    }

    // MARK: - Layout, Scale, Display ID

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if let surface {
            ghostty_surface_set_occlusion(surface, window != nil)
        }
        syncDisplayAndBackingProperties()
        if window == nil {
            cancelPendingFocus()
        } else if pendingFocusToken != nil {
            DispatchQueue.main.async { [weak self] in
                self?.applyPendingFocusIfAttached()
            }
        }
    }

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        syncSurfaceSize()
    }

    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        syncDisplayAndBackingProperties()
    }

    @objc private func windowDidChangeScreen(_ notification: Notification) {
        guard let window, let obj = notification.object as? NSWindow, window === obj else { return }
        syncDisplayAndBackingProperties()
    }

    private func syncDisplayAndBackingProperties() {
        guard let surface else { return }
        if let window {
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            layer?.contentsScale = window.backingScaleFactor
            CATransaction.commit()

            if let screen = window.screen,
               let screenNumber = screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber
            {
                ghostty_surface_set_display_id(surface, screenNumber.uint32Value)
            }
        }
        if bounds.width > 0, bounds.height > 0 {
            let backing = convertToBacking(bounds)
            let xScale = Double(backing.width / bounds.width)
            let yScale = Double(backing.height / bounds.height)
            if xScale.isFinite, yScale.isFinite, xScale > 0, yScale > 0 {
                ghostty_surface_set_content_scale(surface, xScale, yScale)
            }
            ghostty_surface_set_size(surface, UInt32(max(1, backing.width)), UInt32(max(1, backing.height)))
            ghostty_surface_refresh(surface)
        }
    }

    private func syncSurfaceSize() {
        guard let surface, bounds.width > 0, bounds.height > 0 else { return }
        let backing = convertToBacking(bounds)
        let widthPx = UInt32(max(1, backing.width))
        let heightPx = UInt32(max(1, backing.height))
        ghostty_surface_set_size(surface, widthPx, heightPx)
    }

    override func resetCursorRects() {
        addCursorRect(bounds, cursor: activeCursor)
    }

    override func updateTrackingAreas() {
        trackingAreas.forEach { removeTrackingArea($0) }
        addTrackingArea(
            NSTrackingArea(
                rect: bounds,
                options: [.mouseEnteredAndExited, .mouseMoved, .inVisibleRect, .activeAlways],
                owner: self,
                userInfo: nil
            )
        )
    }

    // MARK: - Focus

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

    private func applyPendingFocusIfAttached() {
        guard let token = pendingFocusToken, let window, !isHiddenOrHasHiddenAncestor else { return }
        let claim = pendingFocusClaim
        pendingFocusToken = nil
        pendingFocusClaim = nil
        guard claim?(token) == true else { return }
        if window.firstResponder !== self {
            _ = window.makeFirstResponder(self)
        } else {
            setFocus(true)
        }
    }

    override func becomeFirstResponder() -> Bool {
        let ok = super.becomeFirstResponder()
        if ok {
            setFocus(true)
            onFocusOrInput?()
        }
        return ok
    }

    override func resignFirstResponder() -> Bool {
        let ok = super.resignFirstResponder()
        if ok {
            setFocus(false)
        }
        return ok
    }

    private func setFocus(_ focused: Bool) {
        guard isFocused != focused else { return }
        isFocused = focused
        if let surface {
            ghostty_surface_set_focus(surface, focused)
        }
    }

    // MARK: - Keyboard & IME

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        guard window?.firstResponder === self else { return false }
        let flags = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
        if flags == .command {
            switch event.charactersIgnoringModifiers?.lowercased() {
            case "c":
                if let surface, ghostty_surface_has_selection(surface) {
                    copySelection()
                    return true
                }
            case "v":
                pasteFromClipboard()
                return true
            case "k":
                clearScreen()
                return true
            default:
                break
            }
        }
        return super.performKeyEquivalent(with: event)
    }

    override func keyDown(with event: NSEvent) {
        onFocusOrInput?()
        guard let surface else {
            interpretKeyEvents([event])
            return
        }

        let translationModsGhostty = Self.eventModifierFlags(
            from: ghostty_surface_key_translation_mods(surface, Self.ghosttyMods(event.modifierFlags))
        )
        var translationMods = event.modifierFlags
        for flag in [NSEvent.ModifierFlags.shift, .control, .option, .command] {
            if translationModsGhostty.contains(flag) {
                translationMods.insert(flag)
            } else {
                translationMods.remove(flag)
            }
        }

        let translationEvent: NSEvent
        if translationMods == event.modifierFlags {
            translationEvent = event
        } else {
            translationEvent = NSEvent.keyEvent(
                with: event.type,
                location: event.locationInWindow,
                modifierFlags: translationMods,
                timestamp: event.timestamp,
                windowNumber: event.windowNumber,
                context: nil,
                characters: event.characters(byApplyingModifiers: translationMods) ?? "",
                charactersIgnoringModifiers: event.charactersIgnoringModifiers ?? "",
                isARepeat: event.isARepeat,
                keyCode: event.keyCode
            ) ?? event
        }

        let action = event.isARepeat ? GHOSTTY_ACTION_REPEAT : GHOSTTY_ACTION_PRESS
        let markedBefore = markedText.length > 0

        keyTextAccumulator = []
        defer { keyTextAccumulator = nil }

        interpretKeyEvents([translationEvent])
        syncPreedit(clearIfNeeded: markedBefore)

        let composing = markedText.length > 0 || markedBefore
        if let texts = keyTextAccumulator, !texts.isEmpty {
            for text in texts {
                sendKeyAction(
                    action,
                    event: event,
                    translationMods: translationEvent.modifierFlags,
                    text: text,
                    composing: false
                )
            }
        } else {
            sendKeyAction(
                action,
                event: event,
                translationMods: translationEvent.modifierFlags,
                text: Self.ghosttyCharacters(from: translationEvent),
                composing: composing
            )
        }
    }

    override func keyUp(with event: NSEvent) {
        sendKeyAction(GHOSTTY_ACTION_RELEASE, event: event, translationMods: event.modifierFlags, text: nil, composing: false)
    }

    override func flagsChanged(with event: NSEvent) {
        let mod: UInt32
        switch event.keyCode {
        case 0x39: mod = GHOSTTY_MODS_CAPS.rawValue
        case 0x38, 0x3C: mod = GHOSTTY_MODS_SHIFT.rawValue
        case 0x3B, 0x3E: mod = GHOSTTY_MODS_CTRL.rawValue
        case 0x3A, 0x3D: mod = GHOSTTY_MODS_ALT.rawValue
        case 0x37, 0x36: mod = GHOSTTY_MODS_SUPER.rawValue
        default: return
        }
        let mods = Self.ghosttyMods(event.modifierFlags)
        let action: ghostty_input_action_e = (mods.rawValue & mod != 0)
            ? GHOSTTY_ACTION_PRESS
            : GHOSTTY_ACTION_RELEASE
        sendKeyAction(action, event: event, translationMods: event.modifierFlags, text: nil, composing: false)
    }

    private func sendKeyAction(
        _ action: ghostty_input_action_e,
        event: NSEvent,
        translationMods: NSEvent.ModifierFlags,
        text: String?,
        composing: Bool
    ) {
        guard let surface else { return }
        var keyEv = ghostty_input_key_s()
        keyEv.action = action
        keyEv.keycode = UInt32(event.keyCode)
        keyEv.mods = Self.ghosttyMods(event.modifierFlags)
        keyEv.consumed_mods = Self.ghosttyMods(translationMods.subtracting([.control, .command]))
        keyEv.composing = composing
        keyEv.unshifted_codepoint = 0
        if event.type == .keyDown || event.type == .keyUp,
           let chars = event.characters(byApplyingModifiers: []),
           let scalar = chars.unicodeScalars.first
        {
            keyEv.unshifted_codepoint = scalar.value
        }

        if let text, !text.isEmpty, let first = text.utf8.first, first >= 0x20 {
            text.withCString { cStr in
                keyEv.text = cStr
                _ = ghostty_surface_key(surface, keyEv)
            }
        } else {
            keyEv.text = nil
            _ = ghostty_surface_key(surface, keyEv)
        }
    }

    private func syncPreedit(clearIfNeeded: Bool) {
        guard let surface else { return }
        if markedText.length > 0 {
            let str = markedText.string
            str.withCString { cStr in
                ghostty_surface_preedit(surface, cStr, UInt(strlen(cStr)))
            }
        } else if clearIfNeeded {
            ghostty_surface_preedit(surface, nil, 0)
        }
    }

    // MARK: - NSTextInputClient

    func insertText(_ string: Any, replacementRange _: NSRange) {
        let chars: String
        if let attr = string as? NSAttributedString {
            chars = attr.string
        } else if let str = string as? String {
            chars = str
        } else {
            return
        }
        unmarkText()
        if keyTextAccumulator != nil {
            keyTextAccumulator?.append(chars)
        } else {
            sendText(chars)
        }
    }

    func setMarkedText(_ string: Any, selectedRange _: NSRange, replacementRange _: NSRange) {
        if let attr = string as? NSAttributedString {
            markedText = NSMutableAttributedString(attributedString: attr)
        } else if let str = string as? String {
            markedText = NSMutableAttributedString(string: str)
        }
        if keyTextAccumulator == nil {
            syncPreedit(clearIfNeeded: true)
        }
    }

    func unmarkText() {
        if markedText.length > 0 {
            markedText.mutableString.setString("")
            syncPreedit(clearIfNeeded: true)
        }
    }

    func selectedRange() -> NSRange { NSRange(location: NSNotFound, length: 0) }
    func markedRange() -> NSRange {
        markedText.length > 0 ? NSRange(location: 0, length: markedText.length) : NSRange(location: NSNotFound, length: 0)
    }
    func hasMarkedText() -> Bool { markedText.length > 0 }
    func attributedSubstring(forProposedRange _: NSRange, actualRange _: NSRangePointer?) -> NSAttributedString? { nil }
    func validAttributesForMarkedText() -> [NSAttributedString.Key] { [] }
    func characterIndex(for _: NSPoint) -> Int { 0 }

    func firstRect(forCharacterRange _: NSRange, actualRange _: NSRangePointer?) -> NSRect {
        guard let surface, let window else { return .zero }
        var x: Double = 0
        var y: Double = 0
        var w: Double = 0
        var h: Double = 0
        ghostty_surface_ime_point(surface, &x, &y, &w, &h)
        let viewRect = NSRect(x: x, y: bounds.height - y, width: max(1, w), height: max(1, h))
        let winRect = convert(viewRect, to: nil)
        return window.convertToScreen(winRect)
    }

    override func doCommand(by _: Selector) {}

    // MARK: - Accessibility

    override func isAccessibilityElement() -> Bool { true }

    override func accessibilityRole() -> NSAccessibility.Role? { .textArea }

    override func accessibilityLabel() -> String? {
        session?.title ?? "Terminal"
    }

    override func accessibilityValue() -> Any? {
        guard let surface else { return "" }
        var text = ghostty_text_s()
        let sel = ghostty_selection_s(
            top_left: ghostty_point_s(
                tag: GHOSTTY_POINT_SCREEN,
                coord: GHOSTTY_POINT_COORD_TOP_LEFT,
                x: 0,
                y: 0
            ),
            bottom_right: ghostty_point_s(
                tag: GHOSTTY_POINT_SCREEN,
                coord: GHOSTTY_POINT_COORD_BOTTOM_RIGHT,
                x: 0,
                y: 0
            ),
            rectangle: false
        )
        guard ghostty_surface_read_text(surface, sel, &text) else { return "" }
        defer { ghostty_surface_free_text(surface, &text) }
        guard let ptr = text.text else { return "" }
        return String(cString: ptr)
    }

    override func accessibilitySelectedText() -> String? {
        guard let surface, ghostty_surface_has_selection(surface) else { return nil }
        var text = ghostty_text_s()
        guard ghostty_surface_read_selection(surface, &text) else { return nil }
        defer { ghostty_surface_free_text(surface, &text) }
        guard let ptr = text.text else { return nil }
        return String(cString: ptr)
    }

    // MARK: - Mouse & Scroll

    private func surfacePoint(for event: NSEvent) -> NSPoint {
        let pt = convert(event.locationInWindow, from: nil)
        return NSPoint(x: pt.x, y: bounds.height - pt.y)
    }

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        onFocusOrInput?()
        guard let surface else { return }
        let pt = surfacePoint(for: event)
        let mods = Self.ghosttyMods(event.modifierFlags)
        ghostty_surface_mouse_pos(surface, pt.x, pt.y, mods)
        _ = ghostty_surface_mouse_button(surface, GHOSTTY_MOUSE_PRESS, GHOSTTY_MOUSE_LEFT, mods)
    }

    override func mouseUp(with event: NSEvent) {
        guard let surface else { return }
        let mods = Self.ghosttyMods(event.modifierFlags)
        _ = ghostty_surface_mouse_button(surface, GHOSTTY_MOUSE_RELEASE, GHOSTTY_MOUSE_LEFT, mods)
    }

    override func mouseDragged(with event: NSEvent) {
        guard let surface else { return }
        let pt = surfacePoint(for: event)
        ghostty_surface_mouse_pos(surface, pt.x, pt.y, Self.ghosttyMods(event.modifierFlags))
    }

    override func mouseMoved(with event: NSEvent) {
        guard let surface else { return }
        let pt = surfacePoint(for: event)
        ghostty_surface_mouse_pos(surface, pt.x, pt.y, Self.ghosttyMods(event.modifierFlags))
    }

    override func otherMouseDown(with event: NSEvent) {
        guard let surface else { return }
        let mods = Self.ghosttyMods(event.modifierFlags)
        _ = ghostty_surface_mouse_button(surface, GHOSTTY_MOUSE_PRESS, GHOSTTY_MOUSE_MIDDLE, mods)
    }

    override func otherMouseUp(with event: NSEvent) {
        guard let surface else { return }
        let mods = Self.ghosttyMods(event.modifierFlags)
        _ = ghostty_surface_mouse_button(surface, GHOSTTY_MOUSE_RELEASE, GHOSTTY_MOUSE_MIDDLE, mods)
    }

    override func scrollWheel(with event: NSEvent) {
        guard let surface else { return }
        var x = event.scrollingDeltaX
        var y = event.scrollingDeltaY
        let precision = event.hasPreciseScrollingDeltas
        if precision {
            x *= 2
            y *= 2
        }
        var scrollMods: Int32 = precision ? 1 : 0
        let momentum: Int32
        switch event.momentumPhase {
        case .began: momentum = 1
        case .stationary: momentum = 2
        case .changed: momentum = 3
        case .ended: momentum = 4
        case .cancelled: momentum = 5
        case .mayBegin: momentum = 6
        default: momentum = 0
        }
        scrollMods |= (momentum << 1)
        ghostty_surface_mouse_scroll(surface, x, y, scrollMods)
    }

    // MARK: - Drag & Drop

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

        window?.makeFirstResponder(self)
        onFocusOrInput?()
        return pasteText(text, pressEnter: false)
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

    // MARK: - Context Menu

    override func menu(for _: NSEvent) -> NSMenu? {
        window?.makeFirstResponder(self)
        onFocusOrInput?()

        let menu = NSMenu()
        menu.autoenablesItems = false

        let copyItem = NSMenuItem(title: "Copy", action: #selector(menuCopy), keyEquivalent: "")
        copyItem.target = self
        copyItem.isEnabled = surface.map { ghostty_surface_has_selection($0) } ?? false
        menu.addItem(copyItem)

        let pasteItem = NSMenuItem(title: "Paste", action: #selector(menuPaste), keyEquivalent: "")
        pasteItem.target = self
        pasteItem.isEnabled = NSPasteboard.general.string(forType: .string)?.isEmpty == false
        menu.addItem(pasteItem)

        let clearItem = NSMenuItem(title: "Clear", action: #selector(menuClear), keyEquivalent: "")
        clearItem.target = self
        menu.addItem(clearItem)

        if let actions = paneActions {
            menu.addItem(.separator())

            let splitRight = NSMenuItem(title: "Split Right", action: #selector(menuSplitRight), keyEquivalent: "")
            splitRight.target = self
            menu.addItem(splitRight)

            let splitDown = NSMenuItem(title: "Split Down", action: #selector(menuSplitDown), keyEquivalent: "")
            splitDown.target = self
            menu.addItem(splitDown)

            if actions.isSplit {
                let swapItem = NSMenuItem(title: "Swap Panes", action: #selector(menuSwapPanes), keyEquivalent: "")
                swapItem.target = self
                menu.addItem(swapItem)
            }

            if actions.canClosePane {
                let closeItem = NSMenuItem(title: "Close Pane", action: #selector(menuClosePane), keyEquivalent: "")
                closeItem.target = self
                menu.addItem(closeItem)
            }

            menu.addItem(.separator())

            let newTab = NSMenuItem(title: "New Tab", action: #selector(menuNewTab), keyEquivalent: "")
            newTab.target = self
            menu.addItem(newTab)

            let restart = NSMenuItem(title: "Restart Session", action: #selector(menuRestartPane), keyEquivalent: "")
            restart.target = self
            menu.addItem(restart)
        }

        return menu
    }

    @objc private func menuCopy() { copySelection() }
    @objc private func menuPaste() { pasteFromClipboard() }
    @objc private func menuClear() { clearScreen() }
    @objc private func menuSplitRight() { paneActions?.onSplitRight() }
    @objc private func menuSplitDown() { paneActions?.onSplitDown() }
    @objc private func menuSwapPanes() { paneActions?.onSwapPanes() }
    @objc private func menuClosePane() { paneActions?.onClosePane() }
    @objc private func menuNewTab() { paneActions?.onNewTab() }
    @objc private func menuRestartPane() { paneActions?.onRestartPane() }

    // MARK: - Modifier & Character Translation Helpers

    private static func ghosttyMods(_ flags: NSEvent.ModifierFlags) -> ghostty_input_mods_e {
        var mods: UInt32 = GHOSTTY_MODS_NONE.rawValue
        if flags.contains(.shift) { mods |= GHOSTTY_MODS_SHIFT.rawValue }
        if flags.contains(.control) { mods |= GHOSTTY_MODS_CTRL.rawValue }
        if flags.contains(.option) { mods |= GHOSTTY_MODS_ALT.rawValue }
        if flags.contains(.command) { mods |= GHOSTTY_MODS_SUPER.rawValue }
        if flags.contains(.capsLock) { mods |= GHOSTTY_MODS_CAPS.rawValue }
        let raw = flags.rawValue
        if raw & UInt(NX_DEVICERSHIFTKEYMASK) != 0 { mods |= GHOSTTY_MODS_SHIFT_RIGHT.rawValue }
        if raw & UInt(NX_DEVICERCTLKEYMASK) != 0 { mods |= GHOSTTY_MODS_CTRL_RIGHT.rawValue }
        if raw & UInt(NX_DEVICERALTKEYMASK) != 0 { mods |= GHOSTTY_MODS_ALT_RIGHT.rawValue }
        if raw & UInt(NX_DEVICERCMDKEYMASK) != 0 { mods |= GHOSTTY_MODS_SUPER_RIGHT.rawValue }
        return ghostty_input_mods_e(mods)
    }

    private static func eventModifierFlags(from mods: ghostty_input_mods_e) -> NSEvent.ModifierFlags {
        var flags: NSEvent.ModifierFlags = []
        if mods.rawValue & GHOSTTY_MODS_SHIFT.rawValue != 0 { flags.insert(.shift) }
        if mods.rawValue & GHOSTTY_MODS_CTRL.rawValue != 0 { flags.insert(.control) }
        if mods.rawValue & GHOSTTY_MODS_ALT.rawValue != 0 { flags.insert(.option) }
        if mods.rawValue & GHOSTTY_MODS_SUPER.rawValue != 0 { flags.insert(.command) }
        return flags
    }

    private static func ghosttyCharacters(from event: NSEvent) -> String? {
        guard let characters = event.characters else { return nil }
        if characters.count == 1, let scalar = characters.unicodeScalars.first {
            if scalar.value < 0x20 {
                return event.characters(byApplyingModifiers: event.modifierFlags.subtracting(.control))
            }
            if scalar.value >= 0xF700 && scalar.value <= 0xF8FF {
                return nil
            }
        }
        return characters
    }
}

/// SwiftUI bridge that hosts a `PTYSession`'s persistent `GhosttyMetalSurfaceView` inside a
/// container `NSView`, re-parenting cleanly across workspace, tab, and split switches.
struct GhosttyMetalPaneSurface: NSViewRepresentable {
    @ObservedObject var session: PTYSession
    let surfaceView: GhosttyMetalSurfaceView
    let focusToken: UUID?
    let actions: TerminalPaneActions
    let onFocusOrInput: () -> Void
    let onClaimFocusToken: (UUID) -> Bool
    @Environment(\.colorScheme) private var colorScheme

    func makeNSView(context _: Context) -> NSView {
        let container = NSView(frame: .zero)
        attach(surfaceView, to: container)
        if let focusToken {
            surfaceView.requestFocus(token: focusToken, onClaim: onClaimFocusToken)
        } else {
            surfaceView.cancelPendingFocus()
        }
        return container
    }

    func updateNSView(_ container: NSView, context _: Context) {
        attach(surfaceView, to: container)
        surfaceView.paneActions = actions
        surfaceView.onFocusOrInput = onFocusOrInput
        surfaceView.setColorScheme(colorScheme)
        if let focusToken {
            surfaceView.requestFocus(token: focusToken, onClaim: onClaimFocusToken)
        } else {
            surfaceView.cancelPendingFocus()
        }
    }

    private func attach(_ child: GhosttyMetalSurfaceView, to container: NSView) {
        if child.superview !== container {
            child.removeFromSuperview()
            child.translatesAutoresizingMaskIntoConstraints = true
            child.autoresizingMask = [.width, .height]
            child.frame = container.bounds
            container.addSubview(child)
        } else if child.frame != container.bounds {
            child.frame = container.bounds
        }
    }
}
#endif
