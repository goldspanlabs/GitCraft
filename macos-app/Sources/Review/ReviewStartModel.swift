import Foundation

/// The rules of the review start sheet: what it starts with, why a review cannot be created
/// yet, what to point out, and what is saved. No agent is run.
@MainActor
final class ReviewStartModel: ObservableObject {
    typealias Planner = @Sendable (_ branch: ReviewRefChoice, _ base: ReviewRefChoice) throws -> ReviewPlan

    enum Blocker: Equatable {
        case loading
        case noBase
        case plan(ReviewPlanProblem)
        case aiOff
        case checkingAgent
        case agent(String)
    }

    let branch: ReviewRefChoice

    @Published private(set) var candidates: [ReviewBaseCandidate] = []
    @Published private(set) var base: ReviewRefChoice?
    @Published private(set) var plan: ReviewPlan?
    @Published var effort: AgentModelTier
    @Published private(set) var isLoading = true
    @Published private(set) var isCreating = false
    /// What the core said when reading the repository or creating the review failed.
    @Published private(set) var failure: String?
    @Published private var existingBases: [String] = []

    private let session: RepoSession
    private let agents: AgentModel
    private let preferences: ReviewPreferences
    private let planner: Planner
    /// Counts the bases chosen, so that only the latest one's plan is shown.
    private var choice = 0

    init(
        session: RepoSession, repository: String, branch: ReviewRefChoice, agents: AgentModel,
        defaults: UserDefaults = .standard, planner: Planner? = nil
    ) {
        self.session = session
        self.branch = branch
        self.agents = agents
        self.preferences = ReviewPreferences(repository: repository, defaults: defaults)
        self.planner = planner ?? { try session.planReview(branch: $0, base: $1) }
        self.effort = agents.settings.reviewEffort
    }

    var adapter: AgentAdapter { agents.settings.reviewAgent }

    private var agentName: String { agentDisplayName(adapter: adapter) }

    /// Reads what can be chosen as the base, and chooses the one to start with.
    func load() async {
        let session = self.session
        let branch = self.branch
        isLoading = true
        failure = nil
        do {
            let (candidates, suggested, reviews) = try await Task.detached {
                (
                    try session.reviewBaseCandidates(branch: branch),
                    try session.defaultReviewBase(branch: branch),
                    // Only used for a note, so a list that cannot be read stops nothing.
                    (try? session.listReviews()) ?? []
                )
            }.value
            self.candidates = candidates
            var seen = Set<String>()
            existingBases = reviews
                .filter { $0.branch == branch.name && $0.state == .active }
                .map { Self.shortName($0.baseRef) }
                .filter { seen.insert($0).inserted }
            // From here the bases can be chosen, and a slow plan for the first one must not
            // hold back another.
            isLoading = false
            if let initial = ReviewPreferences.initialBase(
                remembered: preferences.base(for: branch), candidates: candidates, suggested: suggested)
            {
                await choose(initial)
            }
        } catch {
            isLoading = false
            failure = error.displayMessage
        }
    }

    func choose(_ base: ReviewRefChoice) async {
        choice += 1
        let asked = choice
        self.base = base
        plan = nil
        failure = nil
        let planner = self.planner
        let branch = self.branch
        do {
            let plan = try await Task.detached { try planner(branch, base) }.value
            guard asked == choice else { return }
            self.plan = plan
        } catch {
            guard asked == choice else { return }
            failure = error.displayMessage
        }
    }

    /// Checks the review agent, if it has not been checked as it is now set up.
    func checkAgent() async {
        guard agents.isEnabled else { return }
        _ = await agents.ensureProbe(for: adapter)
        objectWillChange.send()
    }

    /// Why the review cannot be created yet, or nil.
    var blocker: Blocker? {
        if isLoading { return .loading }
        if base == nil { return .noBase }
        guard let plan else { return failure == nil ? .loading : .noBase }
        if let problem = plan.problem { return .plan(problem) }
        if !agents.isEnabled { return .aiOff }
        guard let probe = agents.probe(for: adapter) else { return .checkingAgent }
        return Self.agentProblem(probe: probe, agent: agentName).map(Blocker.agent)
    }

    /// The blocker in words. Nil while reading, and when the failure says why.
    var blockerText: String? {
        switch blocker {
        case nil, .loading: return nil
        case .noBase: return failure == nil ? "Choose a base." : nil
        case .plan(.noCommits): return "There are no commits to review."
        case .plan(.noChanges): return "There are no changes to review."
        case .plan(.unrelatedHistory): return "These branches share no history."
        case .aiOff: return "Turn on AI features in Settings ▸ Agents to review a branch."
        case .checkingAgent: return "Checking \(agentName)…"
        case let .agent(problem): return problem
        }
    }

