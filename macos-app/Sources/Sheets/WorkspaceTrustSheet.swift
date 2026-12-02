import SwiftUI

/// Explicit user trust confirmation sheet shown before running any shell command defined in a
/// repository's `.gitcraft/workspace.toml`. Always displays ALL commands defined in the repo's
/// `.gitcraft/workspace.toml` covered by `repoConfigHash` (even if locally overridden) so a
/// local override can never hide an unseen repo command.
struct WorkspaceTrustSheet: View {
    @ObservedObject var tab: RepoTab
    let worktreePath: String
    let config: WorkspaceConfig
    let launchTerminalCommand: Bool
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        ActionSheetLayout(
            title: "Trust Workspace Configuration?",
            subtitle: "This repository includes a .gitcraft/workspace.toml file that defines shell commands. Review every repository command covered by this trust grant before running.",
            confirmLabel: "Trust and Run",
            confirmDisabled: config.repoConfigHash == nil,
            onCancel: { dismiss() },
            onConfirm: trustAndRun
        ) {
            VStack(alignment: .leading, spacing: 10) {
                VStack(alignment: .leading, spacing: 3) {
                    Text("Repository: \(tab.repoPath)")
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                    if let hash = config.repoConfigHash {
                        Text("SHA-256: \(hash)")
                            .font(.system(size: 10, design: .monospaced))
                            .foregroundStyle(.tertiary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                    if config.hasLocalOverride {
                        Text("Note: A local override file is also present; trust covers the repository commands listed below.")
                            .font(.system(size: 11))
                            .foregroundStyle(.orange)
                    }
                }

                VStack(alignment: .leading, spacing: 6) {
                    ForEach(Array(config.repoCommands.enumerated()), id: \.offset) { _, item in
                        commandRow(label: item.label, command: item.command)
                    }
                }
                .padding(10)
                .frame(width: 480, alignment: .leading)
                .background(
                    RoundedRectangle(cornerRadius: 6)
                        .fill(Color(nsColor: .textBackgroundColor))
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 6)
                        .stroke(Color(nsColor: .separatorColor), lineWidth: 1)
                )
            }
        }
    }

    private func commandRow(label: String, command: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(label)
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(.secondary)
            Text(command)
                .font(.system(size: 12, design: .monospaced))
                .foregroundStyle(.primary)
                .textSelection(.enabled)
        }
    }

    private func trustAndRun() {
        guard let hash = config.repoConfigHash else { return }
        do {
            let current = try tab.session.getWorkspaceConfig(worktreePath: worktreePath)
            guard current.repoConfigHash == hash else {
                dismiss()
                tab.showError(
                    GitCraftError.Message(
                        msg: ".gitcraft/workspace.toml changed on disk. Review the updated commands before trusting."
                    )
                )
                return
            }
            try tab.session.trustWorkspaceConfig(configHash: hash)
            tab.refreshWorktrees()
            dismiss()
            if launchTerminalCommand {
                WorkspaceTerminalStore.shared.launchTrustedDefaultCommand(for: worktreePath, in: tab)
            } else {
                WorkspaceServiceRunner.shared.startServices(for: worktreePath, in: tab)
            }
        } catch {
            tab.showError(error)
        }
    }
}
