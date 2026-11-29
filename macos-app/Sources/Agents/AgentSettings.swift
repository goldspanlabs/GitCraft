import Foundation

/// One environment variable in an agent profile. Plain values live in `agents.json`. A secret
/// keeps only its name there; the value is in the Keychain (see `AgentSecretStore`).
struct AgentProfileVariable: Codable, Equatable, Identifiable {
    var name: String
    var value: String
    var isSecret: Bool

    var id: String { name }

    private enum CodingKeys: String, CodingKey { case name, value, isSecret }

    init(name: String, value: String = "", isSecret: Bool = false) {
        self.name = name
        self.value = value
        self.isSecret = isSecret
    }

    /// A secret's value is never written, whatever the caller set.
    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(name, forKey: .name)
        try container.encode(isSecret ? "" : value, forKey: .value)
        try container.encode(isSecret, forKey: .isSecret)
    }
}

/// Environment an agent runs with, for example a proxy endpoint and key.
struct AgentProfile: Codable, Equatable, Identifiable {
    var id: String
    var name: String
    var variables: [AgentProfileVariable]

    init(id: String = UUID().uuidString, name: String, variables: [AgentProfileVariable] = []) {
        self.id = id
        self.name = name
        self.variables = variables
    }
}

/// What the person chose for one agent program.
struct AgentChoice: Codable, Equatable {
    var customPath: String?
    var profileID: String?
    var model: String?
    var effort: String?
}

/// The Agents settings. Stored as JSON in Application Support. It holds no secret values.
struct AgentSettings: Codable, Equatable {
    static let currentVersion = 1

    var version = AgentSettings.currentVersion
    /// AI features are off until the person turns them on.
    var enabled = false
    /// Set once the person has seen the notice about what is sent to the agent.
    var privacyNoticeAcknowledged = false
    /// Keyed by the adapter's raw name: "claudeCode" or "codex".
    var choices: [String: AgentChoice] = [:]
    var profiles: [AgentProfile] = []
    /// The adapter used for commit messages, as a raw name.
    var commitMessageAdapter = AgentSettings.claudeKey
    var commitMessagePresetID = "conventional"

    static let claudeKey = "claudeCode"
    static let codexKey = "codex"

    func choice(for adapter: AgentAdapter) -> AgentChoice {
        choices[AgentSettings.key(for: adapter)] ?? AgentChoice()
    }

    mutating func setChoice(_ choice: AgentChoice, for adapter: AgentAdapter) {
        choices[AgentSettings.key(for: adapter)] = choice
    }

    func profile(id: String?) -> AgentProfile? {
        guard let id else { return nil }
        return profiles.first { $0.id == id }
    }

    static func key(for adapter: AgentAdapter) -> String {
        switch adapter {
        case .claudeCode: return claudeKey
        case .codex: return codexKey
        }
    }

    static func adapter(forKey key: String) -> AgentAdapter {
        key == codexKey ? .codex : .claudeCode
    }
}

/// Loads and saves `AgentSettings`. A missing, unreadable, or newer-version file gives the
/// defaults, and nothing is overwritten until the person changes a setting.
struct AgentSettingsStore {
    let url: URL

    init(url: URL = AgentSettingsStore.defaultURL()) {
        self.url = url
    }

    static func defaultURL() -> URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? FileManager.default.temporaryDirectory
        return base.appendingPathComponent("GitCraft", isDirectory: true)
            .appendingPathComponent("agents.json")
    }

    func load() -> AgentSettings {
        guard let data = try? Data(contentsOf: url),
              let settings = try? JSONDecoder().decode(AgentSettings.self, from: data),
              settings.version <= AgentSettings.currentVersion
        else { return AgentSettings() }
        return settings
    }

    func save(_ settings: AgentSettings) throws {
        try FileManager.default.createDirectory(
            at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]
        try encoder.encode(settings).write(to: url, options: .atomic)
        // Only the person should read it, even though it holds no secret values.
        try? FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
    }
}
