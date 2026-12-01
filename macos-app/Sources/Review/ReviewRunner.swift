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
        /// Cancel was pressed, and what is under way is being stopped.
        case cancelling
    }

    struct Active: Equatable {
        var stage: Stage
        let startedAt: Date
        /// The latest of what the agent says it is doing.
        var activity: [String]
    }

    enum Outcome: Equatable {
        case saved
        /// Stopped because someone asked, which is not a failure.
        case cancelled
        case failed(String)
        /// What the agent changed, which is why nothing it found was kept.
        case tampered([String])
    }

    typealias Finisher = @Sendable (
        _ session: RepoSession, _ reviewID: String, _ runID: String, _ snapshot: RunSnapshot
    ) throws -> ReviewRunResult

    typealias Discarder = @Sendable (
        _ session: RepoSession, _ reviewID: String, _ runID: String
    ) throws -> Void

    private static let activityLines = 20
    /// How often saving what a run found, or giving a run up, is tried. The core keeps the run
    /// for another try.
    private static let attempts = 3

    private let retryDelay: Duration
    private let finisher: Finisher
    private let discarder: Discarder
    /// Prepared runs that could not be given up. Each is still on record as under way, which
    /// stops another run of its review until it is ended.
    private var stranded: [Key: (session: RepoSession, runID: String)] = [:]

    init(retryDelay: Duration = .seconds(1), discard: Discarder? = nil, finish: Finisher? = nil) {
        self.retryDelay = retryDelay
        discarder = discard ?? { try $0.discardReviewRun(reviewId: $1, runId: $2) }
        finisher = finish ?? { try $0.finishReviewRun(reviewId: $1, runId: $2, snapshot: $3) }
    }

    @Published private(set) var active: [Key: Active] = [:]
    /// How the latest run of each review that ended here went.
    @Published private(set) var outcomes: [Key: Outcome] = [:]
    /// The core's id of the run each outcome is about, if that run was recorded.
    @Published private(set) var outcomeRuns: [Key: String] = [:]
    /// Sent when a run is over, however it ended.
    let ended = PassthroughSubject<Key, Never>()

    private struct Run {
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
    func start(reviewID: String, session: RepoSession, agents: AgentModel) {
        let key = Key(repository: session.commonDir(), reviewID: reviewID)
        guard runs[key] == nil else { return }
        outcomes[key] = nil
        outcomeRuns[key] = stranded[key]?.runID
        active[key] = Active(stage: .preparing, startedAt: Date(), activity: [])
        runs[key] = Run(session: session, agents: agents)
        runs[key]?.task = Task { [weak self] in
            await self?.carry(key, session: session, agents: agents)
        }
    }

    /// Stops a run, and shows at once that it is stopping. Once the agent has answered and its
    /// findings are being saved there is nothing left to stop.
    func cancel(_ key: Key) {
        guard let run = runs[key], active[key]?.stage != .saving else { return }
        active[key]?.stage = .cancelling
        run.task?.cancel()
    }

    /// How many reviews are under way.
    var runCount: Int { runs.count }

    /// Stops every agent and records its run as cancelled, before returning: the app is
    /// quitting. The copies of the code are left, marked to be removed when the repository is
    /// next opened, because removing one can take long.
    func shutdown() {
        let underWay = runs
        for run in underWay.values {
            run.task?.cancel()
        }
        // Waits for the processes, so that no copy is removed under a running agent.
        for run in underWay.values where run.agentRunID != nil {
            run.agents.stopRuns()
        }
        // Also those that could not be ended before: their records are still active.
        var sessions = stranded.mapValues(\.session)
        for (key, run) in underWay {
            sessions[key] = run.session
        }
        for (key, session) in sessions {
            try? session.abandonReviewRunsForQuit(reviewId: key.reviewID)
            runs[key]?.preparedID = nil
            stranded[key] = nil
        }
    }

    /// Returns once `key` has no run under way.
    func wait(for key: Key) async {
        await runs[key]?.task?.value
    }

    private func carry(_ key: Key, session: RepoSession, agents: AgentModel) async {
        defer {
            if Task.isCancelled, outcomes[key] == nil { outcomes[key] = .cancelled }
            runs[key] = nil
            active[key] = nil
            ended.send(key)
        }
        do {
            let reviewID = key.reviewID
            // A run left on record by an earlier failure is ended before another starts.
            if let left = stranded[key] {
                try await giveUp(left.runID, of: reviewID, session: left.session)
                stranded[key] = nil
            }
            let saved = try await Task.detached {
                try session.readReview(reviewId: reviewID).review.settings.agent
            }.value
            let adapter = Self.adapter(named: saved.adapter)
            let probe = await Self.untilCancelled { await agents.ensureProbe(for: adapter) } ?? nil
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
            outcomeRuns[key] = prepared.runId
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
                // Updates still arrive while a cancelled agent stops.
                if now.stage != .cancelling {
                    now.stage = snapshot.state == .queued ? .queued : .running
                }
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
                // A run that could not be given up has said so.
                if stranded[key] == nil {
                    outcomes[key] = Task.isCancelled ? .cancelled : .failed("The agent's run was lost.")
                }
                return
            }
            if active[key]?.stage != .cancelling { active[key]?.stage = .saving }
            try await save(key, session: session, runID: prepared.runId, snapshot: snapshot)
        } catch {
            guard outcomes[key] == nil else { return }
            // An error met while stopping is part of stopping, unless it leaves a run behind.
            outcomes[key] = Task.isCancelled && stranded[key] == nil
                ? .cancelled : .failed(error.displayMessage)
        }
    }

    /// The result of `work`, or nil as soon as the current task is cancelled, for work that
    /// cannot be stopped itself. It then finishes on its own.
    private static func untilCancelled<T: Sendable>(
        _ work: @escaping @MainActor () async -> T
    ) async -> T? {
        let (results, continuation) = AsyncStream<T>.makeStream()
        Task { @MainActor in
            continuation.yield(await work())
            continuation.finish()
        }
        for await result in results {
            return result
        }
        return nil
    }

    /// Saves what the run found. What the agent found cost something, so a save that fails is
    /// tried again before the run is given up.
    private func save(_ key: Key, session: RepoSession, runID: String, snapshot: RunSnapshot) async throws {
        let reviewID = key.reviewID
        let finisher = self.finisher
        var attempt = 1
        while true {
            do {
                let result = try await Task.detached {
                    try finisher(session, reviewID, runID, snapshot)
                }.value
                runs[key]?.preparedID = nil
                outcomes[key] = Self.outcome(of: result)
                return
            } catch {
                // Shutting down may have discarded it meanwhile.
                guard runs[key]?.preparedID != nil else { return }
                if attempt < Self.attempts {
                    attempt += 1
                    // In a task of its own: a cancelled task's sleep would end at once.
                    let delay = retryDelay
                    await Task.detached { try? await Task.sleep(for: delay) }.value
                    continue
                }
                await discard(key, session: session)
                // The findings may have been saved before the failure, and then they stand.
                let saved = await Task.detached {
                    (try? session.readReview(reviewId: reviewID))?.runs
                        .contains { $0.id == runID && $0.state == .succeeded } == true
                }.value
                if saved {
                    stranded[key] = nil
                    outcomes[key] = .saved
                    return
                }
                throw error
            }
        }
    }

    /// Gives up the prepared run of `key`. If that keeps failing, the run is remembered and
    /// the failure shown.
    private func discard(_ key: Key, session: RepoSession) async {
        guard let id = runs[key]?.preparedID else { return }
        runs[key]?.preparedID = nil
        do {
            try await giveUp(id, of: key.reviewID, session: session)
        } catch {
            stranded[key] = (session, id)
            outcomes[key] = .failed(
                "The run could not be ended: \(error.displayMessage) Try again to end it.")
        }
    }

    private func giveUp(_ runID: String, of reviewID: String, session: RepoSession) async throws {
        let discarder = self.discarder
        let delay = retryDelay
        var attempt = 1
        while true {
            do {
                try await Task.detached { try discarder(session, reviewID, runID) }.value
                return
            } catch {
                guard attempt < Self.attempts else { throw error }
                attempt += 1
                // In a task of its own: a cancelled task's sleep would end at once.
                await Task.detached { try? await Task.sleep(for: delay) }.value
            }
        }
    }

    private static func outcome(of result: ReviewRunResult) -> Outcome {
        switch result {
        case .saved:
            return .saved
        case let .failed(run):
            return run.state == .cancelled ? .cancelled : .failed(run.error ?? "The run failed.")
        case let .tampered(_, failures):
            return .tampered(failures.map(\.detail))
        }
    }

    /// The adapter a saved review names.
    nonisolated static func adapter(named name: String) -> AgentAdapter {
        name == ReviewStartModel.coreName(of: .codex) ? .codex : .claudeCode
    }
}
