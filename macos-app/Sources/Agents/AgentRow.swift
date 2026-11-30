import AppKit
import SwiftUI

/// One agent's card in Settings ▸ Agents: its name and state, and its settings when expanded.
struct AgentRow: View {
    let adapter: AgentAdapter
    /// The first card carries the title over all of them.
    let showsTitle: Bool
    @ObservedObject var model: AgentModel
    let testResult: String?
    let isTesting: Bool
    let onTest: () -> Void

    @State private var isExpanded = false
    /// Custom… was picked, or its field typed in.
    @State private var choseCustomModel = false

    private var key: String { AgentSettings.key(for: adapter) }
    private var name: String { agentDisplayName(adapter: adapter) }
    private var probe: AgentProbe? { model.probe(for: adapter) }
    private var customPath: String? { model.settings.choice(for: adapter).customPath }
    private var showsProgramRow: Bool { AgentProgram.showsRow(probe: probe, customPath: customPath) }
    private var identifier: String { adapter == .codex ? "agent-row-codex" : "agent-row-claude" }

    var body: some View {
        Section {
            header
            if isExpanded { settingsRows }
        } header: {
            if showsTitle { Text("Agents") }
        }
    }

    private var header: some View {
        HStack(spacing: 8) {
            Button(action: toggle) {
                Image(systemName: "chevron.right")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                    .rotationEffect(.degrees(isExpanded ? 90 : 0))
                    .frame(width: 12)
            }
            .buttonStyle(.plain)
            .accessibilityLabel(isExpanded ? "Hide \(name) settings" : "Show \(name) settings")
            // On the name: an id on the whole row would replace the ids of its controls.
            Text(name)
                .fontWeight(.medium)
                .accessibilityIdentifier(identifier)
            Spacer()
            if model.probing.contains(key) { ProgressView().controlSize(.small) }
            HStack(spacing: 5) {
                Circle().fill(statusColor).frame(width: 7, height: 7)
                Text(statusText).foregroundStyle(statusColor)
            }
            .help(AgentProgram.detail(probe: probe) ?? "")
        }
        .contentShape(Rectangle())
        .onTapGesture(perform: toggle)
    }

