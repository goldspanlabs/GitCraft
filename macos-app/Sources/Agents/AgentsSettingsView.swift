import AppKit
import SwiftUI

/// Settings ▸ Agents: turn AI features on, see which agents were found and whether they are
/// signed in, choose models and environment profiles, and test an agent.
struct AgentsSettingsView: View {
    @ObservedObject private var model = AgentModel.shared
    @State private var showPrivacyNotice = false
    @State private var testResult: [String: String] = [:]
    @State private var testing: Set<String> = []

    private let adapters: [AgentAdapter] = [.claudeCode, .codex]

    var body: some View {
        Form {
            Section {
                Toggle("Enable AI features", isOn: enabledBinding)
                    .accessibilityIdentifier("agents-enable")
                Text(
                    "GitCraft runs the agent programs you already have installed, such as Claude Code or Codex, on this computer. They are only asked to read, never to change your files."
                )
                .font(.caption)
                .foregroundStyle(.secondary)
            } header: {
                Text("AI features")
            }

            ForEach(adapters, id: \.self) { adapter in
                AgentRow(
                    adapter: adapter, model: model,
                    testResult: testResult[AgentSettings.key(for: adapter)],
                    isTesting: testing.contains(AgentSettings.key(for: adapter)),
                    onTest: { test(adapter) })
            }

            Section {
                Picker("Agent", selection: adapterBinding) {
                    ForEach(adapters, id: \.self) { adapter in
                        Text(agentDisplayName(adapter: adapter)).tag(AgentSettings.key(for: adapter))
                    }
                }
                Picker("Style", selection: presetBinding) {
                    ForEach(commitMessagePresets(), id: \.id) { preset in
                        Text(preset.title).tag(preset.id)
                    }
                    Text("Custom prompt").tag(AgentSettings.customPresetID)
                }
                if model.settings.commitMessagePresetID == AgentSettings.customPresetID {
                    TextEditor(text: customPromptBinding)
                        .font(.system(size: 12))
                        .frame(height: 72)
                        .accessibilityIdentifier("commit-message-custom-prompt")
                    Text(
                        "This replaces the built-in instruction. GitCraft still asks for a summary and a description. While it is empty, the default style is used."
                    )
                    .font(.caption).foregroundStyle(.secondary)
                }
            } header: {
                Text("Commit messages")
            }

            ProfilesSection(model: model)

            if let error = model.settingsError {
                Section { Text(error).foregroundStyle(.red).font(.caption) }
            }
        }
        .formStyle(.grouped)
        .frame(width: 520, height: 560)
        .task {
            // Both at once, so a slow check of one agent does not hold up the other.
            await withTaskGroup(of: Void.self) { group in
                for adapter in adapters where model.probe(for: adapter) == nil {
                    group.addTask { await model.recheck(adapter) }
                }
            }
        }
        .alert("Before you turn this on", isPresented: $showPrivacyNotice) {
            Button("Turn On") {
                model.update {
                    $0.privacyNoticeAcknowledged = true
                    $0.enabled = true
                }
            }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text(
                "To write a commit message, GitCraft sends your staged changes to \(commitMessageAgentName) (you can choose another agent below), and that agent sends them to its provider under your own account or key. Files that look like secrets, binaries, and lock files are left out. Nothing is sent until you press Generate or Test agent."
            )
        }
    }

    private var commitMessageAgentName: String {
        agentDisplayName(adapter: AgentSettings.adapter(forKey: model.settings.commitMessageAdapter))
    }

    private var enabledBinding: Binding<Bool> {
        Binding(
            get: { model.settings.enabled },
            set: { on in
                if on && !model.settings.privacyNoticeAcknowledged {
                    showPrivacyNotice = true
                } else {
                    model.update { $0.enabled = on }
                }
            })
    }

    private var adapterBinding: Binding<String> {
        Binding(
            get: { model.settings.commitMessageAdapter },
            set: { value in model.update { $0.commitMessageAdapter = value } })
    }

    private var customPromptBinding: Binding<String> {
        Binding(
            get: { model.settings.customPrompt },
            set: { value in model.update { $0.customPrompt = value } })
    }

    private var presetBinding: Binding<String> {
        Binding(
            get: { model.settings.commitMessagePresetID },
            set: { value in model.update { $0.commitMessagePresetID = value } })
    }

