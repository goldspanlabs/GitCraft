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

    var isActive: Bool { phase != .idle }
}

extension RepoTab {
    /// How much of the staged diff is sent to the agent.
    private static let commitMessagePatchLimit: UInt32 = 60_000

    /// Asks the chosen agent to draft a message for the staged changes and puts it in the
    /// composer. It never commits. The composer's button asks before calling this when there is
    /// text already, since the draft replaces it.
    func generateCommitMessage(presetID: String? = nil, model: AgentModel = .shared) {
        let generation = commitMessageGeneration
        guard model.isEnabled, !generation.isActive else { return }
        guard !stagedFiles.isEmpty else {
            showToast("Stage some changes first. The message is written from what is staged.")
            return
        }
        let settings = model.settings
        let adapter = AgentSettings.adapter(forKey: settings.commitMessageAdapter)
        let choice = settings.choice(for: adapter)
        let instruction = commitMessagePresets()
            .first { $0.id == (presetID ?? settings.commitMessagePresetID) }?.instruction
            ?? commitMessagePresets().first?.instruction ?? ""
        let session = self.session
        let env = model.environment(for: adapter)
        let patchLimit = Self.commitMessagePatchLimit

        generation.phase = .reading
        generation.task = Task { [weak self] in
            defer {
                generation.phase = .idle
                generation.task = nil
            }
            do {
                let input = try await Task.detached {
                    try session.commitMessageInput(
                        options: CommitMessageOptions(maxPatchBytes: patchLimit))
                }.value
                if Task.isCancelled { return }
                if model.probe(for: adapter) == nil { await model.recheck(adapter) }
                let request = buildCommitMessageRequest(
                    adapter: adapter, binaryPath: model.probe(for: adapter)?.binaryPath, input: input,
                    instruction: instruction, model: choice.model, effort: choice.effort,
                    profileEnv: env.profileEnv, secretEnv: env.secretEnv, timeoutSecs: 180)
                let id = try model.startRun(request)
                generation.phase = .running(queued: true)
                let snapshot = await model.finish(id) { snapshot in
                    generation.phase = .running(queued: snapshot.state == .queued)
                }
                guard let self else { return }
                self.applyCommitMessage(snapshot, adapter: adapter)
            } catch {
                self?.showError(error)
            }
        }
    }

    /// Stops a draft that is being made. A run already started is cancelled in the core.
    func cancelCommitMessageGeneration() {
        commitMessageGeneration.task?.cancel()
    }

    private func applyCommitMessage(_ snapshot: RunSnapshot?, adapter: AgentAdapter) {
        guard let snapshot else {
            errorMessage = "The agent run was lost."
            return
        }
        let name = agentDisplayName(adapter: adapter)
        switch snapshot.state {
        case .succeeded:
            do {
                let draft = try parseCommitMessageResult(resultText: snapshot.resultText ?? "")
                commitSummary = draft.summary.joinedOntoOneLine
                commitBody = draft.description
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
