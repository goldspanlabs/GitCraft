import SwiftUI

/// Sizes shared by the Settings tabs, so the window keeps one width.
enum SettingsLayout {
    static let width: CGFloat = 520
    /// The tallest a tab that can grow gets before it scrolls.
    static let maxHeight: CGFloat = 560
}

/// Contents of the app's Settings window (GitCraft ▸ Settings… / ⌘,): General, Git and Agents tabs.
struct SettingsView: View {
    /// Which tab is showing, so another window can open Settings on one.
    static let tabKey = "settingsTab"
    static let generalTab = "general"
    static let gitTab = "git"
    static let agentsTab = "agents"
    static let githubTab = "github"

    @AppStorage(SettingsView.tabKey) private var selectedTab = SettingsView.generalTab
    @AppStorage(AppearancePreference.storageKey)
    private var appearanceRaw = AppearancePreference.system.rawValue

    var body: some View {
        TabView(selection: $selectedTab) {
            GeneralSettingsView()
                .tabItem { Label("General", systemImage: "gearshape") }
                .tag(Self.generalTab)
            GitSettingsView()
                .tabItem { Label("Git", systemImage: "arrow.triangle.branch") }
                .tag(Self.gitTab)
            AgentsSettingsView()
                .tabItem { Label("Agents", systemImage: "sparkles") }
                // A container of its own, so the identifier does not replace the controls' ones.
                .accessibilityElement(children: .contain)
                .accessibilityIdentifier("agents-settings")
                .tag(Self.agentsTab)
            GitHubSettingsView()
                .tabItem { Label("GitHub", systemImage: "person.crop.circle") }
                .tag(Self.githubTab)
        }
        .preferredColorScheme((AppearancePreference(rawValue: appearanceRaw) ?? .system).colorScheme)
    }
}

/// A setting's name with a short explanation under it, used as a control's label.
struct SettingLabel: View {
    let title: String
    let caption: String

    init(_ title: String, caption: String) {
        self.title = title
        self.caption = caption
    }

    var body: some View {
        Text(title)
        Text(caption)
    }
}
