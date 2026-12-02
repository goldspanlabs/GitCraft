import XCTest
@testable import GitCraft

/// Holds one base's plan back until it is released.
private final class PlanGate: @unchecked Sendable {
    let started = DispatchSemaphore(value: 0)
    let release = DispatchSemaphore(value: 0)
}

@MainActor
final class ReviewStartModelTests: XCTestCase {
    private var root: URL!
    private var repo: URL!
    private var session: RepoSession!
    private let suite = "review-start-\(UUID().uuidString)"
    private var defaults: UserDefaults!

    private let topic = ReviewRefChoice(name: "topic", kind: .local)
    private let main = ReviewRefChoice(name: "main", kind: .local)
    private let older = ReviewRefChoice(name: "older", kind: .local)

    private static let repoTemplate = CachedRepoTemplate("review-start-repo") { url in
        try makeTestRepository(at: url)
        try git(["branch", "older"], in: url)
        try "alpha\n".write(to: url.appendingPathComponent("a.txt"), atomically: true, encoding: .utf8)
        try git(["add", "a.txt"], in: url)
        try git(["commit", "-m", "a.txt"], in: url)
        try git(["switch", "-c", "topic"], in: url)
        try "bravo\n".write(to: url.appendingPathComponent("b.txt"), atomically: true, encoding: .utf8)
        try git(["add", "b.txt"], in: url)
        try git(["commit", "-m", "b.txt"], in: url)
        try git(["switch", "main"], in: url)
    }

    /// `topic` is one commit ahead of `main`, which is one ahead of `older`.
    override func setUpWithError() throws {
        root = temporaryFolderURL("review-start")
        repo = try Self.repoTemplate.clone(to: root.appendingPathComponent("repo", isDirectory: true))
        session = try RepoSession(path: repo.path)
        defaults = UserDefaults(suiteName: suite)
    }

