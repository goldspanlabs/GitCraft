import SwiftUI

/// The files of a review's diff, in the order they are best read.
struct ReviewFileList: View {
    let files: [ReviewViewFile]
    @Binding var selection: String?

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(spacing: 1) {
                    ForEach(files, id: \.path) { row($0).id($0.path) }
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
                Text("+\(file.additions)")
                    .foregroundStyle(.green)
                Text("−\(file.deletions)")
                    .foregroundStyle(.red)
            }
            .font(.caption.monospacedDigit())
            .padding(.horizontal, 6)
            .padding(.vertical, 4)
            .background(
                RoundedRectangle(cornerRadius: 5)
                    .fill(selection == file.path ? Color.accentColor.opacity(0.18) : Color.clear))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 4)
        .help(file.path)
        .accessibilityIdentifier("review-file:\(file.path)")
    }
}
