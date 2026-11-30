import SwiftUI

/// Settings ▸ Git: how GitCraft pulls, fetches, commits and names branches.
struct GitSettingsView: View {
    @AppStorage(PullStrategyPreference.storageKey) private var pullStrategyRaw = PullStrategyPreference.gitConfig.rawValue
    @AppStorage(AutoFetchInterval.storageKey) private var autoFetchMinutes = 0
    @AppStorage(GitPreferences.fetchIncludeTagsKey) private var fetchIncludeTags = false
    @AppStorage(GitPreferences.autoStageOnCommitKey) private var autoStageOnCommit = true
    @AppStorage(BranchSpaceReplacement.storageKey) private var spaceReplacementRaw = BranchSpaceReplacement.dash.rawValue

    var body: some View {
        Form {
            Section {
                Picker(selection: $pullStrategyRaw) {
                    ForEach(PullStrategyPreference.allCases) { option in
                        Text(option.title).tag(option.rawValue)
                    }
                } label: {
                    SettingLabel(
                        "When pulling",
                        caption: (PullStrategyPreference(rawValue: pullStrategyRaw) ?? .gitConfig).detail)
                }
                Picker("Fetch remotes", selection: $autoFetchMinutes) {
                    ForEach(AutoFetchInterval.allCases) { option in
                        Text(option.title).tag(option.rawValue)
                    }
                }
                Toggle("Always include tags when fetching", isOn: $fetchIncludeTags)
            } header: {
                Text("Remotes")
            }

            Section {
                Toggle(isOn: $autoStageOnCommit) {
                    SettingLabel("Stage all changes when committing", caption: "Only when nothing is staged.")
                }
                Picker("Space in branch names", selection: $spaceReplacementRaw) {
                    ForEach(BranchSpaceReplacement.allCases) { option in
                        Text(option.title).tag(option.rawValue)
                    }
                }
            } header: {
                Text("Committing and branching")
            }
        }
        .formStyle(.grouped)
        .scrollDisabled(true)
        .frame(width: SettingsLayout.width)
        .fixedSize(horizontal: false, vertical: true)
    }
}
