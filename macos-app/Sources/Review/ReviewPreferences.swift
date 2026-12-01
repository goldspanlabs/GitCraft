import Foundation

/// The base last chosen for each branch's review, per repository.
struct ReviewPreferences {
    static let basesKey = "reviewBases"

    /// The folder of the repository's main checkout, which all its worktrees share.
    let repository: String
    var defaults: UserDefaults = .standard

    func base(for branch: ReviewRefChoice) -> ReviewRefChoice? {
        guard let saved = bases[key(for: branch)], saved.count == 2,
              let kind = Self.kind(named: saved[0])
        else { return nil }
        return ReviewRefChoice(name: saved[1], kind: kind)
    }

    func remember(base: ReviewRefChoice, for branch: ReviewRefChoice) {
        var all = bases
        all[key(for: branch)] = [Self.name(of: base.kind), base.name]
        defaults.set(all, forKey: Self.basesKey)
    }

    /// The base a new review starts with: the remembered one, else the suggested one, and
    /// neither unless it can still be chosen.
    static func initialBase(
        remembered: ReviewRefChoice?, candidates: [ReviewBaseCandidate], suggested: ReviewRefChoice?
    ) -> ReviewRefChoice? {
        [remembered, suggested].compactMap { $0 }.first { choice in
            candidates.contains { $0.choice == choice && $0.disabledReason == nil }
        }
    }

    static func name(of kind: ReviewRefKind) -> String {
        switch kind {
        case .local: return "local"
        case .remote: return "remote"
        case .tag: return "tag"
        }
    }

    private static func kind(named name: String) -> ReviewRefKind? {
        [ReviewRefKind.local, .remote, .tag].first { Self.name(of: $0) == name }
    }

    private var bases: [String: [String]] {
        defaults.dictionary(forKey: Self.basesKey) as? [String: [String]] ?? [:]
    }

    /// A line break can be in neither a ref name nor, in practice, a folder's path.
    private func key(for branch: ReviewRefChoice) -> String {
        [repository, Self.name(of: branch.kind), branch.name].joined(separator: "\n")
    }
}
