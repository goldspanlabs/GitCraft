import SwiftUI

/// The environment profiles, opened from Settings ▸ Agents ▸ Manage….
struct ProfilesSheet: View {
    @ObservedObject var model: AgentModel
    @Environment(\.dismiss) private var dismiss
    /// Measured from the form, as in the Agents pane.
    @State private var contentHeight: CGFloat = 160

    var body: some View {
        VStack(spacing: 0) {
            Form {
                ProfilesSection(model: model)
                // The pane behind the sheet shows this too, but it is covered while the sheet is up.
                if let error = model.settingsError {
                    Section { Text(error).foregroundStyle(.red).font(.caption) }
                }
            }
            .formStyle(.grouped)
            .onScrollGeometryChange(for: CGFloat.self) { geometry in
                geometry.contentSize.height + geometry.contentInsets.top + geometry.contentInsets.bottom
            } action: { _, height in
                if height > 0 { contentHeight = height }
            }
            // Room is left for the Done button, so the sheet stays within the window's limit.
            .frame(height: min(contentHeight, SettingsLayout.maxHeight - 100))
            Divider()
            HStack {
                Spacer()
                // Escape, not Return: Return saves the secret or name being typed.
                Button("Done") { dismiss() }
                    .keyboardShortcut(.cancelAction)
            }
            .padding(12)
        }
        .frame(width: SettingsLayout.width - 40)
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