    @ViewBuilder
    private var settingsRows: some View {
        modelRows
        // A tier decides the effort itself.
        if model.settings.choice(for: adapter).modelTier == nil {
            Picker("Effort", selection: effortBinding) {
                Text("Default").tag("")
                ForEach(agentEffortLevels(adapter: adapter), id: \.self) { Text($0).tag($0) }
            }
        }
        if !model.settings.profiles.isEmpty {
            Picker("Profile", selection: profileBinding) {
                Text("None").tag("")
                ForEach(model.settings.profiles) { Text($0.name).tag($0.id) }
            }
        }
        if showsProgramRow { programRow }
        // Only once a check has found nothing, not while one is still to come.
        if let probe, probe.binaryPath == nil {
            commandRow("Install", agentInstallHint(adapter: adapter))
        }
        if probe?.auth == .signedOut {
            commandRow("Sign in", agentSignInCommand(adapter: adapter))
        }
        ForEach(AgentProgram.messages(probe: probe), id: \.self) { message in
            Text(message).font(.caption).foregroundStyle(.secondary)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        actionRow
    }

    /// The agent's own default, a tier, a model family, or any name typed in.
    @ViewBuilder
    private var modelRows: some View {
        Picker("Model", selection: modelSelectionBinding) {
            Text("Default").tag(AgentModelSelection.standard)
            if !tiers.isEmpty {
                Divider()
                ForEach(tiers, id: \.self) { Text($0.title).tag(AgentModelSelection.tier($0)) }
            }
            if !families.isEmpty {
                Divider()
                ForEach(families, id: \.self) { Text($0).tag(AgentModelSelection.family($0)) }
            }
            Divider()
            Text("Custom…").tag(AgentModelSelection.custom)
        }
        if modelSelection == .custom {
            TextField("Custom model", text: customModelBinding, prompt: Text("Model name"))
        }
        // Only after a check, which is what lists the models.
        if probe != nil,
           let note = AgentProgram.unavailableNote(
               family: model.modelSetting(for: adapter).unavailable, agent: name)
        {
            Text(note).font(.caption).foregroundStyle(.secondary)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    /// The tiers that can run, and the saved one even when it can't, so the popup can show it.
    private var tiers: [AgentModelTier] {
        let offered = agentOfferedTiers(adapter: adapter, available: probe?.models ?? [])
        let saved = model.settings.choice(for: adapter).modelTier
        return AgentModelTier.allChoices.filter { offered.contains($0) || $0 == saved }
    }

    /// Like `tiers`, for the model families.
    private var families: [String] {
        let offered = agentOfferedFamilies(adapter: adapter, available: probe?.models ?? [])
        let saved = model.settings.choice(for: adapter).model
        return agentModelFamilies(adapter: adapter).filter { offered.contains($0) || $0 == saved }
    }

    private var programRow: some View {
        LabeledContent("Program") {
            HStack {
                if let path = probe?.binaryPath ?? customPath {
                    let version = probe?.version.map { " (\(AgentProgram.shortVersion($0)))" } ?? ""
                    Text(AgentProgram.shortPath(path, home: NSHomeDirectory()) + version)
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .help(AgentProgram.detail(probe: probe) ?? path)
                } else {
                    Text(probe == nil ? "Not checked" : "Not found")
                }
                Menu("Change…") {
                    Button("Choose program…", action: chooseProgram)
                    Button("Use the one found", action: useFoundProgram)
                        .disabled(customPath == nil)
                }
                .fixedSize()
                .accessibilityIdentifier("agent-browse")
            }
        }
    }

    private var actionRow: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                // With no Program row, this is how a different program is chosen.
                if !showsProgramRow {
                    Menu {
                        Button("Choose program…", action: chooseProgram)
                    } label: {
                        Image(systemName: "ellipsis.circle")
                    }
                    .menuStyle(.borderlessButton)
                    .menuIndicator(.hidden)
                    .fixedSize()
                    .help("More")
                    .accessibilityLabel("More")
                    .accessibilityIdentifier("agent-browse")
                }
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
        }
    }

    private func toggle() {
        withAnimation { isExpanded.toggle() }
    }

    private func chooseProgram() {
        guard let url = pickProgram(startingIn: probe?.binaryPath ?? customPath) else { return }
        change { $0.customPath = url.path }
        Task { await model.recheck(adapter) }
    }

    private func useFoundProgram() {
        change { $0.customPath = nil }
        Task { await model.recheck(adapter) }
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

    private var modelSelection: AgentModelSelection {
        let choice = model.settings.choice(for: adapter)
        return .of(
            tier: choice.modelTier, model: choice.model,
            families: agentModelFamilies(adapter: adapter), choseCustom: choseCustomModel)
    }

    private var modelSelectionBinding: Binding<AgentModelSelection> {
        Binding(
            get: { modelSelection },
            set: { selection in
                // SwiftUI can set the value already shown, which must not clear a typed name.
                guard selection != modelSelection else { return }
                choseCustomModel = selection == .custom
                change { choice in
                    choice.modelTier = nil
                    // Custom starts empty, which runs the agent's own default until a name is typed.
                    choice.model = nil
                    switch selection {
                    case .tier(let tier): choice.modelTier = tier
                    case .family(let family): choice.model = family
                    case .standard, .custom: break
                    }
                }
            })
    }

    private var customModelBinding: Binding<String> {
        Binding(
            get: { model.settings.choice(for: adapter).model ?? "" },
            set: { value in
                choseCustomModel = true
                change { $0.model = value.isEmpty ? nil : value }
            })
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
