import Security
import XCTest
@testable import GitCraft

/// A store whose Keychain refuses every read and delete, as when access is denied.
private struct DeniedSecretStore: AgentSecretStore {
    struct Denied: Error {}
    func secret(profileID: String, name: String) throws -> String? { throw Denied() }
    func hasSecret(profileID: String, name: String) -> Bool { true }
    func setSecret(_ value: String?, profileID: String, name: String) throws { throw Denied() }
    func removeSecrets(profileID: String) throws { throw Denied() }
}

final class AgentSettingsTests: XCTestCase {
    private func temporaryURL() -> URL {
        FileManager.default.temporaryDirectory
            .appendingPathComponent("agent-settings-\(UUID().uuidString)")
            .appendingPathComponent("agents.json")
    }

    func testSecretValuesAreNeverWritten() throws {
        let url = temporaryURL()
        defer { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }
        var settings = AgentSettings()
        settings.profiles = [
            AgentProfile(
                id: "p1", name: "Work proxy",
                variables: [
                    AgentProfileVariable(name: "ANTHROPIC_BASE_URL", value: "https://proxy.example.com"),
                    AgentProfileVariable(name: "ANTHROPIC_API_KEY", value: "sk-must-not-be-saved", isSecret: true),
                ])
        ]
        try AgentSettingsStore(url: url).save(settings)
        let text = try String(contentsOf: url, encoding: .utf8)
        XCTAssertFalse(text.contains("sk-must-not-be-saved"))
        XCTAssertTrue(text.contains("https://proxy.example.com"))

        let loaded = AgentSettingsStore(url: url).load()
        XCTAssertEqual(loaded.profiles.first?.variables.last?.value, "")
        XCTAssertEqual(loaded.profiles.first?.variables.last?.isSecret, true)
    }

