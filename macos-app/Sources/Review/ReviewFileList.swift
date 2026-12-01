import SwiftUI

/// The files of a review's diff, in the order they are best read.
struct ReviewFileList: View {
    let files: [ReviewViewFile]
    /// Comments whose file is not in the diff, listed under an entry of their own.
    var outsideCount = 0
    @Binding var selection: String?

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(spacing: 1) {
                    ForEach(files, id: \.path) { row($0).id($0.path) }
                    if outsideCount > 0 { outsideRow.id(ReviewResults.outsidePath) }
                }
                .padding(.vertical, 4)
            }
            .onChange(of: selection) {
                if let selection { proxy.scrollTo(selection) }
            }
        }
    }

    private func row(_ file: ReviewViewFile) -> some View {
        Button {
            selection = file.path
        } label: {
            HStack(spacing: 8) {
                MiddleTruncatedText(file.path)
                    .font(.system(size: 12))
                Spacer(minLength: 4)
                if file.openComments > 0 {
                    commentCount(Int(file.openComments))
                }
                Text("+\(file.additions)")
                    .foregroundStyle(.green)
                Text("−\(file.deletions)")
                    .foregroundStyle(.red)
            }
            .font(.caption.monospacedDigit())
            .modifier(ListRow(isSelected: selection == file.path))
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 4)
        .help(file.path)
        .accessibilityIdentifier("review-file:\(file.path)")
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
                commentCount(outsideCount)
            }
            .modifier(ListRow(isSelected: selection == ReviewResults.outsidePath))
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 4)
        .help("Comments on files that are not in this diff")
        .accessibilityIdentifier("review-file-outside")
    }

    private func commentCount(_ count: Int) -> some View {
        Label("\(count)", systemImage: "bubble.left")
            .foregroundStyle(.secondary)
            .accessibilityLabel("\(count) comment\(count == 1 ? "" : "s")")
    }
}

/// A row of the file list, with the highlight of the chosen one.
private struct ListRow: ViewModifier {
    let isSelected: Bool

    func body(content: Content) -> some View {
        content
            .padding(.horizontal, 6)
            .padding(.vertical, 4)
            .background(
                RoundedRectangle(cornerRadius: 5)
                    .fill(isSelected ? Color.accentColor.opacity(0.18) : Color.clear))
            .contentShape(Rectangle())
    }
}
