import XCTest
@testable import GitCraft

/// Drafting a commit message in a tab, through the real core, with a script standing in for
/// Claude Code. The script waits for a file called `go` before it answers, so a test can act
/// while the agent is "working".
///
/// `AgentModel.shutdown` is not called here: it is for quitting the app, and refuses every
/// agent check made afterwards in the same process.
@MainActor
final class CommitMessageGenerationTests: XCTestCase {
    private var root: URL!
    private var repo: URL!
    private var go: URL { root.appendingPathComponent("go") }
    private var pidFile: URL { root.appendingPathComponent("agent.pid") }
    private var sent: URL { root.appendingPathComponent("sent") }

    private static let repoTemplate = CachedRepoTemplate("agent-tab-repo") { url in
        try makeTestRepository(at: url)
        try "one\n".write(to: url.appendingPathComponent("notes.txt"), atomically: true, encoding: .utf8)
        try git(["add", "notes.txt"], in: url)
    }

    override func setUpWithError() throws {
        root = temporaryFolderURL("agent-tab")
        repo = try Self.repoTemplate.clone(to: root.appendingPathComponent("repo", isDirectory: true))
    }

    override func tearDownWithError() throws {
        try? FileManager.default.removeItem(at: root)
    }

    private func stage(_ name: String, _ contents: String) throws {
        try contents.write(to: repo.appendingPathComponent(name), atomically: true, encoding: .utf8)
        try git(["add", name], in: repo)
    }

    private func model(
        answer: String = #"printf '%s' '{"is_error":false,"structured_output":{"summary":"Add notes","description":"Why."}}'"#
    ) throws -> AgentModel {
        let script = root.appendingPathComponent("claude")
        try """
        #!/bin/sh
        case "$1" in
          --version) echo '9.9.9 (stand-in)' ;;
          app-server) exit 0 ;;
          auth) echo '{"loggedIn": true}' ;;
          *)
            echo $$ > '\(pidFile.path)'
            cat > '\(sent.path)'
            while [ ! -f '\(go.path)' ]; do sleep 0.01; done
            \(answer)
            ;;
        esac
        """.write(to: script, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: script.path)
        let model = AgentModel(
            store: AgentSettingsStore(url: root.appendingPathComponent("agents.json")),
            secrets: InMemoryAgentSecretStore(), supervisor: AgentSupervisor(maxConcurrent: 1))
        model.update { settings in
            settings.enabled = true
            settings.setChoice(AgentChoice(customPath: script.path), for: .claudeCode)
        }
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
        return model
    }

    private func openTab() async throws -> RepoTab {
        let tab = try RepoTab(url: repo)
        tab.refreshStatus()
        try await waitFor("the staged file") { !tab.stagedFiles.isEmpty }
        return tab
    }

