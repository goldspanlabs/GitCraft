import AppKit
import SwiftUI

/// One agent in Settings ▸ Agents: its name and state, and its settings when expanded.
struct AgentRow: View {
    let adapter: AgentAdapter
    @ObservedObject var model: AgentModel
    let testResult: String?
    let isTesting: Bool
    let onTest: () -> Void

    @State private var isExpanded = false

    private var key: String { AgentSettings.key(for: adapter) }
    private var probe: AgentProbe? { model.probe(for: adapter) }
    private var identifier: String { adapter == .codex ? "agent-row-codex" : "agent-row-claude" }

    var body: some View {
        DisclosureGroup(isExpanded: $isExpanded) {
            // Only once a check has found nothing, not while one is still to come.
            if let probe, probe.binaryPath == nil {
                commandRow("Install", agentInstallHint(adapter: adapter))
            }
            if probe?.auth == .signedOut {
                commandRow("Sign in", agentSignInCommand(adapter: adapter))
            }
            if let detail = probe?.authDetail ?? probe?.problem {
                Text(detail).font(.caption).foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            modelRow
            Picker("Effort", selection: effortBinding) {
                Text("Default").tag("")
                ForEach(agentEffortLevels(adapter: adapter), id: \.self) { Text($0).tag($0) }
            }
            if !model.settings.profiles.isEmpty {
                Picker("Profile", selection: profileBinding) {
                    Text("None").tag("")
                    ForEach(model.settings.profiles) { Text($0.name).tag($0.id) }
                }
            }
            programRows
            HStack {
                Spacer()
                Button("Re-check") { Task { await model.recheck(adapter) } }
                    .accessibilityIdentifier("agent-recheck")
                Button("Test agent", action: onTest)
                    .disabled(isTesting || probe?.binaryPath == nil)
                    .accessibilityIdentifier("agent-test")
            }
            if isTesting { ProgressView("Testing…").controlSize(.small) }
            if let testResult {
                Text(testResult).font(.caption).frame(maxWidth: .infinity, alignment: .leading)
            }
        } label: {
            // The identifier is on the label, since on the group it would replace the controls' own.
            HStack {
                Text(agentDisplayName(adapter: adapter))
                Spacer()
                if model.probing.contains(key) { ProgressView().controlSize(.small) }
                Text(statusText).foregroundStyle(statusColor)
            }
            .contentShape(Rectangle())
            .onTapGesture { withAnimation { isExpanded.toggle() } }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier(identifier)
        }
    }

    /// Any model name can be typed. The presets are shortcuts, and empty is the agent's own default.
    private var modelRow: some View {
        HStack {
            TextField("Model", text: modelBinding, prompt: Text("Default"))
            let presets = agentModelPresets(adapter: adapter)
            if !presets.isEmpty {
                Menu {
                    Button("Default") { modelBinding.wrappedValue = "" }
                    ForEach(presets, id: \.self) { preset in
                        Button(preset) { modelBinding.wrappedValue = preset }
                    }
                } label: {
                    Image(systemName: "chevron.down")
                }
                .menuIndicator(.hidden)
                .fixedSize()
                .help("Model presets")
                .accessibilityLabel("Model presets")
            }
        }
    }

    @ViewBuilder
    private var programRows: some View {
        if let path = probe?.binaryPath {
            LabeledContent {
                Text(path + (probe?.version.map { " (\($0))" } ?? "")).textSelection(.enabled)
            } label: {
                Text("Program")
                if let via = probe?.foundVia { Text(AgentBadge.found(via: via)) }
            }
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
