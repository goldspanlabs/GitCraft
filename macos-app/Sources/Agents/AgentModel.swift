import Foundation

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
    static let shared = AgentModel()

    @Published private(set) var settings: AgentSettings
    /// The latest probe per adapter, by `AgentSettings.key(for:)`.
    @Published private(set) var probes: [String: AgentProbe] = [:]
    @Published private(set) var probing: Set<String> = []
    @Published private(set) var settingsError: String?

    private let store: AgentSettingsStore
    private let secrets: AgentSecretStore
    private let supervisor: AgentSupervisor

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
        do {
            try store.save(next)
            settingsError = nil
        } catch {
            settingsError = "Could not save the agent settings: \(error.localizedDescription)"
        }
    }

    func setSecret(_ value: String, profileID: String, name: String) {
        do {
            try secrets.setSecret(value, profileID: profileID, name: name)
            settingsError = nil
        } catch {
            settingsError = "Could not save to the Keychain: \(error.localizedDescription)"
        }
    }

    func hasSecret(profileID: String, name: String) -> Bool {
        secrets.secret(profileID: profileID, name: name) != nil
    }

    func removeProfile(id: String) {
        try? secrets.removeSecrets(profileID: id)
        update { settings in
            settings.profiles.removeAll { $0.id == id }
            for (key, var choice) in settings.choices where choice.profileID == id {
                choice.profileID = nil
                settings.choices[key] = choice
            }
        }
    }

    /// The environment for an adapter's profile: plain variables, and secrets read from the
    /// Keychain now. Secrets go to the core with the run and are not kept.
    func environment(for adapter: AgentAdapter) -> (profileEnv: [EnvVar], secretEnv: [EnvVar]) {
        guard let profile = settings.profile(id: settings.choice(for: adapter).profileID) else {
            return ([], [])
        }
        var plain: [EnvVar] = []
        var secret: [EnvVar] = []
        for variable in profile.variables where !variable.name.isEmpty {
            if variable.isSecret {
                if let value = secrets.secret(profileID: profile.id, name: variable.name) {
                    secret.append(EnvVar(name: variable.name, value: value))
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

    /// Looks for the program and asks it whether it is signed in. This runs the program, so it
    /// is only done when the person opens the pane or asks to re-check, never in the background.
    func recheck(_ adapter: AgentAdapter) async {
        let key = AgentSettings.key(for: adapter)
        guard !probing.contains(key) else { return }
        probing.insert(key)
        defer { probing.remove(key) }
        let choice = settings.choice(for: adapter)
        // Only the names of saved secrets go to a probe. Their values are not needed to check
        // sign-in, so they are not read from the Keychain here.
        let plain = plainEnvironment(for: adapter)
        let names = savedSecretNames(for: adapter)
        let found = await Task.detached(priority: .userInitiated) {
            probeAgent(
                adapter: adapter,
                customPath: choice.customPath,
                profileEnv: plain,
                secretNames: names)
        }.value
        probes[key] = found
    }

    // MARK: Runs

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
        while true {
            if Task.isCancelled {
                supervisor.cancel(runId: id)
            }
            guard let snapshot = supervisor.snapshot(runId: id) else { return nil }
            onUpdate(snapshot)
            if snapshot.state.isFinished { return snapshot }
            try? await Task.sleep(for: interval)
        }
    }

    func shutdown() {
        supervisor.shutdown()
    }
}
