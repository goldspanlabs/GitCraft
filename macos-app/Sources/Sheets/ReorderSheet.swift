import SwiftUI

/// Both lists mirror the history table's newest-first display order.
struct ReorderSheet: View {
    @ObservedObject var tab: RepoTab
    let preview: ReorderPreview
    let checkout: String
    @Environment(\.dismiss) private var dismiss

    private var branch: String {
        (preview.head.branch ?? "").replacingOccurrences(of: "refs/heads/", with: "")
    }

    var body: some View {
        ActionSheetLayout(title: "Reorder commits", subtitle: "Rewrite unpublished history on \(branch)",
                          confirmLabel: "Reorder", confirmDisabled: tab.isBusy,
                          onCancel: { dismiss() }, onConfirm: {
                              tab.executeReorder(preview, checkout: checkout)
                              dismiss()
                          }) {
            VStack(alignment: .leading, spacing: 12) {
                HStack(alignment: .top, spacing: 16) {
                    orderList("Current order", commits: preview.before)
                    orderList("Proposed order", commits: preview.after)
                }
                Text("Newest first. All listed commits receive new IDs. Other branch refs stay in place.")
                    .font(.caption).foregroundStyle(.secondary)
                Text("Reapplying commits may cause conflicts. Resolve them and Continue, or Abort to restore the original history. Undo is available after completion.")
                    .font(.caption).foregroundStyle(.secondary)
            }
            .frame(width: 660)
            .accessibilityIdentifier("reorder-preview")
        }
    }

    private func orderList(_ title: String, commits: [SquashCommit]) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title).font(.headline)
            CommitListPanel(items: commits.reversed().map {
                .init(oid: $0.oidHex, shortOid: $0.shortOid,
                      summary: ($0.oidHex == preview.movedOid ? "↕ " : "") + $0.summary)
            }, rows: commits.count, limit: 8)
        }
        .frame(maxWidth: .infinity)
    }
}
