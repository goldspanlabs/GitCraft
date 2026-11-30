import Combine
import Foundation

/// Where a commit message draft from an agent stands. Kept apart from the tab, like
/// `CommitDraft`, so only the controls that show it redraw.
@MainActor
final class CommitMessageGeneration: ObservableObject {
    enum Phase: Equatable {
        case idle
        case reading
        case running(queued: Bool)
    }

    @Published fileprivate(set) var phase = Phase.idle
    fileprivate var task: Task<Void, Never>?
    /// Identifies the draft being made, so a draft that was cancelled and replaced cannot reset
    /// the state of the one that replaced it when it finally ends.
    fileprivate var token: UUID?

    var isActive: Bool { phase != .idle }
}

extension RepoTab {
    /// How much of the staged diff is sent to the agent.
    private static let commitMessagePatchLimit: UInt32 = 60_000

    /// A longer summary than this is pointed out. The 72 characters asked of the agent are
    /// advice, not a limit.
    private static let longSummaryLength = 100

    /// Offers to put back the message a draft replaced. The fields can't undo a replacement
    /// themselves: the description drops its undo history when its text is set from outside.
    private func offerToRestore(summary: String, body: String, replacedBy draft: (String, String)) {
        let session = self.session
        let restore = ToastAction(title: "Restore", help: "Put back the message you had") { [weak self] in
            guard let self else { return }
            // Only over the untouched draft. Anything typed since, a commit, or another
            // checkout leaves the composer as it is.
            guard self.session === session, commitSummary == draft.0, commitBody == draft.1 else {
                showToast("The message has changed since the draft, so nothing was restored.")
                return
            }
            commitSummary = summary
            commitBody = body
        }
        showToast("Replaced your message with the draft.", isSuccess: true, action: restore)
    }

    /// Asks the chosen agent to draft a message for the staged changes and puts it in the
    /// composer. It never commits. The composer's button asks before calling this when there is
    /// text already, since the draft replaces it.
    func generateCommitMessage(presetID: String? = nil, model: AgentModel? = nil) {
        // Resolved here: a default argument can't read the main-actor `shared`.
        let model = model ?? .shared
        let generation = commitMessageGeneration
        guard model.isEnabled, !generation.isActive else { return }
        guard !stagedFiles.isEmpty else {
            showToast("Stage some changes first. The message is written from what is staged.")
            return
        }
        let settings = model.settings
        let adapter = AgentSettings.adapter(forKey: settings.commitMessageAdapter)
        let instruction = settings.instruction(presetID: presetID)
        let session = self.session
        let patchLimit = Self.commitMessagePatchLimit
        // What the composer held when this started. The draft is only put in if it still does.
        let startingSummary = commitSummary
        let startingBody = commitBody
        // The staged files the draft is written from. A different set later means the draft
        // describes something else.
        let startingStaged = stagedFiles.map { "\($0.status) \($0.path)" }

        let token = UUID()
        generation.token = token
        generation.phase = .reading
        generation.task = Task { [weak self] in
            defer {
                if generation.token == token {
                    generation.phase = .idle
                    generation.task = nil
                    generation.token = nil
                }
            }
            // The tab may be showing another checkout by the time this ends (the session is
            // replaced when the worktree changes), and then nothing is shown or changed.
            let isCurrent = { [weak self] in self?.session === session }
            do {
                let input = try await Task.detached {
                    try session.commitMessageInput(
                        options: CommitMessageOptions(maxPatchBytes: patchLimit))
                }.value
                if Task.isCancelled || !isCurrent() { return }
                let probe = await model.ensureProbe(for: adapter)
                // Cancel may have been pressed during the check, before any run exists.
                if Task.isCancelled || !isCurrent() { return }
                // Read now, after the last wait, so the program, model, profile and secrets all
                // come from the same choice. Nothing is awaited between here and the run.
                let setting = model.modelSetting(for: adapter)
                let env = try model.environment(for: adapter)
                let request = buildCommitMessageRequest(
                    adapter: adapter, binaryPath: probe?.binaryPath, input: input,
                    instruction: instruction, model: setting.model, effort: setting.effort,
                    profileEnv: env.profileEnv, secretEnv: env.secretEnv, timeoutSecs: 180)
                let id = try model.startRun(request)
                generation.phase = .running(queued: true)
                let snapshot = await model.finish(id) { snapshot in
                    // A cancelled draft is still polled while its run stops. By then the
                    // composer is free, or belongs to a newer draft.
                    guard generation.token == token else { return }
                    generation.phase = .running(queued: snapshot.state == .queued)
                }
                // Cancel may have come while the run was ending, when it was too late for the
                // core to stop it. A cancelled draft is never put in the composer.
                guard let self, isCurrent(), !Task.isCancelled else { return }
                // The staged changes are read again and compared with what the agent was given,
                // so a change to the staged content, not only to the list of files, is noticed.
                var stagedChanged = false
                if snapshot?.state == .succeeded {
                    let latest = try? await Task.detached {
                        try session.commitMessageInput(
                            options: CommitMessageOptions(maxPatchBytes: patchLimit))
                    }.value
                    if Task.isCancelled || !isCurrent() { return }
                    stagedChanged = latest.map { $0.patch != input.patch || $0.excludedPaths != input.excludedPaths } ?? true
                }
                self.applyCommitMessage(
                    snapshot, adapter: adapter, startingSummary: startingSummary,
                    startingBody: startingBody, startingStaged: startingStaged,
                    excluded: input.excludedPaths, truncated: input.truncated,
                    stagedChanged: stagedChanged)
            } catch {
                if isCurrent() { self?.showError(error) }
            }
        }
    }

