import Foundation
@testable import GitCraft

/// A repository with a branch to review, and a script that stands in for Claude Code.
@MainActor
struct ReviewAgentStandIn {
    let root: URL
    let repo: URL

    static let answer = #"{"summary":"One point.","intent":{"text":"t","source":"inferred"},"suggested_verdict":"comment","findings":[{"path":"b.txt","line_start":1,"line_end":1,"severity":"high","category":"bug","title":"Check this","rationale":"Because.","suggested_patch":null,"confidence":0.5}],"prior":[]}"#

    private var go: URL { root.appendingPathComponent("go") }
    private var pidFile: URL { root.appendingPathComponent("agent.pid") }
    private var stdinFile: URL { root.appendingPathComponent("agent.stdin") }

    /// What the last run of the agent was given on standard input. One file: it is the last
    /// run's only, and not safe with runs at the same time.
    var lastPrompt: String {
        (try? String(contentsOf: stdinFile, encoding: .utf8)) ?? ""
    }

    private static let repoTemplate = CachedRepoTemplate("review-agent-repo") { url in
        try makeTestRepository(at: url)
        try git(["switch", "-c", "topic"], in: url)
        try "bravo\n".write(to: url.appendingPathComponent("b.txt"), atomically: true, encoding: .utf8)
        try git(["add", "b.txt"], in: url)
        try git(["commit", "-m", "topic"], in: url)
        try git(["switch", "main"], in: url)
    }

    /// `topic` is one commit ahead of `main` and is not checked out.
    init() throws {
        root = temporaryFolderURL("review-agent")
        repo = try Self.repoTemplate.clone(to: root.appendingPathComponent("repo", isDirectory: true))
    }

    func remove() {
        try? FileManager.default.removeItem(at: root)
    }

    /// An agent model whose Claude Code reads a file, waits to be let go, does `before`, and
    /// answers.
    func agents(
        signedIn: Bool = true, checkSeconds: Int = 0, before: String = "", answer: String = answer
    ) throws -> AgentModel {
        let script = root.appendingPathComponent("claude-\(UUID().uuidString)")
        let answerFile = root.appendingPathComponent("answer-\(UUID().uuidString)")
        try answer.write(to: answerFile, atomically: true, encoding: .utf8)
        try """
        #!/bin/sh
        case "$1" in
          --version) echo '9.9.9 (stand-in)' ;;
          app-server) exit 0 ;;
          auth) sleep \(checkSeconds); echo '{"loggedIn": \(signedIn)}' ;;
          *)
            echo $$ > '\(pidFile.path)'
            cat > '\(stdinFile.path)'
            echo '{"type":"system","subtype":"init","model":"claude-test"}'
            echo '{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read","input":{"file_path":"b.txt"}}]}}'
            while [ ! -f '\(go.path)' ]; do sleep 0.01; done
            \(before)
            printf '{"type":"result","is_error":false,"structured_output":'
            cat '\(answerFile.path)'
            echo '}'
            ;;
        esac
        """.write(to: script, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: script.path)
        let model = AgentModel(
            store: AgentSettingsStore(url: root.appendingPathComponent("agents-\(UUID().uuidString).json")),
            secrets: InMemoryAgentSecretStore(), supervisor: AgentSupervisor(maxConcurrent: 2))
        model.update { settings in
            settings.enabled = true
            settings.setChoice(AgentChoice(customPath: script.path), for: .claudeCode)
            settings.setChoice(AgentChoice(customPath: "/nonexistent/codex"), for: .codex)
        }
        if signedIn, checkSeconds == 0 {
            model.seedProbe(AgentProbe(
                adapter: .claudeCode,
                binaryPath: script.path,
                foundVia: .customPath,
                version: "9.9.9 (stand-in)",
                auth: .ready,
                authDetail: nil,
                problem: nil,
                models: []
            ))
        }
        return model
    }

    func createReview(in session: RepoSession, branch: String = "topic") throws -> Review {
        try session.createReview(
            branch: ReviewRefChoice(name: branch, kind: .local),
            base: ReviewRefChoice(name: "main", kind: .local),
            settings: ReviewSettings(
                agent: ReviewAgent(
                    adapter: "claude_code", profileId: nil, model: nil, effort: nil, depth: .quick),
                focus: ReviewFocusToggles(security: false, tests: false, api: false, scope: false),
                contextText: ""))
    }

    var agentStarted: Bool { FileManager.default.fileExists(atPath: pidFile.path) }

    func agentIsRunning() -> Bool {
        guard let text = try? String(contentsOf: pidFile, encoding: .utf8),
              let pid = pid_t(text.trimmingCharacters(in: .whitespacesAndNewlines))
        else { return false }
        return kill(pid, 0) == 0
    }

    /// Makes the next agent wait again, and forgets that one has started.
    func holdTheAgent() throws {
        try FileManager.default.removeItem(at: go)
        try? FileManager.default.removeItem(at: pidFile)
    }

    static let reply = #"{"answer":"Because.","proposals":[]}"#

    func letTheAgentAnswer() throws {
        try Data().write(to: go)
    }

    /// The folders of review worktrees that exist.
    func worktrees() -> [String] {
        let folder = repo.appendingPathComponent(".git/gitcraft/worktrees")
        return (try? FileManager.default.contentsOfDirectory(atPath: folder.path)) ?? []
    }

    func waitFor(_ what: String, _ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(20)
        while Date() < deadline {
            if condition() { return }
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        throw TimedOut(what: what)
    }

    struct TimedOut: Error, CustomStringConvertible {
        let what: String
        var description: String { "timed out waiting for \(what)" }
    }
}
