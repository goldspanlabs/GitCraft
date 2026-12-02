import SwiftUI

/// A card and the row it goes under.
struct ReviewCardEntry: Equatable {
    let afterRow: Int
    let card: ReviewCardModel
    /// The first shown row of the lines it is about, when it is under one of them.
    var firstRow: Int? = nil

    /// The comment a file opens at: the first still unresolved, else the first.
    static func jumpTarget(_ entries: [ReviewCardEntry]) -> String? {
        (entries.first { $0.card.resolvedBy == nil } ?? entries.first)?.card.id
    }
}

/// Stands for hidden lines of a diff, and opens them.
struct ReviewGapRow: View {
    let title: String
    let onOpen: () -> Void
    let onShowAll: () -> Void

    var body: some View {
        HStack(spacing: 14) {
            Button(action: onOpen) {
                Label(title, systemImage: "ellipsis")
            }
            .accessibilityIdentifier("review-gap")
            Button("Show full diff", action: onShowAll)
                .accessibilityIdentifier("review-full-diff")
            Spacer(minLength: 0)
        }
        .buttonStyle(.link)
        .font(.system(size: 11))
        .padding(.horizontal, 12)
        .padding(.vertical, 5)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.accentColor.opacity(0.07))
    }
}

/// Which cards are open: as each starts, until the person says otherwise.
struct ReviewCardState: Equatable {
    private var chosen: [String: Bool] = [:]

    func isOpen(_ card: ReviewCardModel) -> Bool {
        chosen[card.id] ?? !card.startsCollapsed
    }

    mutating func toggle(_ card: ReviewCardModel) {
        chosen[card.id] = !isOpen(card)
    }

    /// Forgets what was chosen for a card, so that it shows as its status says.
    mutating func reset(_ id: String) {
        chosen[id] = nil
    }

    /// The diff table's cards. A card's revision changes with anything that it shows.
    func diffCards(
        _ entries: [ReviewCardEntry],
        saving: Set<String> = [],
        touched: Set<String> = [],
        state: (ReviewCardModel) -> AnyHashable = { _ in AnyHashable(false) }
    ) -> [DiffCard] {
        entries.map { entry in
            var hasher = Hasher()
            hasher.combine(entry.card)
            hasher.combine(isOpen(entry.card))
            hasher.combine(saving.contains(entry.card.id))
            hasher.combine(touched.contains(entry.card.id))
            hasher.combine(state(entry.card))
            return DiffCard(id: entry.card.id, afterRow: entry.afterRow, revision: hasher.finalize())
        }
    }
}

/// One of the reviewer's comments.
struct ReviewCommentCard: View {
    let card: ReviewCardModel
    let isOpen: Bool
    /// A change to its resolution is being saved.
    let isSaving: Bool
    /// Nil where a card takes no replies.
    var reply: ReviewCardReply? = nil
    /// True when Git-native touch detection sees modifications to this file since the comment.
    var isModifiedSinceComment: Bool = false
    let onToggle: () -> Void
    let onSetStatus: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            heading
            if isOpen {
                details
                ReviewThreadView(card: card, reply: reply)
                    .font(.system(size: 12))
                    .padding(.leading, 16)
                buttons
            }
        }
        .padding(10)
        .frame(maxWidth: 820, alignment: .leading)
        .background(
            RoundedRectangle(cornerRadius: 8).fill(Color(nsColor: .controlBackgroundColor)))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.primary.opacity(0.14)))
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("review-comment:\(card.id)")
    }

    private var heading: some View {
        Button(action: onToggle) {
            HStack(spacing: 6) {
                Image(systemName: isOpen ? "chevron.down" : "chevron.right")
                    .font(.system(size: 9, weight: .semibold))
                    .frame(width: 10)
                Text("Reviewer").fontWeight(.semibold)
                pill(Self.title(of: card.severity), colour: Self.colour(of: card.severity))
                Text(card.place).foregroundStyle(.secondary)
                if card.isNew { pill("New", colour: .accentColor) }
                if isModifiedSinceComment && card.resolvedBy == nil {
                    pill("Modified since comment", colour: .orange)
                }
                if let note = card.note { pill(note, colour: .secondary) }
                if let resolver = card.resolvedBy {
                    pill(resolver == .agent ? "Resolved by reviewer" : "Resolved", colour: .purple)
                }
                if !isOpen {
                    Text(card.title)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
                Spacer(minLength: 0)
            }
            .font(.system(size: 12))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityValue(isOpen ? "Open" : "Collapsed")
    }

    private var details: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(card.title).fontWeight(.semibold)
            if !card.body.isEmpty { Text(card.body) }
            if let suggestion = card.suggestion, !suggestion.isEmpty {
                Text("Suggested change")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Text(suggestion)
                    .font(.system(size: 12, design: .monospaced))
                    .padding(8)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(RoundedRectangle(cornerRadius: 6).fill(Color(nsColor: .textBackgroundColor)))
            }
            if let reason = card.resolvedReason, !reason.isEmpty {
                Text("Reviewer: \(reason)")
                    .foregroundStyle(.secondary)
            }
        }
        .font(.system(size: 12))
        .textSelection(.enabled)
        .fixedSize(horizontal: false, vertical: true)
        .padding(.leading, 16)
    }

    @ViewBuilder private var buttons: some View {
        if let reply, reply.aiEnabled, let blocked = reply.blocked ?? (reply.isBusy ? "Sent when the reviewer is free." : nil) {
            Text(blocked)
                .font(.system(size: 11))
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.leading, 16)
        }
        HStack(spacing: 8) {
            Spacer(minLength: 0)
            Button(card.statusTitle, action: onSetStatus)
                .controlSize(.small)
                .disabled(isSaving)
                .accessibilityIdentifier("review-resolve:\(card.id)")
            if let reply, reply.aiEnabled {
                ReviewCommentButton(id: card.id, draft: reply.draft, reply: reply)
            }
        }
    }

    private func pill(_ text: String, colour: Color) -> some View {
        Text(text)
            .font(.caption2.weight(.semibold))
            .foregroundStyle(colour)
            .padding(.horizontal, 6)
            .padding(.vertical, 1)
            .background(Capsule().fill(colour.opacity(0.14)))
    }

    static func title(of severity: ReviewSeverity) -> String {
        switch severity {
        case .high: return "High"
        case .medium: return "Medium"
        case .low: return "Low"
        case .info: return "Note"
        }
    }

    private static func colour(of severity: ReviewSeverity) -> Color {
        switch severity {
        case .high: return .red
        case .medium: return .orange
        case .low, .info: return .secondary
        }
    }
}