    /// Runs a tiny commit message request so the person can see the agent work end to end.
    private func test(_ adapter: AgentAdapter) {
        let key = AgentSettings.key(for: adapter)
        testing.insert(key)
        testResult[key] = nil
        Task {
            let result = await AgentTest.run(adapter: adapter, model: model)
            testResult[key] = result
            testing.remove(key)
        }
    }
}

/// A fixed, harmless request used by the Test button.
enum AgentTest {
    @MainActor
    static func run(adapter: AgentAdapter, model: AgentModel) async -> String {
        // A probe that matches the current path and profile, made now if the choice changed.
        let probe = await model.ensureProbe(for: adapter)
        // Read after the wait, so the program, model, profile and secrets match.
        let choice = model.settings.choice(for: adapter)
        let input = CommitMessageInput(
            patch: "diff --git a/hello.txt b/hello.txt\n--- a/hello.txt\n+++ b/hello.txt\n@@ -1 +1 @@\n-hello\n+hello, world\n",
            filesChanged: 1, insertions: 1, deletions: 1, truncated: false, excludedPaths: [],
            branch: "main", recentSubjects: [], guidance: nil)
        do {
            let env = try model.environment(for: adapter)
            let request = buildCommitMessageRequest(
                adapter: adapter, binaryPath: probe?.binaryPath, input: input,
                instruction: commitMessagePresets().first?.instruction ?? "", model: choice.model,
                effort: choice.effort, profileEnv: env.profileEnv, secretEnv: env.secretEnv,
                timeoutSecs: 120)
            let id = try model.startRun(request)
            guard let snapshot = await model.finish(id) else { return "The test did not finish." }
            switch snapshot.state {
            case .succeeded:
                if let text = snapshot.resultText, let draft = try? parseCommitMessageResult(resultText: text) {
                    return "Worked. It wrote: \(draft.summary)"
                }
                return "The agent ran, but its answer could not be read."
            case .cancelled: return "Cancelled."
            case .timedOut: return "Timed out."
            default: return snapshot.error ?? "The agent failed."
            }
        } catch {
            return "Could not start: \(error.localizedDescription)"
        }
    }
}

/// Why a commit message can't be generated right now, or nil when it can be tried.
enum GenerateAvailability {
    /// `probe` is nil when the agent has not been checked, which does not stop an attempt.
    static func unavailableReason(
        enabled: Bool, hasStagedChanges: Bool, probe: AgentProbe?, agent: String
    ) -> String? {
        guard enabled else { return "Turn on AI features in Settings ▸ Agents to write commit messages." }
        if let probe {
            if probe.binaryPath == nil { return "\(agent) was not found. Set it up in Settings ▸ Agents." }
            if probe.auth == .signedOut {
                return "\(agent) is signed out. Sign in, then press Re-check in Settings ▸ Agents."
            }
        }
        guard hasStagedChanges else {
            return "Stage some changes first. The message is written from what is staged."
        }
        return nil
    }
}

/// The words on an agent's state badge.
enum AgentBadge {
    /// How the program was found.
    static func found(via: AgentFoundVia) -> String {
        switch via {
        case .customPath: return "At your custom path"
        case .path: return "On your PATH"
        case .knownLocation: return "In a usual install folder"
        case .loginShell: return "Through your login shell"
        }
    }

    static func text(probe: AgentProbe?, isChecking: Bool) -> String {
        // A changed path or profile drops the old result, and nothing is checked until asked.
        guard let probe else { return isChecking ? "Checking…" : "Not checked" }
        if probe.binaryPath == nil { return probe.problem == nil ? "Not installed" : "Can't use" }
        switch probe.auth {
        case .ready: return "Ready"
        case .signedOut: return "Signed out"
        case .configuredByProfile: return "Using key or endpoint"
        case .cannotTell, .none: return "Can't tell"
        }
    }
}

private struct AgentRow: View {
    let adapter: AgentAdapter
    @ObservedObject var model: AgentModel
    let testResult: String?
    let isTesting: Bool
    let onTest: () -> Void

    private var key: String { AgentSettings.key(for: adapter) }
    private var probe: AgentProbe? { model.probe(for: adapter) }
    private var identifier: String { adapter == .codex ? "agent-row-codex" : "agent-row-claude" }

