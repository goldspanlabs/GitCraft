import AppKit
import SwiftUI

/// Contents of the app's Settings window (GitCraft ▸ Settings… / ⌘,): General and Agents tabs.
struct SettingsView: View {
    var body: some View {
        TabView {
            GeneralSettingsView()
                .tabItem { Label("General", systemImage: "gearshape") }
            AgentsSettingsView()
                .tabItem { Label("Agents", systemImage: "sparkles") }
                .accessibilityIdentifier("agents-settings")
        }
    }
}

/// The original settings form, now the General tab.
struct GeneralSettingsView: View {
    @AppStorage(AppearancePreference.storageKey)
    private var appearanceRaw = AppearancePreference.system.rawValue

    @AppStorage(showAvatarsStorageKey) private var showAvatars = false
    @AppStorage(AutoFetchInterval.storageKey) private var autoFetchMinutes = 0
    @AppStorage(GitPreferences.fetchIncludeTagsKey) private var fetchIncludeTags = false
    @AppStorage(GitPreferences.autoStageOnCommitKey) private var autoStageOnCommit = true
    @AppStorage(BranchSpaceReplacement.storageKey) private var spaceReplacementRaw = BranchSpaceReplacement.dash.rawValue
    @AppStorage(CommitSortPreference.storageKey) private var commitSortRaw = CommitSortPreference.defaultValue.rawValue
    @AppStorage(PullStrategyPreference.storageKey) private var pullStrategyRaw = PullStrategyPreference.gitConfig.rawValue
    @AppStorage(UpdateChecker.automaticChecksKey) private var checkForUpdates = true

    private var appearance: AppearancePreference {
        AppearancePreference(rawValue: appearanceRaw) ?? .system
    }

    private var appearanceBinding: Binding<AppearancePreference> {
        Binding(
            get: { appearance },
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

                Text(appearance.detail)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            } header: {
                Text("General")
            }

            Section {
                Picker("When pulling", selection: $pullStrategyRaw) {
                    ForEach(PullStrategyPreference.allCases) { option in
                        Text(option.title).tag(option.rawValue)
                    }
                }
                Text((PullStrategyPreference(rawValue: pullStrategyRaw) ?? .gitConfig).detail)
                    .font(.caption)
                    .foregroundStyle(.secondary)

                Picker("Fetch remotes", selection: $autoFetchMinutes) {
                    ForEach(AutoFetchInterval.allCases) { option in
                        Text(option.title).tag(option.rawValue)
                    }
                }
                Toggle("Always include tags when fetching", isOn: $fetchIncludeTags)
                Toggle("Stage all changes when committing", isOn: $autoStageOnCommit)
                Text("When on and nothing is staged, Commit stages every change first. Files you stage yourself are always committed alone.")
                    .font(.caption)
                    .foregroundStyle(.secondary)

                Picker("Space in branch names", selection: $spaceReplacementRaw) {
                    ForEach(BranchSpaceReplacement.allCases) { option in
                        Text(option.title).tag(option.rawValue)
                    }
                }
            } header: {
                Text("Git")
            }

            Section {
                Picker("Sort commits", selection: $commitSortRaw) {
                    ForEach(CommitSortPreference.allCases) { option in
                        Text(option.title).tag(option.rawValue)
                    }
                }
                .pickerStyle(.segmented)
                Text((CommitSortPreference(rawValue: commitSortRaw) ?? .defaultValue).detail)
                    .font(.caption)
                    .foregroundStyle(.secondary)

                Toggle("Show author avatars", isOn: $showAvatars)
                Text("Looks up avatars on Gravatar and GitHub using a hash of the author's email address, or their GitHub username. When off, nothing is sent and no avatars are shown.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            } header: {
                Text("Commits")
            }

            Section {
                Toggle("Check for updates automatically", isOn: $checkForUpdates)
                Text("Asks GitHub for the latest release when GitCraft opens, at most once a day. Nothing is downloaded or installed for you.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            } header: {
                Text("Updates")
            }

            if let licensesURL = Bundle.main.url(forResource: "THIRD_PARTY_LICENSES", withExtension: "txt") {
                Section {
                    Button("Open Source Licenses…") {
                        NSWorkspace.shared.open(licensesURL)
                    }
                } header: {
                    Text("About")
                }
            }
        }
        .formStyle(.grouped)
        .scrollDisabled(true)
        .frame(width: 420)
        .fixedSize(horizontal: false, vertical: true)
        .preferredColorScheme(appearance.colorScheme)
    }
}
