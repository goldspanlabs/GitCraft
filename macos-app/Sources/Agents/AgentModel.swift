import Combine
import Foundation

/// A saved secret that could not be read, naming its variable.
struct AgentSecretUnreadable: Error, LocalizedError {
    let name: String
    let underlying: Error
    var errorDescription: String? {
        "Could not read \(name) from the Keychain, so the agent was not started. \(underlying.localizedDescription)"
    }
}

extension RunState {
    var isFinished: Bool {
        switch self {
        case .queued, .running: return false
        case .succeeded, .failed, .cancelled, .timedOut: return true
        }
    }
}

/// The app's side of the agent foundation: the settings, what was found on this computer, and
/// the Rust supervisor that runs agents. Git is never reached from here; the supervisor only
/// runs the agent programs the person chose.
@MainActor
final class AgentModel: ObservableObject {
    private static var instance: AgentModel?
    static var shared: AgentModel {
        if let instance { return instance }
        let stores = launchStores()
        let model = AgentModel(store: stores.settings, secrets: stores.secrets)
        instance = model
        return model
    }

    /// Where settings and secrets are kept. UI tests pass `-UITestAgentSettings <file>` with a
    /// settings file of their own, whose custom paths point at stand-in programs, so a test
    /// never touches the person's settings or Keychain. Normal launches never set this key.
    nonisolated static func launchStores(
        _ defaults: UserDefaults = .standard
    ) -> (settings: AgentSettingsStore, secrets: AgentSecretStore) {
        guard let path = defaults.string(forKey: "UITestAgentSettings") else {
            return (AgentSettingsStore(), AgentKeychain())
        }
        return (AgentSettingsStore(url: URL(fileURLWithPath: path)), InMemoryAgentSecretStore())
    }

    /// Stops every agent the app started. Used when the app quits, and it does nothing if
    /// AI features were never used, so quitting does not create the model just to stop it.
    static func shutdownIfStarted() {
        instance?.shutdown()
    }

    @Published private(set) var settings: AgentSettings
    /// The latest probe per adapter, by `AgentSettings.key(for:)`.
    @Published private(set) var probes: [String: AgentProbe] = [:]
    @Published private(set) var probing: Set<String> = []
    @Published private(set) var settingsError: String?

    private let store: AgentSettingsStore
    private let secrets: AgentSecretStore
    private let supervisor: AgentSupervisor
    private var probeTasks: [String: Task<Void, Never>] = [:]
    /// What each stored probe was made from, so a probe is dropped when its inputs change.
    private var probeInputsUsed: [String: ProbeInputs] = [:]

    private struct ProbeInputs: Equatable {
        var customPath: String?
        var plain: [String]
        var secretNames: [String]
    }

    init(
        store: AgentSettingsStore = AgentSettingsStore(),
        secrets: AgentSecretStore = AgentKeychain(),
        supervisor: AgentSupervisor = AgentSupervisor(maxConcurrent: 2)
    ) {
        self.store = store
        self.secrets = secrets
        self.supervisor = supervisor
        self.settings = store.load()
    }

    // MARK: Settings

    var isEnabled: Bool { settings.enabled }

    func update(_ change: (inout AgentSettings) -> Void) {
        var next = settings
        change(&next)
        guard next != settings else { return }
        settings = next
        invalidateStaleProbes()
        do {
            try store.save(next)
            settingsError = nil
        } catch {
            settingsError = "Could not save the agent settings: \(error.localizedDescription)"
        }
    }

    /// Saves a secret to the Keychain, or removes it when `value` is empty. Returns whether that
    /// worked. On failure the error is shown, and the caller keeps the variable it was
    /// changing, so no credential is left behind with nothing to retry from.
    @discardableResult
    func setSecret(_ value: String, profileID: String, name: String) -> Bool {
        do {
            try secrets.setSecret(value, profileID: profileID, name: name)
            invalidateStaleProbes()
            settingsError = nil
            return true
        } catch {
            settingsError = "Could not change the Keychain: \(error.localizedDescription)"
            return false
        }
    }

