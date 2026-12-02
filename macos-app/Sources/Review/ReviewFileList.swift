import SwiftUI

/// The files of a review's diff, in the same tree as elsewhere in the bottom pane.
struct ReviewFileList: View {
    let files: [ReviewViewFile]
    /// Comments whose file is not in the diff, listed under an entry of their own.
    var outsideCount = 0
    /// How many of those are unresolved.
    var outsideOpen = 0
    @Binding var selection: String?
    @Binding var collapsedFolderPaths: Set<String>
    /// A file was clicked, even if it was the chosen one already.
    var onClick: (String) -> Void = { _ in }

    var body: some View {
        let byPath = Dictionary(files.map { ($0.path, $0) }, uniquingKeysWith: { first, _ in first })
        return ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 2) {
                    FileTreeRows(
                        changes: ReviewFileTree.changes(files),
                        collapsedFolderPaths: $collapsedFolderPaths,
                        folderControl: { _ in EmptyView() }
                    ) { change, name, depth in
                        fileRow(change, name: name, depth: depth, file: byPath[change.path])
                    }
                    if outsideCount > 0 { outsideRow.id(ReviewResults.outsidePath) }
                }
                .padding(.vertical, 4)
            }
            .onChange(of: selection) {
                if let selection { proxy.scrollTo(selection) }
            }
        }
    }

    private func fileRow(_ change: FileChange, name: String, depth: Int, file: ReviewViewFile?) -> some View {
        Button {
            selection = change.path
            onClick(change.path)
        } label: {
            FileTreeFileLabel(
                change: change, name: name, depth: depth, isSelected: selection == change.path,
                trailing: file.map { AnyView(counts($0)) }
            ) {
                EmptyView()
            }
        }
        .buttonStyle(.plain)
        .help(change.path)
        .accessibilityIdentifier("review-file:\(change.path)")
    }

    private func counts(_ file: ReviewViewFile) -> some View {
        HStack(spacing: 8) {
            if file.openComments > 0 {
                commentCount(Int(file.openComments))
            }
            Text("+\(file.additions)")
                .foregroundStyle(.green)
            Text("−\(file.deletions)")
                .foregroundStyle(.red)
        }
        .font(.caption.monospacedDigit())
        .fixedSize()
    }

    private var outsideRow: some View {
        Button {
            selection = ReviewResults.outsidePath
        } label: {
            HStack(spacing: 8) {
                Text("Outside the diff")
                    .font(.system(size: 12))
                    .foregroundStyle(.secondary)
                Spacer(minLength: 4)
                if outsideOpen > 0 {
                    commentCount(outsideOpen)
                        .font(.caption.monospacedDigit())
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 4)
            .background(selection == ReviewResults.outsidePath ? Color.accentColor.opacity(0.18) : Color.clear)
            .cornerRadius(4)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 10)
        .help("Comments on files that are not in this diff")
        .accessibilityIdentifier("review-file-outside")
    }

    private func commentCount(_ count: Int) -> some View {
        Label("\(count)", systemImage: "bubble.left")
            .foregroundStyle(.secondary)
            .accessibilityLabel("\(count) comment\(count == 1 ? "" : "s")")
    }
}
