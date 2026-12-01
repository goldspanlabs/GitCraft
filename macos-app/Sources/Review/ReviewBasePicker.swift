import SwiftUI

/// Chooses a review's base from a searchable list of branches and tags.
struct ReviewBasePicker: View {
    let candidates: [ReviewBaseCandidate]
    let selection: ReviewRefChoice?
    let onSelect: (ReviewRefChoice) -> Void

    @State private var isOpen = false
    @State private var query = ""
    @FocusState private var isSearchFocused: Bool

    /// The candidates whose name contains `query`, ignoring case, in their order.
    static func matches(_ candidates: [ReviewBaseCandidate], query: String) -> [ReviewBaseCandidate] {
        let query = query.trimmed
        guard !query.isEmpty else { return candidates }
        return candidates.filter { $0.choice.name.localizedCaseInsensitiveContains(query) }
    }

    private static let groups: [(title: String, kind: ReviewRefKind)] = [
        ("Local", .local), ("Remote", .remote), ("Tags", .tag),
    ]

    var body: some View {
        Button {
            query = ""
            isOpen = true
        } label: {
            HStack(spacing: 6) {
                MiddleTruncatedText(selection?.name ?? "Choose a base")
                Image(systemName: "chevron.up.chevron.down")
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(.secondary)
            }
        }
        .disabled(candidates.isEmpty)
        .accessibilityIdentifier("review-base")
        .popover(isPresented: $isOpen, arrowEdge: .bottom) { list }
    }

    private var list: some View {
        let found = Self.matches(candidates, query: query)
        return VStack(alignment: .leading, spacing: 8) {
            TextField("Search branches and tags", text: $query)
                .textFieldStyle(.roundedBorder)
                .focused($isSearchFocused)
                .accessibilityIdentifier("review-base-search")

            ScrollView {
                LazyVStack(alignment: .leading, spacing: 2) {
                    ForEach(Self.groups, id: \.title) { group in
                        let inGroup = found.filter { $0.choice.kind == group.kind }
                        if !inGroup.isEmpty {
                            Text(group.title)
                                .font(.caption.weight(.semibold))
                                .foregroundStyle(.secondary)
                                .padding(.top, 6)
                            ForEach(inGroup, id: \.choice) { row($0) }
                        }
                    }
                    if found.isEmpty {
                        Text("Nothing matches.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(height: 260)
        }
        .padding(12)
        .frame(width: 340)
        .onAppear { isSearchFocused = true }
    }

    private func row(_ candidate: ReviewBaseCandidate) -> some View {
        Button {
            isOpen = false
            onSelect(candidate.choice)
        } label: {
            HStack(spacing: 6) {
                Image(systemName: "checkmark")
                    .opacity(candidate.choice == selection ? 1 : 0)
                MiddleTruncatedText(candidate.choice.name)
                Spacer()
                if let reason = candidate.disabledReason {
                    Text(reason)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            .font(.system(size: 13))
            .padding(.vertical, 3)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(candidate.disabledReason != nil)
    }
}