    func hasSecret(profileID: String, name: String) -> Bool {
        secrets.hasSecret(profileID: profileID, name: name)
    }

    /// Removes a profile and its Keychain items. If the Keychain cannot be cleared, the profile
    /// stays, so the person can try again, and the error is shown.
    func removeProfile(id: String) {
        do {
            try secrets.removeSecrets(profileID: id)
        } catch {
            settingsError = "Could not remove the profile's secrets from the Keychain: \(error.localizedDescription)"
            return
        }
        update { settings in
            settings.profiles.removeAll { $0.id == id }
            for (key, var choice) in settings.choices where choice.profileID == id {
                choice.profileID = nil
                settings.choices[key] = choice
            }
        }
    }

    /// The environment for an adapter's profile: plain variables, and secrets read from the
    /// Keychain now. Secrets go to the core with the run and are not kept. A secret that cannot
    /// be read (access denied, locked Keychain) is an error, so the run does not start without
    /// the credentials that were chosen.
    func environment(for adapter: AgentAdapter) throws -> (profileEnv: [EnvVar], secretEnv: [EnvVar]) {
        guard let profile = settings.profile(id: settings.choice(for: adapter).profileID) else {
            return ([], [])
        }
        var plain: [EnvVar] = []
        var secret: [EnvVar] = []
        for variable in profile.variables where !variable.name.isEmpty {
            if variable.isSecret {
                do {
                    if let value = try secrets.secret(profileID: profile.id, name: variable.name) {
                        secret.append(EnvVar(name: variable.name, value: value))
                    }
                } catch {
                    throw AgentSecretUnreadable(name: variable.name, underlying: error)
                }
            } else {
                plain.append(EnvVar(name: variable.name, value: variable.value))
            }
        }
        return (plain, secret)
    }

    private func plainEnvironment(for adapter: AgentAdapter) -> [EnvVar] {
        guard let profile = settings.profile(id: settings.choice(for: adapter).profileID) else { return [] }
        return profile.variables
            .filter { !$0.isSecret && !$0.name.isEmpty }
            .map { EnvVar(name: $0.name, value: $0.value) }
    }

    private func savedSecretNames(for adapter: AgentAdapter) -> [String] {
        guard let profile = settings.profile(id: settings.choice(for: adapter).profileID) else { return [] }
        return profile.variables
            .filter { $0.isSecret && hasSecret(profileID: profile.id, name: $0.name) }
            .map(\.name)
    }

    // MARK: Finding and checking agents

    func probe(for adapter: AgentAdapter) -> AgentProbe? {
        probes[AgentSettings.key(for: adapter)]
    }

    private static let adapters: [AgentAdapter] = [.claudeCode, .codex]

    private func probeInputs(for adapter: AgentAdapter) -> ProbeInputs {
        ProbeInputs(
            customPath: settings.choice(for: adapter).customPath,
            plain: plainEnvironment(for: adapter).map { "\($0.name)=\($0.value)" },
            secretNames: savedSecretNames(for: adapter))
    }

    /// Forgets a probe when the path or profile it was made with has changed, so a run never
    /// uses a program that is no longer the one chosen.
    private func invalidateStaleProbes() {
        for adapter in Self.adapters {
            let key = AgentSettings.key(for: adapter)
            if probes[key] != nil, probeInputsUsed[key] != probeInputs(for: adapter) {
                probes[key] = nil
                probeInputsUsed[key] = nil
            }
        }
    }

    /// Checks each agent that has not been checked, for the settings pane. Nothing is run while
    /// AI features are off.
    func checkAgentsIfEnabled() async {
        guard settings.enabled else { return }
        // Both at once, so a slow check of one agent does not hold up the other.
        await withTaskGroup(of: Void.self) { group in
            for adapter in Self.adapters where probe(for: adapter) == nil {
                group.addTask { await self.recheck(adapter) }
            }
        }
    }

