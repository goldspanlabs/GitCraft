import Combine
import Foundation

/// Carries review runs from preparing them to saving what they found. One for the app, so that
/// every window of a repository shows the same run. Each prepared run ends in exactly one of
/// the core's finish or discard calls.
@MainActor
final class ReviewRunner: ObservableObject {
    private static var instance: ReviewRunner?
    static var shared: ReviewRunner {
        if let instance { return instance }
        let made = ReviewRunner()
        instance = made
        return made
    }

    /// Discards the app's runs as it quits. Does nothing if none was ever started.
    static func shutdownIfStarted() {
        instance?.shutdown()
    }

    struct Key: Hashable {
        /// The repository's common Git directory.
        let repository: String
        let reviewID: String
    }

    enum Stage: Equatable {
        case preparing, queued, running, saving
    }

    struct Active: Equatable {
        var stage: Stage
        let startedAt: Date
        /// The latest of what the agent says it is doing.
        var activity: [String]
    }

    enum Outcome: Equatable {
        case saved
        case failed(String)
        /// What the agent changed, which is why nothing it found was kept.
        case tampered([String])
    }

    private static let activityLines = 20

    @Published private(set) var active: [Key: Active] = [:]
    /// How the latest run of each review that ended here went.
    @Published private(set) var outcomes: [Key: Outcome] = [:]
    /// Sent when a run is over, however it ended.
    let ended = PassthroughSubject<Key, Never>()

    private struct Run {
        let owner: ObjectIdentifier
        let session: RepoSession
        let agents: AgentModel
        var task: Task<Void, Never>?
        /// The core's id, from preparing the run until it is finished or discarded.
        var preparedID: String?
        var agentRunID: String?
    }

    private var runs: [Key: Run] = [:]

    /// Starts a review of the branch as it is now. A review has one run at a time, so a second
    /// start while one is under way does nothing.
    func start(reviewID: String, session: RepoSession, owner: ObjectIdentifier, agents: AgentModel) {
        let key = Key(repository: session.commonDir(), reviewID: reviewID)
        guard runs[key] == nil else { return }
        outcomes[key] = nil
        active[key] = Active(stage: .preparing, startedAt: Date(), activity: [])
        runs[key] = Run(owner: owner, session: session, agents: agents)
        runs[key]?.task = Task { [weak self] in
            await self?.carry(key, session: session, agents: agents)
        }
    }

    func cancel(_ key: Key) {
        runs[key]?.task?.cancel()
    }

    /// Cancels the runs started by one window's tab.
    func cancelRuns(ownedBy owner: ObjectIdentifier) {
        for run in runs.values where run.owner == owner {
            run.task?.cancel()
        }
    }

    /// Stops every agent and records its run as cancelled, before returning: the app is
    /// quitting. A run still being prepared is found as left over at the next start.
    func shutdown() {
        let underWay = Array(runs.values)
        for run in underWay {
            run.task?.cancel()
        }
        // Waits for the processes, so that no worktree is removed under a running agent.
        for run in underWay where run.agentRunID != nil {
            run.agents.stopRuns()
        }
        for (key, run) in runs {
            guard let id = run.preparedID else { continue }
            try? run.session.discardReviewRun(reviewId: key.reviewID, runId: id)
            runs[key]?.preparedID = nil
        }
    }

    /// Returns once `key` has no run under way.
    func wait(for key: Key) async {
        await runs[key]?.task?.value
    }

    private func carry(_ key: Key, session: RepoSession, agents: AgentModel) async {
        defer {
            runs[key] = nil
            active[key] = nil
            ended.send(key)
        }
        do {
            let reviewID = key.reviewID
            let saved = try await Task.detached {
                try session.readReview(reviewId: reviewID).review.settings.agent
            }.value
            let adapter = Self.adapter(named: saved.adapter)
            let probe = await agents.ensureProbe(for: adapter)
            if Task.isCancelled { return }
            if let probe,
               let problem = ReviewStartModel.agentProblem(
                   probe: probe, agent: agentDisplayName(adapter: adapter))
            {
                outcomes[key] = .failed(problem)
                return
            }
            // Read now, after the last wait but the preparing itself. Secrets go to the core
            // with the run and are not kept.
            let environment = try agents.environment(for: adapter)
            let options = ReviewRunOptions(
                adapter: adapter, binaryPath: probe?.binaryPath, binaryVersion: probe?.version,
                depth: saved.depth, model: saved.model, effort: saved.effort,
                profileEnv: environment.profileEnv, secretEnv: environment.secretEnv)
            let prepared = try await Task.detached {
                try session.prepareReviewRun(reviewId: reviewID, options: options)
            }.value
            runs[key]?.preparedID = prepared.runId
            // Cancel may have been pressed while the copy of the code was being made.
            if Task.isCancelled {
                await discard(key, session: session)
                return
            }
            let agentRunID: String
            do {
                agentRunID = try agents.startRun(prepared.request)
            } catch {
                await discard(key, session: session)
                throw error
            }
            runs[key]?.agentRunID = agentRunID
            var seen: UInt64 = 0
            let snapshot = await agents.finish(agentRunID) { snapshot in
                guard var now = active[key] else { return }
                now.stage = snapshot.state == .queued ? .queued : .running
                for event in agents.events(agentRunID, after: seen) {
                    seen = max(seen, event.seq)
                    if event.kind == .activity || event.kind == .warning {
                        now.activity.append(event.text)
                    }
                }
                now.activity = Array(now.activity.suffix(Self.activityLines))
                if now != active[key] { active[key] = now }
            }
            // Shutting down has discarded it already.
            guard runs[key]?.preparedID != nil else { return }
            guard let snapshot else {
                await discard(key, session: session)
                outcomes[key] = .failed("The agent's run was lost.")
                return
            }
            active[key]?.stage = .saving
            do {
                let result = try await Task.detached {
                    try session.finishReviewRun(reviewId: reviewID, runId: prepared.runId, snapshot: snapshot)
                }.value
                runs[key]?.preparedID = nil
                outcomes[key] = Self.outcome(of: result)
            } catch {
                await discard(key, session: session)
                throw error
            }
        } catch {
            outcomes[key] = .failed(error.displayMessage)
        }
    }

    private func discard(_ key: Key, session: RepoSession) async {
        guard let id = runs[key]?.preparedID else { return }
        runs[key]?.preparedID = nil
        let reviewID = key.reviewID
        await Task.detached {
            try? session.discardReviewRun(reviewId: reviewID, runId: id)
        }.value
    }

    private static func outcome(of result: ReviewRunResult) -> Outcome {
        switch result {
        case .saved:
            return .saved
        case let .failed(run):
            return .failed(run.error ?? (run.state == .cancelled ? "The run was cancelled." : "The run failed."))
        case let .tampered(_, failures):
            return .tampered(failures.map(\.detail))
        }
    }

    /// The adapter a saved review names.
    nonisolated static func adapter(named name: String) -> AgentAdapter {
        name == ReviewStartModel.coreName(of: .codex) ? .codex : .claudeCode
    }
}
