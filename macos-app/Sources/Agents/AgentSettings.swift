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
    /// A tier saved by name. It decides the model and effort when a run starts.
    var tier: String?

    /// The saved tier. Balance when there is none or this version doesn't know it.
    var modelTier: AgentModelTier {
        get { AgentModelTier.allChoices.first { $0.savedName == tier } ?? .balance }
        set { tier = newValue.savedName }
    }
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
    var commitMessagePresetID = "imperative"
    /// The person's own instruction, used when the style is `customPresetID`.
    var customPrompt = ""

    /// The style that sends `customPrompt` instead of a built-in one.
    static let customPresetID = "custom"

    /// What the agent is asked, for the chosen style or `presetID`. A style that no longer
    /// exists, or an empty custom prompt, gives the default.
    func instruction(presetID: String?) -> String {
        let id = presetID ?? commitMessagePresetID
        let custom = customPrompt.trimmingCharacters(in: .whitespacesAndNewlines)
        if id == AgentSettings.customPresetID, !custom.isEmpty { return custom }
        let presets = commitMessagePresets()
        return (presets.first { $0.id == id } ?? presets.first)?.instruction ?? ""
    }

    /// The adapter used for reviews, as a raw name. Its own choice, whatever writes commit
    /// messages.
    var reviewAdapter = AgentSettings.claudeKey
    /// The effort last used for a review, as a tier's saved name.
    var reviewTier: String?
    /// Set once the person has seen the notice about what a review lets the agent read.
    var reviewPrivacyNoticeAcknowledged = false

    var reviewAgent: AgentAdapter { AgentSettings.adapter(forKey: reviewAdapter) }

    /// The effort a new review starts at. The review agent's own until one has been used.
    var reviewEffort: AgentModelTier {
        get {
            AgentModelTier.allChoices.first { $0.savedName == reviewTier }
                ?? choice(for: reviewAgent).modelTier
        }
        set { reviewTier = newValue.savedName }
    }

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

extension AgentSettings {
    /// A setting added in a later release is missing from an older file, and takes its default.
    /// Without this the whole file would fail to load.
    init(from decoder: Decoder) throws {
        self.init()
        let values = try decoder.container(keyedBy: CodingKeys.self)
        func read<T: Decodable>(_ key: CodingKeys, into value: inout T) throws {
            value = try values.decodeIfPresent(T.self, forKey: key) ?? value
        }
        try read(.version, into: &version)
        try read(.enabled, into: &enabled)
        try read(.privacyNoticeAcknowledged, into: &privacyNoticeAcknowledged)
        try read(.choices, into: &choices)
        try read(.profiles, into: &profiles)
        try read(.commitMessageAdapter, into: &commitMessageAdapter)
        try read(.commitMessagePresetID, into: &commitMessagePresetID)
        try read(.customPrompt, into: &customPrompt)
        try read(.reviewAdapter, into: &reviewAdapter)
        reviewTier = try values.decodeIfPresent(String.self, forKey: .reviewTier)
        try read(.reviewPrivacyNoticeAcknowledged, into: &reviewPrivacyNoticeAcknowledged)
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