    override func tearDownWithError() throws {
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: root)
    }

    private func commit(_ name: String, _ text: String) throws {
        try text.write(to: repo.appendingPathComponent(name), atomically: true, encoding: .utf8)
        try git(["add", name], in: repo)
        try git(["commit", "-m", name], in: repo)
    }

    /// Agents that run nothing real: Claude Code is a stand-in script, Codex is missing.
    private func agents(signedIn: Bool = true) throws -> AgentModel {
        let script = root.appendingPathComponent("claude-\(signedIn)")
        try """
        #!/bin/sh
        case "$1" in
          --version) echo '9.9.9 (stand-in)' ;;
          auth) echo '{"loggedIn": \(signedIn)}' ;;
          *) exit 0 ;;
        esac
        """.write(to: script, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: script.path)
        let model = AgentModel(
            store: AgentSettingsStore(url: root.appendingPathComponent("agents-\(UUID().uuidString).json")),
            secrets: InMemoryAgentSecretStore(), supervisor: AgentSupervisor(maxConcurrent: 1))
        model.update { settings in
            settings.enabled = true
            settings.setChoice(AgentChoice(customPath: script.path), for: .claudeCode)
            settings.setChoice(AgentChoice(customPath: "/nonexistent/codex", profileID: "codex-profile"), for: .codex)
        }
        if signedIn {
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

    private func startModel(_ agents: AgentModel, planner: ReviewStartModel.Planner? = nil) -> ReviewStartModel {
        ReviewStartModel(
            session: session, repository: repo.path, branch: topic, agents: agents,
            defaults: defaults, planner: planner)
    }

    private func loaded(_ agents: AgentModel) async -> ReviewStartModel {
        let model = startModel(agents)
        await model.load()
        await model.checkAgent()
        return model
    }

    func testLoadingChoosesTheDefaultBaseAndPlansIt() async throws {
        let model = await loaded(try agents())

        XCTAssertEqual(model.base, main)
        XCTAssertEqual(model.summary, "1 commit · 1 file · +1 −0")
        XCTAssertNil(model.blocker)
        XCTAssertEqual(model.notes, [])
        XCTAssertFalse(model.needsSizeConfirmation)
    }

    func testTheRememberedBaseIsChosenAgain() async throws {
        ReviewPreferences(repository: repo.path, defaults: defaults).remember(base: older, for: topic)

        let model = await loaded(try agents())

        XCTAssertEqual(model.base, older)
        XCTAssertEqual(model.summary, "2 commits · 2 files · +2 −0")
    }

    func testABaseWithNothingToReviewBlocksCreate() async throws {
        try git(["branch", "same", "topic"], in: repo)
        let model = await loaded(try agents())

        await model.choose(ReviewRefChoice(name: "same", kind: .local))

        XCTAssertEqual(model.blocker, .plan(.noCommits))
        XCTAssertEqual(model.blockerText, "There are no commits to review.")
    }

    func testNoBaseBlocksCreate() async throws {
        try git(["branch", "-D", "older"], in: repo)
        try git(["switch", "topic"], in: repo)
        try git(["branch", "-D", "main"], in: repo)

        let model = await loaded(try agents())

        XCTAssertNil(model.base)
        XCTAssertEqual(model.blocker, .noBase)
        XCTAssertEqual(model.blockerText, "Choose a base.")
    }

    func testAMissingOrSignedOutAgentBlocksCreate() async throws {
        let signedOut = await loaded(try agents(signedIn: false))
        XCTAssertEqual(
            signedOut.blockerText,
            "Claude Code is signed out. Sign in, then press Re-check in Settings ▸ Agents.")

        let missing = try agents()
        missing.update { $0.setChoice(AgentChoice(customPath: "/nonexistent/claude"), for: .claudeCode) }
        let model = await loaded(missing)
        XCTAssertEqual(model.blockerText, "Claude Code was not found. Set it up in Settings ▸ Agents.")
    }

    func testAnAgentWhoseSignInCannotBeToldBlocksCreate() {
        let probe = AgentProbe(
            adapter: .claudeCode, binaryPath: "/bin/claude", foundVia: .path, version: "1.0",
            auth: .cannotTell, authDetail: nil, problem: nil, models: [])

        XCTAssertEqual(
            ReviewStartModel.agentProblem(probe: probe, agent: "Claude Code"),
            "Can't tell whether Claude Code is signed in. Check it in Settings ▸ Agents.")
    }

    func testTurningAIOffBlocksCreate() async throws {
        let agents = try agents()
        let model = await loaded(agents)

        agents.update { $0.enabled = false }

        XCTAssertEqual(model.blockerText, "Turn on AI features in Settings ▸ Agents to review a branch.")
    }

    func testChangingTheReviewAgentChangesReadinessAndSettings() async throws {
        let agents = try agents()
        let model = await loaded(agents)

        agents.update { $0.reviewAdapter = AgentSettings.codexKey }
        XCTAssertEqual(model.blocker, .checkingAgent)
        await model.checkAgent()

        XCTAssertEqual(model.blockerText, "Codex was not found. Set it up in Settings ▸ Agents.")
        XCTAssertEqual(model.settings.agent.adapter, "codex")
        XCTAssertEqual(model.settings.agent.profileId, "codex-profile")
        XCTAssertTrue(model.privacyNotice.contains("Codex"))
    }

    func testOnlyTheLatestChosenBasePublishesItsPlan() async throws {
        let gate = PlanGate()
        let session = self.session!
        let model = startModel(try agents()) { branch, base in
            if base.name == "older" {
                gate.started.signal()
                gate.release.wait()
            }
            return try session.planReview(branch: branch, base: base)
        }
        await model.load()

        let slow = Task { await model.choose(self.older) }
        await Task.detached { gate.started.wait() }.value
        await model.choose(main)
        gate.release.signal()
        await slow.value

        XCTAssertEqual(model.base, main)
        XCTAssertEqual(model.plan?.commitCount, 1)
    }

    func testASlowFirstPlanDoesNotHoldBackABaseChosenSince() async throws {
        let gate = PlanGate()
        let session = self.session!
        let model = startModel(try agents()) { branch, base in
            if base.name == "main" {
                gate.started.signal()
                gate.release.wait()
            }
            return try session.planReview(branch: branch, base: base)
        }
        await model.checkAgent()
        let loading = Task { await model.load() }
        await Task.detached { gate.started.wait() }.value

        await model.choose(older)
        let blocker = model.blocker
        gate.release.signal()
        await loading.value

        XCTAssertNil(blocker)
        XCTAssertEqual(model.base, older)
        XCTAssertEqual(model.plan?.commitCount, 2)
    }

    func testEffortSetsDepthAndModel() async throws {
        let agents = try agents()
        let model = await loaded(agents)
        let depths: [(AgentModelTier, ReviewDepth)] = [
            (.efficiency, .quick), (.balance, .standard), (.intelligence, .thorough),
        ]

        for (tier, depth) in depths {
            model.effort = tier
            let setting = resolveAgentModel(
                adapter: .claudeCode, tier: tier,
                available: agents.probe(for: .claudeCode)?.models ?? [])
            XCTAssertEqual(model.settings.agent.depth, depth)
            XCTAssertEqual(model.settings.agent.model, setting.model)
            XCTAssertEqual(model.settings.agent.effort, setting.effort)
        }
        XCTAssertEqual(model.settings.agent.adapter, "claude_code")
        XCTAssertEqual(model.settings.contextText, "")
        XCTAssertEqual(
            model.settings.focus,
            ReviewFocusToggles(security: false, tests: false, api: false, scope: false))
    }

    func testCreatingSavesTheReviewAndRemembersTheChoices() async throws {
        let agents = try agents()
        let model = await loaded(agents)
        model.effort = .intelligence
        await model.choose(older)
        model.acknowledgePrivacyNotice()

        let created = await model.create()

        let review = try XCTUnwrap(created, model.failure ?? "")
        XCTAssertEqual(try session.listReviews().map(\.id), [review.id])
        XCTAssertEqual(review.settings.agent.depth, .thorough)
        XCTAssertEqual(try session.readReview(reviewId: review.id).runs.count, 0)
        XCTAssertEqual(
            ReviewPreferences(repository: repo.path, defaults: defaults).base(for: topic), older)
        XCTAssertEqual(agents.settings.reviewEffort, .intelligence)
        XCTAssertEqual(agents.settings.choice(for: .claudeCode).modelTier, .balance)
    }

    func testNothingIsCreatedBeforeTheNoticeIsAcknowledged() async throws {
        let agents = try agents()
        let model = await loaded(agents)
        XCTAssertTrue(model.needsPrivacyNotice)

        let created = await model.create()

        XCTAssertNil(created)
        XCTAssertTrue(try session.listReviews().isEmpty)
        model.acknowledgePrivacyNotice()
        XCTAssertFalse(model.needsPrivacyNotice)
        XCTAssertTrue(agents.settings.reviewPrivacyNoticeAcknowledged)
    }

    func testAFailedCreateKeepsTheMessageAndRemembersNothing() async throws {
        let agents = try agents()
        let model = await loaded(agents)
        model.effort = .intelligence
        model.acknowledgePrivacyNotice()
        try git(["branch", "-D", "topic"], in: repo)

        let created = await model.create()

        XCTAssertNil(created)
        XCTAssertNotNil(model.failure)
        XCTAssertFalse(model.isCreating)
        XCTAssertNil(ReviewPreferences(repository: repo.path, defaults: defaults).base(for: topic))
        XCTAssertNil(agents.settings.reviewTier)
    }

    func testABranchThatMovedSinceItWasShownIsShownAgainBeforeSaving() async throws {
        let agents = try agents()
        let model = await loaded(agents)
        model.acknowledgePrivacyNotice()
        try git(["switch", "topic"], in: repo)
        try commit("c.txt", "charlie\n")
        try git(["switch", "main"], in: repo)

        let refused = await model.create()

        XCTAssertNil(refused)
        XCTAssertTrue(try session.listReviews().isEmpty)
        XCTAssertEqual(model.summary, "2 commits · 2 files · +2 −0")
        XCTAssertTrue(model.failure?.contains("changed") == true, model.failure ?? "no failure")
        XCTAssertNil(model.blocker)
        let created = await model.create()
        XCTAssertEqual(created?.headOid, model.plan?.headOid)
        XCTAssertNotNil(created)
    }

    func testALargeDiffIsNotedAndAVeryLargeOneNeedsConfirmation() async throws {
        try git(["switch", "topic"], in: repo)
        for index in 0..<45 {
            try "x\n".write(
                to: repo.appendingPathComponent("many-\(index).txt"), atomically: true, encoding: .utf8)
        }
        try git(["add", "."], in: repo)
        try git(["commit", "-m", "large"], in: repo)
        let agents = try agents()
        let large = await loaded(agents)
        XCTAssertEqual(large.notes, ["This is a large diff, so the review may take longer and miss things."])
        XCTAssertFalse(large.needsSizeConfirmation)

        for index in 45..<160 {
            try "x\n".write(
                to: repo.appendingPathComponent("many-\(index).txt"), atomically: true, encoding: .utf8)
        }
        try git(["add", "."], in: repo)
        try git(["commit", "-m", "more"], in: repo)
        let veryLarge = await loaded(agents)
        XCTAssertTrue(veryLarge.needsSizeConfirmation)
        XCTAssertEqual(veryLarge.notes, large.notes)
    }
}