    func testMissingOrNewerFilesGiveDefaults() throws {
        let url = temporaryURL()
        defer { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }
        XCTAssertEqual(AgentSettingsStore(url: url).load(), AgentSettings())

        try FileManager.default.createDirectory(
            at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try Data(#"{"version": 99, "enabled": true}"#.utf8).write(to: url)
        XCTAssertFalse(AgentSettingsStore(url: url).load().enabled)

        try Data("not json".utf8).write(to: url)
        XCTAssertEqual(AgentSettingsStore(url: url).load(), AgentSettings())
    }

    func testAIFeaturesStartOff() {
        let settings = AgentSettings()
        XCTAssertFalse(settings.enabled)
        XCTAssertFalse(settings.privacyNoticeAcknowledged)
    }

    func testReviewSettingsDefaultToClaudeAndAreSeparateFromCommitMessages() {
        var settings = AgentSettings()
        XCTAssertEqual(settings.reviewAgent, .claudeCode)
        XCTAssertFalse(settings.reviewPrivacyNoticeAcknowledged)

        settings.commitMessageAdapter = AgentSettings.codexKey
        XCTAssertEqual(settings.reviewAgent, .claudeCode)

        settings.commitMessageAdapter = AgentSettings.claudeKey
        settings.reviewAdapter = AgentSettings.codexKey
        XCTAssertEqual(settings.reviewAgent, .codex)
        XCTAssertEqual(settings.commitMessageAdapter, AgentSettings.claudeKey)
    }

    func testReviewEffortFollowsTheAgentUntilOneIsSaved() {
        var settings = AgentSettings()
        settings.setChoice(AgentChoice(tier: "intelligence"), for: .claudeCode)
        XCTAssertEqual(settings.reviewEffort, .intelligence)

        settings.reviewEffort = .efficiency

        XCTAssertEqual(settings.reviewEffort, .efficiency)
        XCTAssertEqual(settings.choice(for: .claudeCode).modelTier, .intelligence)
    }

    func testAnOlderSettingsFileLoadsWithReviewDefaults() throws {
        let data = Data(#"{"version": 1, "enabled": true, "commitMessageAdapter": "codex"}"#.utf8)

        let settings = try JSONDecoder().decode(AgentSettings.self, from: data)

        XCTAssertTrue(settings.enabled)
        XCTAssertEqual(settings.reviewAgent, .claudeCode)
        XCTAssertNil(settings.reviewTier)
        XCTAssertFalse(settings.reviewPrivacyNoticeAcknowledged)
    }

    func testReviewSettingsSurviveSaving() throws {
        let url = temporaryURL()
        defer { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }
        var settings = AgentSettings()
        settings.reviewAdapter = AgentSettings.codexKey
        settings.reviewEffort = .intelligence
        settings.reviewPrivacyNoticeAcknowledged = true

        try AgentSettingsStore(url: url).save(settings)

        XCTAssertEqual(AgentSettingsStore(url: url).load(), settings)
    }

    @MainActor
    func testEnvironmentReadsSecretsFromTheStoreAndKeepsThemApart() throws {
        let url = temporaryURL()
        defer { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }
        let secrets = InMemoryAgentSecretStore()
        let model = AgentModel(
            store: AgentSettingsStore(url: url), secrets: secrets,
            supervisor: AgentSupervisor(maxConcurrent: 1))
        model.update { settings in
            settings.profiles = [
                AgentProfile(
                    id: "p1", name: "Proxy",
                    variables: [
                        AgentProfileVariable(name: "ANTHROPIC_BASE_URL", value: "https://proxy.example.com"),
                        AgentProfileVariable(name: "ANTHROPIC_API_KEY", isSecret: true),
                    ])
            ]
            var choice = settings.choice(for: .claudeCode)
            choice.profileID = "p1"
            settings.setChoice(choice, for: .claudeCode)
        }
        model.setSecret("sk-test-value", profileID: "p1", name: "ANTHROPIC_API_KEY")

        let env = try model.environment(for: .claudeCode)
        XCTAssertEqual(env.profileEnv.map(\.name), ["ANTHROPIC_BASE_URL"])
        XCTAssertEqual(env.secretEnv.map(\.name), ["ANTHROPIC_API_KEY"])
        XCTAssertEqual(env.secretEnv.first?.value, "sk-test-value")

        // Another adapter has no profile, so it gets nothing.
        XCTAssertTrue(try model.environment(for: .codex).profileEnv.isEmpty)
        XCTAssertTrue(try model.environment(for: .codex).secretEnv.isEmpty)

        model.removeProfile(id: "p1")
        XCTAssertFalse(model.hasSecret(profileID: "p1", name: "ANTHROPIC_API_KEY"))
        XCTAssertNil(model.settings.choice(for: .claudeCode).profileID)
    }

    /// A model whose agents point at a program that does not exist, so a check runs nothing real.
    @MainActor
    private func modelWithMissingAgents(url: URL) -> AgentModel {
        let model = AgentModel(
            store: AgentSettingsStore(url: url), secrets: InMemoryAgentSecretStore(),
            supervisor: AgentSupervisor(maxConcurrent: 1))
        model.update { settings in
            for adapter in [AgentAdapter.claudeCode, .codex] {
                settings.setChoice(AgentChoice(customPath: "/nonexistent/agent"), for: adapter)
            }
        }
        return model
    }

    @MainActor
    func testAgentsAreNotCheckedWhileAIFeaturesAreOff() async {
        let url = temporaryURL()
        defer { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }
        let model = modelWithMissingAgents(url: url)

        await model.checkAgentsIfEnabled()

        XCTAssertNil(model.probe(for: .claudeCode))
        XCTAssertNil(model.probe(for: .codex))
    }

    @MainActor
    func testAgentsAreCheckedOnceAIFeaturesAreOn() async {
        let url = temporaryURL()
        defer { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }
        let model = modelWithMissingAgents(url: url)
        model.update { $0.enabled = true }

        await model.checkAgentsIfEnabled()

        XCTAssertNotNil(model.probe(for: .claudeCode))
        XCTAssertNotNil(model.probe(for: .codex))
    }

    @MainActor
    func testThePrivacyNoticeDoesNotPointAtAHiddenPicker() {
        let notice = AgentsSettingsView.privacyNotice(agent: "Codex")

        XCTAssertTrue(notice.contains("Codex (you can choose another agent after turning this on)"))
        XCTAssertFalse(notice.contains("below"))
    }

    func testOnlyQueuedAndRunningRunsAreUnfinished() {
        XCTAssertFalse(RunState.queued.isFinished)
        XCTAssertFalse(RunState.running.isFinished)
        for state in [RunState.succeeded, .failed, .cancelled, .timedOut] {
            XCTAssertTrue(state.isFinished)
        }
    }

    /// The real Keychain, under a service of its own. Skipped where there is none to write to.
    func testTheKeychainSavesReadsReplacesAndRemovesASecret() throws {
        let keychain = AgentKeychain(service: "GitCraft.tests.\(UUID().uuidString)")
        do {
            try keychain.setSecret("sk-test-value", profileID: "p1", name: "KEY")
        } catch {
            throw XCTSkip("No Keychain to write to: \(error.localizedDescription)")
        }
        defer { try? keychain.removeSecrets(profileID: "p1") }
        XCTAssertTrue(keychain.hasSecret(profileID: "p1", name: "KEY"))
        XCTAssertEqual(try keychain.secret(profileID: "p1", name: "KEY"), "sk-test-value")

        try keychain.setSecret("sk-test-other", profileID: "p1", name: "KEY")
        XCTAssertEqual(try keychain.secret(profileID: "p1", name: "KEY"), "sk-test-other")

        // Removing one profile leaves the others, even one whose id starts the same way.
        try keychain.setSecret("sk-test-value", profileID: "p10", name: "KEY")
        defer { try? keychain.removeSecrets(profileID: "p10") }
        try keychain.removeSecrets(profileID: "p1")
        XCTAssertFalse(keychain.hasSecret(profileID: "p1", name: "KEY"))
        XCTAssertNil(try keychain.secret(profileID: "p1", name: "KEY"))
        XCTAssertTrue(keychain.hasSecret(profileID: "p10", name: "KEY"))
    }

    func testASaveThatFailsKeepsTheSecretThatWasThere() throws {
        var keychain = AgentKeychain(service: "GitCraft.tests.\(UUID().uuidString)")
        do {
            try keychain.setSecret("sk-test-value", profileID: "p1", name: "KEY")
        } catch {
            throw XCTSkip("No Keychain to write to: \(error.localizedDescription)")
        }
        let working = keychain
        defer { try? working.removeSecrets(profileID: "p1") }

        keychain.addItem = { _ in errSecNotAvailable }
        XCTAssertThrowsError(try keychain.setSecret("sk-test-other", profileID: "p1", name: "KEY"))

        XCTAssertTrue(working.hasSecret(profileID: "p1", name: "KEY"))
        XCTAssertEqual(try working.secret(profileID: "p1", name: "KEY"), "sk-test-value")
    }

    func testASaveThatCannotMoveTheNewItemIntoPlaceStillKeepsIt() throws {
        var keychain = AgentKeychain(service: "GitCraft.tests.\(UUID().uuidString)")
        do {
            try keychain.setSecret("sk-test-value", profileID: "p1", name: "KEY")
        } catch {
            throw XCTSkip("No Keychain to write to: \(error.localizedDescription)")
        }
        let working = keychain
        defer { try? working.removeSecrets(profileID: "p1") }

        keychain.updateItem = { _, _ in errSecNotAvailable }
        try keychain.setSecret("sk-test-other", profileID: "p1", name: "KEY")
        XCTAssertTrue(working.hasSecret(profileID: "p1", name: "KEY"))
        XCTAssertEqual(try working.secret(profileID: "p1", name: "KEY"), "sk-test-other")

        // The value left pending survives a further save that fails.
        keychain = working
        keychain.addItem = { _ in errSecNotAvailable }
        XCTAssertThrowsError(try keychain.setSecret("sk-test-third", profileID: "p1", name: "KEY"))
        XCTAssertEqual(try working.secret(profileID: "p1", name: "KEY"), "sk-test-other")

        // And removing the secret leaves nothing behind.
        try working.setSecret("", profileID: "p1", name: "KEY")
        XCTAssertFalse(working.hasSecret(profileID: "p1", name: "KEY"))
    }

    /// The profile editor takes any text as a name, so no name may reach another's item.
    func testReplacingASecretNeverTouchesOneWithAnotherName() throws {
        let keychain = AgentKeychain(service: "GitCraft.tests.\(UUID().uuidString)")
        do {
            try keychain.setSecret("sk-test-value", profileID: "p1", name: "KEY")
        } catch {
            throw XCTSkip("No Keychain to write to: \(error.localizedDescription)")
        }
        defer { try? keychain.removeSecrets(profileID: "p1") }
        let others = ["KEY#new", "KEY.pending", "KEY/new"]
        for name in others {
            try keychain.setSecret("sk-test-\(name)", profileID: "p1", name: name)
        }

        try keychain.setSecret("sk-test-other", profileID: "p1", name: "KEY")
        for name in others {
            XCTAssertEqual(try keychain.secret(profileID: "p1", name: name), "sk-test-\(name)", name)
        }
        try keychain.setSecret("", profileID: "p1", name: "KEY")
        XCTAssertFalse(keychain.hasSecret(profileID: "p1", name: "KEY"))
        for name in others {
            XCTAssertTrue(keychain.hasSecret(profileID: "p1", name: name), name)
        }
    }

    func testAskingWhetherASecretIsSavedDoesNotNeedItsValue() throws {
        let secrets = InMemoryAgentSecretStore()
        XCTAssertFalse(secrets.hasSecret(profileID: "p1", name: "KEY"))
        try secrets.setSecret("sk-test-value", profileID: "p1", name: "KEY")
        XCTAssertTrue(secrets.hasSecret(profileID: "p1", name: "KEY"))
        try secrets.setSecret("", profileID: "p1", name: "KEY")
        XCTAssertFalse(secrets.hasSecret(profileID: "p1", name: "KEY"))
    }

    @MainActor
    func testKeychainFailuresStopARunAndKeepTheProfile() throws {
        let url = temporaryURL()
        defer { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }
        let model = AgentModel(
            store: AgentSettingsStore(url: url), secrets: DeniedSecretStore(),
            supervisor: AgentSupervisor(maxConcurrent: 1))
        model.update { settings in
            settings.profiles = [
                AgentProfile(
                    id: "p1", name: "Proxy",
                    variables: [AgentProfileVariable(name: "ANTHROPIC_API_KEY", isSecret: true)])
            ]
            var choice = settings.choice(for: .claudeCode)
            choice.profileID = "p1"
            settings.setChoice(choice, for: .claudeCode)
        }
        // A key that exists but cannot be read is an error, not an agent run without it.
        XCTAssertThrowsError(try model.environment(for: .claudeCode))
        // A failed delete reports false and leaves the profile for a retry.
        XCTAssertFalse(model.setSecret("", profileID: "p1", name: "ANTHROPIC_API_KEY"))
        model.removeProfile(id: "p1")
        XCTAssertEqual(model.settings.profiles.count, 1)
        XCTAssertNotNil(model.settingsError)
    }
}