    /// What was not sent to the agent, so a draft written from partial changes is not taken for
    /// one written from all of them. Nil when everything was sent.
    static func omissionNotice(excluded: [String], truncated: Bool) -> String? {
        guard !excluded.isEmpty || truncated else { return nil }
        var parts: [String] = []
        if !excluded.isEmpty {
            // All of them: the note's Show Details gives the whole list when it is long.
            parts.append("Left out of what the agent saw: \(excluded.joined(separator: "; ")).")
        }
        if truncated { parts.append("Large changes were cut to the size limit.") }
        return parts.joined(separator: " ")
    }

    /// Stops a draft that is being made. A run already started is cancelled in the core.
    func cancelCommitMessageGeneration() {
        let generation = commitMessageGeneration
        generation.task?.cancel()
        // Idle at once, so the composer is usable again (a new draft can start) while the old
        // one finishes stopping. Its own end no longer touches this state.
        generation.task = nil
        generation.token = nil
        generation.phase = .idle
    }

    private func applyCommitMessage(
        _ snapshot: RunSnapshot?, adapter: AgentAdapter, startingSummary: String, startingBody: String,
        startingStaged: [String], excluded: [String], truncated: Bool, stagedChanged: Bool
    ) {
        guard let snapshot else {
            errorMessage = "The agent run was lost."
            return
        }
        let name = agentDisplayName(adapter: adapter)
        switch snapshot.state {
        case .succeeded:
            do {
                let draft = try parseCommitMessageResult(resultText: snapshot.resultText ?? "")
                // The fields stay editable while the agent works. Typing since the start is not
                // overwritten.
                guard commitSummary == startingSummary, commitBody == startingBody else {
                    showToast("The message changed while it was being written, so the draft was not used.")
                    return
                }
                guard !stagedChanged,
                      stagedFiles.map({ "\($0.status) \($0.path)" }) == startingStaged
                else {
                    showToast("The staged files changed while the message was being written, so the draft was not used.")
                    return
                }
                let summary = draft.summary.joinedOntoOneLine
                commitSummary = summary
                commitBody = draft.description
                if let notice = Self.omissionNotice(excluded: excluded, truncated: truncated) {
                    showToast(notice)
                }
                if !startingSummary.trimmed.isEmpty || !startingBody.trimmed.isEmpty {
                    offerToRestore(
                        summary: startingSummary, body: startingBody,
                        replacedBy: (summary, draft.description))
                }
                if summary.count > Self.longSummaryLength {
                    showToast("The summary is \(summary.count) characters long. Consider shortening it.")
                }
            } catch {
                errorMessage = "\(name) answered, but the message could not be read. \(error.displayMessage)"
            }
        case .cancelled:
            break
        case .timedOut:
            errorMessage = "\(name) took too long to write a message."
        default:
            let detail = [snapshot.error, snapshot.stderrTail].compactMap { $0 }.first { !$0.isEmpty }
            errorMessage = "\(name) could not write a message." + (detail.map { " \($0)" } ?? "")
        }
    }
}
