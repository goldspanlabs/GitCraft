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
    @FocusState private var isFocused: Bool

    init(tab: RepoTab, mode: WorkspaceRenameMode) {
        self.tab = tab
        self.mode = mode
        switch mode {
        case let .label(ws):
            _inputText = State(initialValue: ws.label ?? "")
        case let .branch(_, currentBranch):
            _inputText = State(initialValue: currentBranch)
        case let .folder(ws):
            _inputText = State(initialValue: URL(fileURLWithPath: ws.path).lastPathComponent)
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
        guard case let .folder(ws) = mode, !trimmed.isEmpty else { return nil }
        let parent = URL(fileURLWithPath: ws.path).deletingLastPathComponent()
        return parent.appendingPathComponent(trimmed).path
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
                    .frame(width: 380)
                    .onSubmit {
                        if !isConfirmDisabled && !tab.isBusy {
                            submit()
                        }
                    }

                if case let .folder(ws) = mode {
                    let preview = destinationFolderPath ?? ws.path
                    Text("New path: \(preview)")
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                        .truncationMode(.middle)
                        .frame(width: 380, alignment: .leading)
                }
            }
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
        case let .branch(_, current):
            tab.renameWorkspaceBranch(from: current, to: trimmed)
            dismiss()
        case let .folder(ws):
            guard let destination = destinationFolderPath else { return }
            tab.moveWorkspaceFolder(from: ws.path, to: destination)
            dismiss()
        }
    }
}