    /// Looks for the program and asks it whether it is signed in. This runs the program, so it
    /// is only done when the person opens the pane, changes the choice, or asks to re-check.
    /// A check already under way is waited for, not skipped. When this returns, the stored probe
    /// matches the current choice.
    func recheck(_ adapter: AgentAdapter) async {
        let key = AgentSettings.key(for: adapter)
        while true {
            if let running = probeTasks[key] {
                await running.value
            } else {
                let inputs = probeInputs(for: adapter)
                let choice = settings.choice(for: adapter)
                let plain = plainEnvironment(for: adapter)
                // Only the names of saved secrets go to a probe. Their values are not needed to
                // check sign-in, so they are not read from the Keychain here.
                let names = savedSecretNames(for: adapter)
                probing.insert(key)
                let task = Task { [weak self] in
                    let found = await Task.detached(priority: .userInitiated) {
                        probeAgent(
                            adapter: adapter,
                            customPath: choice.customPath,
                            profileEnv: plain,
                            secretNames: names)
                    }.value
                    guard let self else { return }
                    self.probeTasks[key] = nil
                    self.probing.remove(key)
                    // The choice may have changed while this ran. Then the result is dropped.
                    if self.probeInputs(for: adapter) == inputs {
                        self.probes[key] = found
                        self.probeInputsUsed[key] = inputs
                    }
                }
                probeTasks[key] = task
                await task.value
            }
            if probes[key] != nil { return }
        }
    }

    /// The probe for `adapter`, made now if there is none that matches the current choice.
    func ensureProbe(for adapter: AgentAdapter) async -> AgentProbe? {
        if probe(for: adapter) == nil { await recheck(adapter) }
        return probe(for: adapter)
    }

    /// Stores a precomputed probe matching the current choice. If the choice or profile
    /// environment later changes, `invalidateStaleProbes()` clears it as usual.
    func seedProbe(_ probe: AgentProbe) {
        let key = AgentSettings.key(for: probe.adapter)
        probes[key] = probe
        probeInputsUsed[key] = probeInputs(for: probe.adapter)
    }

    // MARK: Runs

    /// The model and effort the saved tier runs, using what the last check listed.
    func modelSetting(for adapter: AgentAdapter) -> AgentModelSetting {
        resolveAgentModel(
            adapter: adapter, tier: settings.choice(for: adapter).modelTier,
            available: probe(for: adapter)?.models ?? [])
    }

    func startRun(_ request: RunRequest) throws -> String {
        try supervisor.startRun(request: request)
    }

    func cancelRun(_ id: String) {
        supervisor.cancel(runId: id)
    }

    func snapshot(_ id: String) -> RunSnapshot? {
        supervisor.snapshot(runId: id)
    }

    func events(_ id: String, after seq: UInt64) -> [RunEvent] {
        supervisor.pollEvents(runId: id, afterSeq: seq)
    }

    /// Polls a run until it ends, passing it each new snapshot. The core is polled rather than
    /// calling back, like the rest of the app. Cancelling the task cancels the run.
    func finish(
        _ id: String,
        interval: Duration = .milliseconds(250),
        onUpdate: (RunSnapshot) -> Void = { _ in }
    ) async -> RunSnapshot? {
        var cancelled = false
        while true {
            if Task.isCancelled && !cancelled {
                cancelled = true
                supervisor.cancel(runId: id)
            }
            guard let snapshot = supervisor.snapshot(runId: id) else { return nil }
            onUpdate(snapshot)
            if snapshot.state.isFinished { return snapshot }
            if cancelled {
                // A cancelled task's own sleep ends at once, which would make this loop spin
                // while the core stops the run. A sleep in a fresh task keeps the pace.
                await Task.detached { try? await Task.sleep(for: interval) }.value
            } else {
                try? await Task.sleep(for: interval)
            }
        }
    }

    /// Stops every agent run and returns once their programs have ended.
    func stopRuns() {
        supervisor.shutdown()
    }

    func shutdown() {
        // A sign-in or version check that is still running is stopped too, so it does not
        // outlive the app.
        stopAgentProbes()
        supervisor.shutdown()
    }
}