    /// Why the agent that was checked cannot run a review, or nil.
    nonisolated static func agentProblem(probe: AgentProbe, agent: String) -> String? {
        if probe.binaryPath == nil { return "\(agent) was not found. Set it up in Settings ▸ Agents." }
        switch probe.auth {
        case .ready, .configuredByProfile:
            return nil
        case .signedOut:
            return "\(agent) is signed out. Sign in, then press Re-check in Settings ▸ Agents."
        case .cannotTell, .none:
            return "Can't tell whether \(agent) is signed in. Check it in Settings ▸ Agents."
        }
    }

    /// What there is to review, once it is known and there is something.
    var summary: String? {
        guard let plan, plan.problem == nil else { return nil }
        func count(_ number: UInt32, _ noun: String) -> String {
            "\(number) \(noun)\(number == 1 ? "" : "s")"
        }
        return [
            count(plan.commitCount, "commit"), count(plan.filesChanged, "file"),
            "+\(plan.additions) −\(plan.deletions)",
        ].joined(separator: " · ")
    }

    var notes: [String] {
        var notes: [String] = []
        if let plan, plan.problem == nil, plan.sizeLevel != .normal {
            notes.append("This is a large diff, so the review may take longer and miss things.")
        }
        notes += existingBases.map { "This branch already has a review against \($0)." }
        return notes
    }

    var needsSizeConfirmation: Bool { plan?.sizeLevel == .veryLarge }

    var needsPrivacyNotice: Bool { !agents.settings.reviewPrivacyNoticeAcknowledged }

    var privacyNotice: String {
        "To review a branch, GitCraft runs \(agentName) on a separate copy of it. The agent can read every file in that copy, not only the changes, and what it reads goes to its provider or gateway under your own account or key."
    }

    func acknowledgePrivacyNotice() {
        objectWillChange.send()
        agents.update { $0.reviewPrivacyNoticeAcknowledged = true }
    }

    var settings: ReviewSettings {
        let adapter = self.adapter
        let setting = resolveAgentModel(
            adapter: adapter, tier: effort, available: agents.probe(for: adapter)?.models ?? [])
        let depth: ReviewDepth
        switch effort {
        case .efficiency: depth = .quick
        case .balance: depth = .standard
        case .intelligence: depth = .thorough
        }
        return ReviewSettings(
            agent: ReviewAgent(
                adapter: Self.coreName(of: adapter),
                profileId: agents.settings.choice(for: adapter).profileID,
                model: setting.model, effort: setting.effort, depth: depth),
            focus: ReviewFocusToggles(security: false, tests: false, api: false, scope: false),
            contextText: "")
    }

    /// Saves the review and its diff, and remembers the base and effort. Nil if it is blocked,
    /// the notice has not been acknowledged, or the core refused, which sets `failure`.
    func create() async -> Review? {
        guard blocker == nil, !isCreating, !needsPrivacyNotice else { return nil }
        isCreating = true
        failure = nil
        defer { isCreating = false }
        // The agent's setup may have changed since the last check, which drops its result.
        await checkAgent()
        // The plan on screen is what was agreed to, so only its commits are saved.
        guard blocker == nil, let base, let shown = plan else { return nil }
        let session = self.session
        let branch = self.branch
        let settings = self.settings
        let effort = self.effort
        do {
            let review = try await Task.detached {
                try session.createConfirmedReview(
                    branch: branch, base: base, settings: settings,
                    headOid: shown.headOid, baseOid: shown.baseOid)
            }.value
            preferences.remember(base: base, for: branch)
            agents.update { $0.reviewEffort = effort }
            return review
        } catch {
            let message = error.displayMessage
            // The branch or base may have moved, so the changes are read again. Creating
            // then asks whatever the new ones call for.
            await choose(base)
            failure = message
            return nil
        }
    }

    /// The core's name for an adapter in a saved review.
    nonisolated static func coreName(of adapter: AgentAdapter) -> String {
        switch adapter {
        case .claudeCode: return "claude_code"
        case .codex: return "codex"
        }
    }

    /// A branch or tag's name without its `refs/` prefix.
    nonisolated static func shortName(_ ref: String) -> String {
        for prefix in ["refs/heads/", "refs/remotes/", "refs/tags/"] where ref.hasPrefix(prefix) {
            return String(ref.dropFirst(prefix.count))
        }
        return ref
    }
}
