import SwiftUI

enum WorkspaceRenameMode: Identifiable {
    case label(WorkspaceInfo)
    case branch(WorkspaceInfo, currentBranch: String)
    case folder(WorkspaceInfo)

    var id: String {
        switch self {
        case let .label(ws): return "rename-label-\(ws.path)"
        case let .branch(ws, current): return "rename-branch-\(ws.path)-\(current)"
        case let .folder(ws): return "rename-folder-\(ws.path)"
        }
    }
}

/// Sheet for renaming a workspace's custom label, its checked-out branch (`git branch -m`),
/// or a linked worktree's folder on disk (`git worktree move`).
struct RenameWorkspaceSheet: View {
    @ObservedObject var tab: RepoTab
    let mode: WorkspaceRenameMode
    @Environment(\.dismiss) private var dismiss

    @State private var inputText: String
    @State private var alsoRenameFolder: Bool
    @FocusState private var isFocused: Bool

    init(tab: RepoTab, mode: WorkspaceRenameMode) {
        self.tab = tab
        self.mode = mode
        switch mode {
        case let .label(ws):
            _inputText = State(initialValue: ws.label ?? "")
            _alsoRenameFolder = State(initialValue: false)
        case let .branch(ws, currentBranch):
            _inputText = State(initialValue: currentBranch)
            // Default to keeping the linked worktree folder in sync when it already follows
            // the `<repo>-<branch>` naming convention.
            let suggested = NewWorktreeSheet.suggestedPath(repoPath: tab.repoPath, suffix: currentBranch)
            let expectedFolderName = URL(fileURLWithPath: suggested).lastPathComponent
            let currentFolderName = URL(fileURLWithPath: ws.path).lastPathComponent
            let matchesConvention = !ws.isMain
                && !ws.isLocked
                && currentFolderName == expectedFolderName
            _alsoRenameFolder = State(initialValue: matchesConvention)
        case let .folder(ws):
            _inputText = State(initialValue: URL(fileURLWithPath: ws.path).lastPathComponent)
            _alsoRenameFolder = State(initialValue: false)
        }
    }

    private var trimmed: String {
        inputText.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var title: String {
        switch mode {
        case .label: return "Rename Workspace Label"
        case .branch: return "Rename Branch"
        case .folder: return "Rename Worktree Folder"
        }
    }

    private var subtitle: String {
        switch mode {
        case let .label(ws):
            let fallback = ws.isMain ? "main checkout" : "slot \(ws.slot)"
            return "Set a custom label shown below the branch name. Leave blank to restore “\(fallback)”."
        case let .branch(_, current):
            return "Renames local branch “\(current)” in place using git branch -m."
        case .folder:
            return "Moves this linked worktree folder on disk with git worktree move while keeping its slot, ports, and label. Running terminals and services in this workspace will be stopped."
        }
    }

    private var confirmLabel: String {
        switch mode {
        case .label: return "Save Label"
        case .branch: return "Rename Branch"
        case .folder: return "Rename Folder"
        }
    }

    private var isConfirmDisabled: Bool {
        switch mode {
        case let .label(ws):
            let current = ws.label ?? ""
            return trimmed == current
        case let .branch(_, current):
            return trimmed.isEmpty || trimmed == current
        case let .folder(ws):
            let currentName = URL(fileURLWithPath: ws.path).lastPathComponent
            return trimmed.isEmpty
                || trimmed == currentName
                || trimmed.contains("/")
                || trimmed == "."
                || trimmed == ".."
        }
    }

    private var destinationFolderPath: String? {
        guard !trimmed.isEmpty else { return nil }
        switch mode {
        case .label:
            return nil
        case let .branch(ws, _):
            guard !ws.isMain, !ws.isLocked else { return nil }
            let suggested = NewWorktreeSheet.suggestedPath(repoPath: tab.repoPath, suffix: trimmed)
            let suggestedName = URL(fileURLWithPath: suggested).lastPathComponent
            let parent = URL(fileURLWithPath: ws.path).deletingLastPathComponent()
            return parent.appendingPathComponent(suggestedName).path
        case let .folder(ws):
            let parent = URL(fileURLWithPath: ws.path).deletingLastPathComponent()
            return parent.appendingPathComponent(trimmed).path
        }
    }

    var body: some View {
        ActionSheetLayout(
            title: title,
            subtitle: subtitle,
            confirmLabel: confirmLabel,
            confirmDisabled: isConfirmDisabled || tab.isBusy,
            onCancel: { dismiss() },
            onConfirm: submit
        ) {
            VStack(alignment: .leading, spacing: 8) {
                TextField(fieldPlaceholder, text: $inputText)
                    .textFieldStyle(.roundedBorder)
                    .focused($isFocused)
                    .frame(minWidth: 380, maxWidth: .infinity)
                    .onChange(of: inputText) { _, newValue in
                        if case .branch = mode,
                           let replacement = BranchSpaceReplacement.current.replacement,
                           newValue.contains(" ")
                        {
                            inputText = newValue.replacingOccurrences(of: " ", with: replacement)
                        }
                    }
                    .onSubmit {
                        if !isConfirmDisabled && !tab.isBusy {
                            submit()
                        }
                    }

                if case let .branch(ws, _) = mode, !ws.isMain, !ws.isLocked {
                    Toggle("Also rename worktree folder", isOn: $alsoRenameFolder)
                        .font(.system(size: 12.5))
                        .padding(.top, 2)

                    if alsoRenameFolder, let destination = destinationFolderPath {
                        Text("New path: \(destination)")
                            .font(.system(size: 11, design: .monospaced))
                            .foregroundStyle(.secondary)
                            .lineLimit(2)
                            .truncationMode(.middle)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }

                if case let .folder(ws) = mode {
                    let preview = destinationFolderPath ?? ws.path
                    Text("New path: \(preview)")
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                        .truncationMode(.middle)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .onAppear {
            isFocused = true
        }
    }

    private var fieldPlaceholder: String {
        switch mode {
        case let .label(ws):
            return ws.isMain ? "main checkout" : "slot \(ws.slot)"
        case .branch:
            return "new-branch-name"
        case .folder:
            return "folder-name"
        }
    }

    private func submit() {
        switch mode {
        case let .label(ws):
            tab.setWorkspaceLabel(trimmed.isEmpty ? nil : trimmed, for: ws.path)
            dismiss()
        case let .branch(ws, current):
            let moveDest = alsoRenameFolder ? destinationFolderPath : nil
            tab.renameWorkspaceBranch(
                from: current,
                to: trimmed,
                alsoMoveWorktreeFrom: moveDest != nil ? ws.path : nil,
                to: moveDest
            )
            dismiss()
        case let .folder(ws):
            guard let destination = destinationFolderPath else { return }
            tab.moveWorkspaceFolder(from: ws.path, to: destination)
            dismiss()
        }
    }
}
