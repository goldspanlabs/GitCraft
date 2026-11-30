import Foundation
import XCTest

/// A script standing in for Claude Code and Codex, and a settings file that points both at it.
/// The app is launched with `-UITestAgentSettings <file>`, so no real agent runs and the
/// person's agent settings and Keychain are left alone.
struct AgentStandIn {
    static let summary = "Draft from the stand-in"
    static let description = "Written by a script."

    let folder: URL

    private var script: URL { folder.appendingPathComponent("claude") }
    private var settings: URL { folder.appendingPathComponent("agents.json") }
    private var signedOut: URL { folder.appendingPathComponent("signed-out") }
    private var hold: URL { folder.appendingPathComponent("hold") }
    private var pidFile: URL { folder.appendingPathComponent("agent.pid") }
    private var promptFile: URL { folder.appendingPathComponent("prompt") }
    private var inputFile: URL { folder.appendingPathComponent("input") }

    var launchArguments: [String] { ["-UITestAgentSettings", settings.path] }
    var scriptPath: String { script.path }

    /// `folder` is created if needed, and is the caller's to remove.
    init(folder: URL, aiEnabled: Bool, privacyNoticeSeen: Bool = true) throws {
        self.folder = folder
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        try """
        #!/bin/sh
        case "$1" in
          --version) echo '9.9.9 (stand-in)' ;;
          auth)
            if [ -f '\(signedOut.path)' ]; then echo '{"loggedIn": false}'; exit 1; fi
            echo '{"loggedIn": true}' ;;
          login) echo 'Logged in using a stand-in' >&2 ;;
          *)
            echo $$ > '\(pidFile.path)'
            printf '%s\\n' "$@" > '\(promptFile.path)'
            cat > '\(inputFile.path)'
            while [ -f '\(hold.path)' ]; do sleep 0.05; done
            printf '%s' '{"is_error":false,"structured_output":{"summary":"\(Self.summary)","description":"\(Self.description)"}}'
            ;;
        esac
        """.write(to: script, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: script.path)
        let json: [String: Any] = [
            "version": 1,
            "enabled": aiEnabled,
            "privacyNoticeAcknowledged": privacyNoticeSeen,
            "choices": [
                "claudeCode": ["customPath": script.path],
                "codex": ["customPath": script.path],
            ],
        ]
        try JSONSerialization.data(withJSONObject: json).write(to: settings)
    }

    func signOut() throws { try Data().write(to: signedOut) }

    func signIn() throws { try FileManager.default.removeItem(at: signedOut) }

    /// Makes the next run wait, as if the agent were still working.
    func holdAnswer() throws { try Data().write(to: hold) }

    /// Whether a run (not a version or sign-in check) has started.
    var hasRun: Bool { FileManager.default.fileExists(atPath: pidFile.path) }

    /// What the last run was sent on standard input.
    var input: String { (try? String(contentsOf: inputFile, encoding: .utf8)) ?? "" }

    var runProcessID: pid_t? {
        (try? String(contentsOf: pidFile, encoding: .utf8))
            .flatMap { pid_t($0.trimmingCharacters(in: .whitespacesAndNewlines)) }
    }
}