    var body: some View {
        Section {
            HStack {
                Text(statusText).foregroundStyle(statusColor)
                Spacer()
                if model.probing.contains(key) { ProgressView().controlSize(.small) }
                Button("Re-check") { Task { await model.recheck(adapter) } }
                    .accessibilityIdentifier("agent-recheck")
                Button("Test agent", action: onTest)
                    .disabled(isTesting || probe?.binaryPath == nil)
                    .accessibilityIdentifier("agent-test")
            }
            if let path = probe?.binaryPath {
                LabeledContent("Found", value: path + (probe?.version.map { " (\($0))" } ?? ""))
                    .font(.caption)
                if let via = probe?.foundVia {
                    Text(AgentBadge.found(via: via)).font(.caption).foregroundStyle(.secondary)
                }
            }
            if let detail = probe?.authDetail ?? probe?.problem {
                Text(detail).font(.caption).foregroundStyle(.secondary)
            }
            // Only once a check has found nothing, not while one is still to come.
            if let probe, probe.binaryPath == nil {
                commandRow("Install", agentInstallHint(adapter: adapter))
            }
            if probe?.auth == .signedOut {
                commandRow("Sign in", agentSignInCommand(adapter: adapter))
            }
            HStack {
                TextField("Custom path", text: customPathBinding, prompt: Text("Use the one found"))
                    // The program is looked for again when the person is done typing, not on each key.
                    .onSubmit { Task { await model.recheck(adapter) } }
                Button("Browse…") {
                    guard let url = pickProgram(startingIn: probe?.binaryPath) else { return }
                    customPathBinding.wrappedValue = url.path
                    Task { await model.recheck(adapter) }
                }
                .accessibilityIdentifier("agent-browse")
            }
            // Any model name can be typed. The presets are shortcuts, and empty is the agent's own default.
            HStack {
                TextField("Model", text: modelBinding, prompt: Text("Default"))
                let presets = agentModelPresets(adapter: adapter)
                if !presets.isEmpty {
                    Menu("Presets") {
                        Button("Default") { modelBinding.wrappedValue = "" }
                        ForEach(presets, id: \.self) { preset in
                            Button(preset) { modelBinding.wrappedValue = preset }
                        }
                    }
                    .fixedSize()
                }
            }
            Picker("Effort", selection: effortBinding) {
                Text("Default").tag("")
                ForEach(agentEffortLevels(adapter: adapter), id: \.self) { Text($0).tag($0) }
            }
            Picker("Profile", selection: profileBinding) {
                Text("None").tag("")
                ForEach(model.settings.profiles) { Text($0.name).tag($0.id) }
            }
            if isTesting { ProgressView("Testing…").controlSize(.small) }
            if let testResult { Text(testResult).font(.caption) }
        } header: {
            // On the heading: an id on the whole section would replace the ids of its controls.
            Text(agentDisplayName(adapter: adapter))
                .accessibilityIdentifier(identifier)
        }
    }

    private func commandRow(_ title: String, _ command: String) -> some View {
        HStack {
            Text(title).foregroundStyle(.secondary)
            Text(command).font(.system(.caption, design: .monospaced)).textSelection(.enabled)
            Spacer()
            Button("Copy") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(command, forType: .string)
            }
        }
    }

    private var statusText: String {
        AgentBadge.text(probe: probe, isChecking: model.probing.contains(key))
    }

    private var statusColor: Color {
        switch probe?.auth {
        case .ready, .configuredByProfile: return .green
        case .signedOut: return .orange
        default: return .secondary
        }
    }

    private func change(_ edit: @escaping (inout AgentChoice) -> Void) {
        model.update { settings in
            var choice = settings.choice(for: adapter)
            edit(&choice)
            settings.setChoice(choice, for: adapter)
        }
    }

    private var customPathBinding: Binding<String> {
        Binding(
            get: { model.settings.choice(for: adapter).customPath ?? "" },
            set: { value in change { $0.customPath = value.isEmpty ? nil : value } })
    }

    private var modelBinding: Binding<String> {
        Binding(
            get: { model.settings.choice(for: adapter).model ?? "" },
            set: { value in change { $0.model = value.isEmpty ? nil : value } })
    }

    private var effortBinding: Binding<String> {
        Binding(
            get: { model.settings.choice(for: adapter).effort ?? "" },
            set: { value in change { $0.effort = value.isEmpty ? nil : value } })
    }

    private var profileBinding: Binding<String> {
        Binding(
            get: { model.settings.choice(for: adapter).profileID ?? "" },
            set: { value in
                change { $0.profileID = value.isEmpty ? nil : value }
                Task { await model.recheck(adapter) }
            })
    }
}

