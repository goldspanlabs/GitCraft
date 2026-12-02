import SwiftUI

/// What the latest review said, with the earlier ones behind a disclosure.
struct ReviewSummaryList: View {
    /// Newest first.
    let summaries: [ReviewSummaryModel]
    @State private var showsEarlier = false

    var body: some View {
        if let latest = summaries.first {
            VStack(alignment: .leading, spacing: 6) {
                row(latest)
                if summaries.count > 1 {
                    DisclosureGroup("Earlier reviews", isExpanded: $showsEarlier) {
                        ScrollView {
                            VStack(alignment: .leading, spacing: 6) {
                                ForEach(summaries.dropFirst()) { row($0) }
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        .frame(maxHeight: 120)
                    }
                    .foregroundStyle(.secondary)
                }
            }
            .font(.system(size: 12))
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 10)
            .padding(.vertical, 8)
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("review-summary")
            Divider()
        }
    }

    private func row(_ summary: ReviewSummaryModel) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            if !summary.text.isEmpty {
                Text(summary.text)
                    .foregroundStyle(.primary)
                    .textSelection(.enabled)
            }
            Text(summary.counts)
                .font(.caption)
                .foregroundStyle(.secondary)
        }
        .fixedSize(horizontal: false, vertical: true)
    }
}
