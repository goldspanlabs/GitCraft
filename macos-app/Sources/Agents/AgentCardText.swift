import Foundation

/// Which entry of a card's Model popup is selected.
enum AgentModelSelection: Hashable {
    /// The agent's own default.
    case standard
    case preset(String)
    /// A name typed by the person.
    case custom

    /// `choseCustom` is true once the person picked Custom… or typed in its field, so that a
    /// name which happens to spell a preset doesn't take the field away mid-word.
    static func of(model: String?, presets: [String], choseCustom: Bool) -> AgentModelSelection {
        if choseCustom { return .custom }
        guard let model, !model.isEmpty else { return .standard }
        return presets.contains(model) ? .preset(model) : .custom
    }
}

/// What an agent's card says about the program it runs.
enum AgentProgram {
    /// The Program row is only shown when there is something to look at or change.
    static func showsRow(probe: AgentProbe?, customPath: String?) -> Bool {
        if customPath != nil { return true }
        guard let probe else { return false }
        return probe.binaryPath == nil || probe.problem != nil
    }

    static func shortPath(_ path: String, home: String) -> String {
        path.hasPrefix(home + "/") ? "~" + path.dropFirst(home.count) : path
    }

    /// The number in what `--version` printed, or all of it when there is none.
    static func shortVersion(_ version: String) -> String {
        guard let range = version.range(of: #"\d+(\.\d+)+"#, options: .regularExpression) else { return version }
        return String(version[range])
    }

    /// The full path, version and how it was found, for the status's hover text.
    static func detail(probe: AgentProbe?) -> String? {
        guard let probe, let path = probe.binaryPath else { return nil }
        let found = probe.foundVia.map { AgentBadge.found(via: $0) }
        return [path, probe.version, found].compactMap { $0 }.joined(separator: "\n")
    }

    /// What went wrong, if anything. How a working agent is signed in is not said.
    static func messages(probe: AgentProbe?) -> [String] {
        guard let probe else { return [] }
        let signInUnsettled = probe.auth == .signedOut || probe.auth == .cannotTell
        return [probe.problem, signInUnsettled ? probe.authDetail : nil].compactMap { $0 }
    }
}