/// Environment profiles, for example a proxy endpoint and key shared by Claude Code and Codex.
private struct ProfilesSection: View {
    @ObservedObject var model: AgentModel
    @State private var newName = ""

    var body: some View {
        Section {
            ForEach(model.settings.profiles) { profile in
                ProfileEditor(model: model, profileID: profile.id)
            }
            HStack {
                TextField("New profile", text: $newName)
                Button("Add") {
                    let name = newName.trimmingCharacters(in: .whitespaces)
                    guard !name.isEmpty else { return }
                    model.update { $0.profiles.append(AgentProfile(name: name)) }
                    newName = ""
                }
                .disabled(newName.trimmingCharacters(in: .whitespaces).isEmpty)
            }
            Text(
                "A profile sets environment variables for an agent, such as a proxy address. Mark a variable secret to keep its value in the Keychain."
            )
            .font(.caption).foregroundStyle(.secondary)
        } header: {
            Text("Profiles")
        }
    }
}

private struct ProfileEditor: View {
    @ObservedObject var model: AgentModel
    let profileID: String
    @State private var name = ""
    @State private var isSecret = false
    @State private var secretDrafts: [String: String] = [:]

    private var profile: AgentProfile? { model.settings.profile(id: profileID) }

    var body: some View {
        if let profile {
            DisclosureGroup(profile.name) {
                ForEach(profile.variables) { variable in
                    HStack {
                        Text(variable.name).font(.system(.caption, design: .monospaced))
                        if variable.isSecret {
                            SecureField(
                                model.hasSecret(profileID: profileID, name: variable.name) ? "Saved" : "Value",
                                text: draft(variable.name)
                            )
                            .onSubmit { saveSecret(variable.name) }
                            Button("Save") { saveSecret(variable.name) }
                        } else {
                            TextField("Value", text: valueBinding(variable.name))
                        }
                        Button(role: .destructive) { remove(variable) } label: { Image(systemName: "minus.circle") }
                            .buttonStyle(.borderless)
                    }
                }
                HStack {
                    TextField("NAME", text: $name)
                    Toggle("Secret", isOn: $isSecret)
                    Button("Add") {
                        let trimmed = name.trimmingCharacters(in: .whitespaces)
                        guard !trimmed.isEmpty, !profile.variables.contains(where: { $0.name == trimmed }) else { return }
                        model.update { settings in
                            guard let index = settings.profiles.firstIndex(where: { $0.id == profileID }) else { return }
                            settings.profiles[index].variables.append(
                                AgentProfileVariable(name: trimmed, isSecret: isSecret))
                        }
                        name = ""
                        isSecret = false
                    }
                }
                Button("Delete profile", role: .destructive) { model.removeProfile(id: profileID) }
            }
        }
    }

    private func draft(_ variableName: String) -> Binding<String> {
        Binding(get: { secretDrafts[variableName] ?? "" }, set: { secretDrafts[variableName] = $0 })
    }

    private func saveSecret(_ variableName: String) {
        guard let value = secretDrafts[variableName], !value.isEmpty else { return }
        // The typed value is kept if the Keychain refused it, so it can be tried again.
        if model.setSecret(value, profileID: profileID, name: variableName) {
            secretDrafts[variableName] = nil
        }
    }

    private func valueBinding(_ variableName: String) -> Binding<String> {
        Binding(
            get: { profile?.variables.first { $0.name == variableName }?.value ?? "" },
            set: { value in
                model.update { settings in
                    guard let p = settings.profiles.firstIndex(where: { $0.id == profileID }),
                          let v = settings.profiles[p].variables.firstIndex(where: { $0.name == variableName })
                    else { return }
                    settings.profiles[p].variables[v].value = value
                }
            })
    }

    private func remove(_ variable: AgentProfileVariable) {
        // If the Keychain item cannot be deleted, the variable stays so it can be tried again,
        // and the error is shown. Otherwise adding the name again would pick the old secret up.
        if variable.isSecret, !model.setSecret("", profileID: profileID, name: variable.name) { return }
        model.update { settings in
            guard let index = settings.profiles.firstIndex(where: { $0.id == profileID }) else { return }
            settings.profiles[index].variables.removeAll { $0.name == variable.name }
        }
    }
}
