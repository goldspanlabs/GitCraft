import AppKit

/// Asks for one folder in the standard open panel, starting in `directory` when given.
/// Returns nil when the person cancels.
@MainActor
func pickFolder(
    prompt: String = "Choose",
    canCreateFolders: Bool = true,
    startingIn directory: URL? = nil
) -> URL? {
    let panel = NSOpenPanel()
    panel.canChooseDirectories = true
    panel.canChooseFiles = false
    panel.canCreateDirectories = canCreateFolders
    panel.allowsMultipleSelection = false
    panel.prompt = prompt
    if let directory {
        panel.directoryURL = directory
    }
    guard panel.runModal() == .OK else { return nil }
    return panel.url
}

/// Asks for one program file, starting beside `current` when given. A symbolic link is kept as
/// chosen, so a path that an updater repoints stays right. Returns nil when the person cancels.
@MainActor
func pickProgram(startingIn current: String?) -> URL? {
    let panel = NSOpenPanel()
    panel.canChooseDirectories = false
    panel.canChooseFiles = true
    panel.allowsMultipleSelection = false
    panel.resolvesAliases = false
    // Agents are often installed under a hidden folder such as ~/.local/bin.
    panel.showsHiddenFiles = true
    panel.prompt = "Choose"
    if let current {
        panel.directoryURL = URL(fileURLWithPath: current).deletingLastPathComponent()
    }
    guard panel.runModal() == .OK else { return nil }
    return panel.url
}
