import AppKit
import SwiftUI

/// Settings ▸ General: how the app looks, how history is shown, and updates.
struct GeneralSettingsView: View {
    @AppStorage(AppearancePreference.storageKey)
    private var appearanceRaw = AppearancePreference.system.rawValue

    @AppStorage(showAvatarsStorageKey) private var showAvatars = false
    @AppStorage(CommitSortPreference.storageKey) private var commitSortRaw = CommitSortPreference.defaultValue.rawValue
    @AppStorage(UpdateChecker.automaticChecksKey) private var checkForUpdates = true

    private var appearanceBinding: Binding<AppearancePreference> {
        Binding(
            get: { AppearancePreference(rawValue: appearanceRaw) ?? .system },
            set: { newValue in
                appearanceRaw = newValue.rawValue
                AppearancePreference.apply(newValue)
            }
        )
    }

    var body: some View {
        Form {
            Section {
                Picker("Appearance", selection: appearanceBinding) {
                    ForEach(AppearancePreference.allCases) { option in
                        Text(option.title).tag(option)
                    }
                }
                .pickerStyle(.segmented)
            }

            Section {
                Picker("Sort commits", selection: $commitSortRaw) {
                    ForEach(CommitSortPreference.allCases) { option in
                        Text(option.title).tag(option.rawValue)
                    }
                }
                .help((CommitSortPreference(rawValue: commitSortRaw) ?? .defaultValue).detail)

                Toggle(isOn: $showAvatars) {
                    SettingLabel(
                        "Show author avatars",
                        caption: "Sends a hash of the author's email, or their GitHub username, to Gravatar and GitHub.")
                }
            } header: {
                Text("History")
            }

            Section {
                Toggle(isOn: $checkForUpdates) {
                    SettingLabel(
                        "Check for updates automatically",
                        caption: "Asks GitHub once a day. Nothing is installed.")
                }
                if let licensesURL = Bundle.main.url(forResource: "THIRD_PARTY_LICENSES", withExtension: "txt") {
                    Button("Open Source Licenses…") {
                        NSWorkspace.shared.open(licensesURL)
                    }
                }
            } header: {
                Text("Updates")
            }
        }
        .formStyle(.grouped)
        .scrollDisabled(true)
        .frame(width: SettingsLayout.width)
        .fixedSize(horizontal: false, vertical: true)
    }
}