    private func waitFor(_ what: String, _ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(20)
        while Date() < deadline {
            if condition() { return }
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTFail("timed out waiting for \(what)")
        throw CancellationError()
    }

    private var agentStarted: Bool { FileManager.default.fileExists(atPath: pidFile.path) }

    private func agentIsRunning() throws -> Bool {
        let text = try String(contentsOf: pidFile, encoding: .utf8)
        let pid = try XCTUnwrap(pid_t(text.trimmingCharacters(in: .whitespacesAndNewlines)))
        return kill(pid, 0) == 0
    }

    private func letTheAgentAnswer() throws {
        try Data().write(to: go)
    }

    private func finished(_ tab: RepoTab) async throws {
        try await waitFor("the draft to end") { !tab.commitMessageGeneration.isActive }
    }

    func testADraftFillsTheComposerAndNothingIsCommitted() async throws {
        let model = try model()
        let tab = try await openTab()
        defer { tab.stopWatcher() }

        tab.generateCommitMessage(model: model)
        try await waitFor("the agent") { agentStarted }
        try letTheAgentAnswer()
        try await finished(tab)

        XCTAssertEqual(tab.commitSummary, "Add notes")
        XCTAssertEqual(tab.commitBody, "Why.")
        XCTAssertNil(tab.errorMessage)
        XCTAssertTrue(tab.toasts.isEmpty)
        XCTAssertEqual(try git(["rev-list", "--count", "HEAD"], in: repo), "1\n")
    }

    func testLeftOutFilesAreNotSentAndAreNamed() async throws {
        try stage(".env", "PASSWORD=made-up-for-this-test\n")  // gitcraft-allow-secret
        try stage("Cargo.lock", "version = 3\n")
        try stage("big.txt", String(repeating: "a long line of text\n", count: 5000))
        let model = try model()
        let tab = try await openTab()
        defer { tab.stopWatcher() }
        try await waitFor("all four files") { tab.stagedFiles.count == 4 }

        tab.generateCommitMessage(model: model)
        try await waitFor("the agent") { agentStarted }
        try letTheAgentAnswer()
        try await finished(tab)

        let input = try String(contentsOf: sent, encoding: .utf8)
        XCTAssertFalse(input.contains("made-up-for-this-test"))
        XCTAssertFalse(input.contains("version = 3"))
        XCTAssertFalse(input.contains("a long line of text"))
        let notice = try XCTUnwrap(tab.toasts.last?.message)
        XCTAssertTrue(notice.contains("Left out of what the agent saw"), notice)
        for name in [".env", "Cargo.lock", "big.txt"] {
            XCTAssertTrue(notice.contains(name), notice)
        }
    }

    func testTypingWhileTheAgentWorksKeepsTheTypedText() async throws {
        let model = try model()
        let tab = try await openTab()
        defer { tab.stopWatcher() }

        tab.generateCommitMessage(model: model)
        try await waitFor("the agent") { agentStarted }
        tab.commitSummary = "My own words"
        try letTheAgentAnswer()
        try await finished(tab)

        XCTAssertEqual(tab.commitSummary, "My own words")
        XCTAssertEqual(tab.commitBody, "")
        XCTAssertEqual(
            tab.toasts.last?.message,
            "The message changed while it was being written, so the draft was not used.")
    }

    func testChangedStagedContentMeansTheDraftIsNotUsed() async throws {
        let model = try model()
        let tab = try await openTab()
        defer { tab.stopWatcher() }

        tab.generateCommitMessage(model: model)
        try await waitFor("the agent") { agentStarted }
        // The same list of files, with other content.
        try stage("notes.txt", "two\n")
        try letTheAgentAnswer()
        try await finished(tab)

        XCTAssertEqual(tab.commitSummary, "")
        XCTAssertEqual(
            tab.toasts.last?.message,
            "The staged files changed while the message was being written, so the draft was not used.")
    }

    func testCancelStopsTheAgentAndFreesTheComposer() async throws {
        let model = try model()
        let tab = try await openTab()
        defer { tab.stopWatcher() }

        tab.generateCommitMessage(model: model)
        try await waitFor("the agent") { agentStarted }
        tab.cancelCommitMessageGeneration()

        XCTAssertFalse(tab.commitMessageGeneration.isActive)
        try await waitFor("the agent to end") { (try? agentIsRunning()) == false }
        // The cancelled draft goes on until its run has stopped. It must not take the composer
        // back while it does.
        try await Task.sleep(nanoseconds: 1_500_000_000)
        XCTAssertFalse(tab.commitMessageGeneration.isActive)
        XCTAssertEqual(tab.commitSummary, "")
        XCTAssertNil(tab.errorMessage)

        // And a new draft can be made.
        try letTheAgentAnswer()
        tab.generateCommitMessage(model: model)
        try await finished(tab)
        XCTAssertEqual(tab.commitSummary, "Add notes")
    }

    func testClosingTheTabStopsTheAgent() async throws {
        let model = try model()
        let tab = try await openTab()

        tab.generateCommitMessage(model: model)
        try await waitFor("the agent") { agentStarted }
        tab.stopWatcher()

        XCTAssertFalse(tab.commitMessageGeneration.isActive)
        try await waitFor("the agent to end") { (try? agentIsRunning()) == false }
    }

    func testSwitchingWorktreeStopsTheAgent() async throws {
        let linked = root.appendingPathComponent("linked", isDirectory: true)
        try git(["worktree", "add", "-b", "linked", linked.path], in: repo)
        let model = try model()
        let tab = try await openTab()
        defer { tab.stopWatcher() }
        let other = try XCTUnwrap(tab.worktrees.first { !$0.isMain })

        tab.generateCommitMessage(model: model)
        try await waitFor("the agent") { agentStarted }
        tab.switchCheckout(to: other.path)

        XCTAssertFalse(tab.commitMessageGeneration.isActive)
        try await waitFor("the agent to end") { (try? agentIsRunning()) == false }
        XCTAssertEqual(tab.commitSummary, "")
    }

    func testAReplacedMessageCanBeRestored() async throws {
        let model = try model()
        let tab = try await openTab()
        defer { tab.stopWatcher() }
        tab.commitSummary = "My own words"
        tab.commitBody = "And why."

        tab.generateCommitMessage(model: model)
        try letTheAgentAnswer()
        try await finished(tab)
        XCTAssertEqual(tab.commitSummary, "Add notes")
        let restore = try XCTUnwrap(tab.toasts.first { $0.action?.title == "Restore" }?.action)
        restore.perform()

        XCTAssertEqual(tab.commitSummary, "My own words")
        XCTAssertEqual(tab.commitBody, "And why.")
    }

    func testRestoreDoesNotOverwriteEditsMadeToTheDraft() async throws {
        let model = try model()
        let tab = try await openTab()
        defer { tab.stopWatcher() }
        tab.commitSummary = "My own words"

        tab.generateCommitMessage(model: model)
        try letTheAgentAnswer()
        try await finished(tab)
        let restore = try XCTUnwrap(tab.toasts.first { $0.action?.title == "Restore" }?.action)
        tab.commitSummary = "Add notes, edited"
        restore.perform()

        XCTAssertEqual(tab.commitSummary, "Add notes, edited")
    }

    func testALongSummaryIsPointedOut() async throws {
        let long = String(repeating: "a", count: 101)
        let model = try model(
            answer: #"printf '%s' '{"is_error":false,"structured_output":{"summary":"\#(long)","description":""}}'"#)
        let tab = try await openTab()
        defer { tab.stopWatcher() }

        tab.generateCommitMessage(model: model)
        try letTheAgentAnswer()
        try await finished(tab)

        XCTAssertEqual(
            tab.toasts.last?.message,
            "The summary is 101 characters long. Consider shortening it.")
    }

    func testACustomPromptIsWhatTheAgentIsAsked() async throws {
        let model = try model()
        model.update {
            $0.customPrompt = "Write it as a haiku."
            $0.commitMessagePresetID = AgentSettings.customPresetID
        }
        XCTAssertEqual(model.settings.instruction(presetID: nil), "Write it as a haiku.")
        XCTAssertEqual(
            model.settings.instruction(presetID: "conventional"),
            commitMessagePresets().first { $0.id == "conventional" }?.instruction)
        // An empty custom prompt means the default style, not an empty request.
        model.update { $0.customPrompt = "  " }
        XCTAssertEqual(model.settings.instruction(presetID: nil), commitMessagePresets().first?.instruction)
    }

    func testSettingsSavedBeforeCustomPromptsStillLoad() throws {
        let url = root.appendingPathComponent("old.json")
        try Data(
            #"{"version":1,"enabled":true,"privacyNoticeAcknowledged":true,"choices":{},"profiles":[],"commitMessageAdapter":"codex","commitMessagePresetID":"detailed"}"#.utf8
        ).write(to: url)
        let loaded = AgentSettingsStore(url: url).load()
        XCTAssertTrue(loaded.enabled)
        XCTAssertEqual(loaded.commitMessageAdapter, "codex")
        XCTAssertEqual(loaded.customPrompt, "")
    }

    func testWhyGenerateIsUnavailable() {
        func reason(
            enabled: Bool = true, staged: Bool = true, path: String? = "/x",
            auth: AgentAuthState? = .ready, probed: Bool = true
        ) -> String? {
            let probe = AgentProbe(
                adapter: .codex, binaryPath: path, foundVia: nil, version: nil, auth: auth,
                authDetail: nil, problem: nil, models: [])
            return GenerateAvailability.unavailableReason(
                enabled: enabled, hasStagedChanges: staged, probe: probed ? probe : nil, agent: "Codex")
        }
        XCTAssertNil(reason())
        // Not checked yet, or only the Test button can tell: it may be tried.
        XCTAssertNil(reason(probed: false))
        XCTAssertNil(reason(auth: .cannotTell))
        XCTAssertNil(reason(auth: .configuredByProfile))
        XCTAssertEqual(reason(enabled: false), "Turn on AI features in Settings ▸ Agents to write commit messages.")
        XCTAssertEqual(reason(staged: false), "Stage some changes first. The message is written from what is staged.")
        XCTAssertEqual(reason(path: nil, auth: nil), "Codex was not found. Set it up in Settings ▸ Agents.")
        XCTAssertEqual(
            reason(auth: .signedOut), "Codex is signed out. Sign in, then press Re-check in Settings ▸ Agents.")
    }

    func testEachWayOfFindingAnAgentIsNamed() {
        XCTAssertEqual(AgentBadge.found(via: .customPath), "At your custom path")
        XCTAssertEqual(AgentBadge.found(via: .path), "On your PATH")
        XCTAssertEqual(AgentBadge.found(via: .knownLocation), "In a usual install folder")
        XCTAssertEqual(AgentBadge.found(via: .loginShell), "Through your login shell")
    }

    func testAFailedRunShowsTheAgentsMessage() async throws {
        let model = try model(
            answer: #"printf '%s' '{"is_error":true,"result":"The gateway refused the key."}'; exit 1"#)
        let tab = try await openTab()
        defer { tab.stopWatcher() }

        tab.generateCommitMessage(model: model)
        try letTheAgentAnswer()
        try await finished(tab)

        XCTAssertEqual(tab.commitSummary, "")
        let message = try XCTUnwrap(tab.errorMessage)
        XCTAssertTrue(message.contains("The gateway refused the key."), message)
    }

    func testTheTestButtonWorksFromStartToEnd() async throws {
        let model = try model()
        try letTheAgentAnswer()
        let result = await AgentTest.run(adapter: .claudeCode, model: model)
        XCTAssertEqual(result, "Worked. It wrote: Add notes")
        XCTAssertEqual(model.probe(for: .claudeCode)?.auth, .ready)
        XCTAssertEqual(model.probe(for: .claudeCode)?.version, "9.9.9 (stand-in)")
    }

    func testASecretThatCannotBeReadNamesTheVariableAndStartsNoAgent() async throws {
        struct Denied: AgentSecretStore {
            struct Refused: LocalizedError { var errorDescription: String? { "Access was refused." } }
            func secret(profileID: String, name: String) throws -> String? { throw Refused() }
            func hasSecret(profileID: String, name: String) -> Bool { true }
            func setSecret(_ value: String?, profileID: String, name: String) throws {}
            func removeSecrets(profileID: String) throws {}
        }
        _ = try model()
        let denied = AgentModel(
            store: AgentSettingsStore(url: root.appendingPathComponent("agents.json")),
            secrets: Denied(), supervisor: AgentSupervisor(maxConcurrent: 1))
        denied.update { settings in
            settings.profiles = [
                AgentProfile(
                    id: "p1", name: "Proxy",
                    variables: [AgentProfileVariable(name: "ANTHROPIC_API_KEY", isSecret: true)])
            ]
            var choice = settings.choice(for: .claudeCode)
            choice.profileID = "p1"
            settings.setChoice(choice, for: .claudeCode)
        }
        let tab = try await openTab()
        defer { tab.stopWatcher() }
        try letTheAgentAnswer()

        tab.generateCommitMessage(model: denied)
        try await finished(tab)

        XCTAssertFalse(agentStarted)
        let message = try XCTUnwrap(tab.errorMessage)
        XCTAssertTrue(message.contains("ANTHROPIC_API_KEY"), message)
        XCTAssertTrue(message.contains("Access was refused."), message)
    }

    /// The real Claude Code with a profile: an address as a plain variable and a key kept in the
    /// real Keychain. `GITCRAFT_TEST_GATEWAY` is a stand-in for the Anthropic API that answers
    /// "From the fake gateway". Skipped without it.
    func testTheRealClaudeUsesAProfileWithAKeychainSecret() async throws {
        guard let gateway = ProcessInfo.processInfo.environment["GITCRAFT_TEST_GATEWAY"] else {
            throw XCTSkip("Set GITCRAFT_TEST_GATEWAY to run this against the real claude program.")
        }
        let keychain = AgentKeychain(service: "GitCraft.tests.\(UUID().uuidString)")
        defer { try? keychain.removeSecrets(profileID: "p1") }
        let model = AgentModel(
            store: AgentSettingsStore(url: root.appendingPathComponent("agents.json")),
            secrets: keychain, supervisor: AgentSupervisor(maxConcurrent: 1))
        model.update { settings in
            settings.profiles = [
                AgentProfile(
                    id: "p1", name: "Gateway",
                    variables: [
                        AgentProfileVariable(name: "ANTHROPIC_BASE_URL", value: gateway),
                        AgentProfileVariable(name: "ANTHROPIC_API_KEY", isSecret: true),
                    ])
            ]
            settings.setChoice(AgentChoice(profileID: "p1", tier: "efficiency"), for: .claudeCode)
        }
        let key = "sk-fake-gateway-key"  // gitcraft-allow-secret
        XCTAssertTrue(model.setSecret(key, profileID: "p1", name: "ANTHROPIC_API_KEY"))

        let result = await AgentTest.run(adapter: .claudeCode, model: model)

        XCTAssertEqual(result, "Worked. It wrote: From the fake gateway")
        XCTAssertEqual(model.probe(for: .claudeCode)?.auth, .configuredByProfile)
    }

    func testTheImperativeStyleIsTheDefault() {
        XCTAssertEqual(AgentSettings().commitMessagePresetID, commitMessagePresets().first?.id)
        XCTAssertEqual(AgentSettings().commitMessagePresetID, "imperative")
    }

    func testTheBadgeSaysNotCheckedWhenNoCheckIsUnderWay() {
        XCTAssertEqual(AgentBadge.text(probe: nil, isChecking: true), "Checking…")
        XCTAssertEqual(AgentBadge.text(probe: nil, isChecking: false), "Not checked")
        func probe(_ path: String?, _ auth: AgentAuthState?, _ problem: String? = nil) -> AgentProbe {
            AgentProbe(
                adapter: .codex, binaryPath: path, foundVia: nil, version: nil, auth: auth,
                authDetail: nil, problem: problem, models: [])
        }
        XCTAssertEqual(AgentBadge.text(probe: probe(nil, nil), isChecking: false), "Not installed")
        XCTAssertEqual(AgentBadge.text(probe: probe(nil, nil, "bad path"), isChecking: false), "Can't use")
        XCTAssertEqual(AgentBadge.text(probe: probe("/x", .ready), isChecking: false), "Ready")
        XCTAssertEqual(AgentBadge.text(probe: probe("/x", .signedOut), isChecking: false), "Signed out")
        XCTAssertEqual(
            AgentBadge.text(probe: probe("/x", .configuredByProfile), isChecking: false),
            "Using key or endpoint")
        XCTAssertEqual(AgentBadge.text(probe: probe("/x", .cannotTell), isChecking: false), "Can't tell")
    }
}
