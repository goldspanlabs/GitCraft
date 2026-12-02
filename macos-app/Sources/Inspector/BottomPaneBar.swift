import SwiftUI

/// Which inspector selection drives the bottom pane's tab bar.
enum BottomPaneContext: Equatable {
    case workingChanges
    case singleCommit
    case other
}

/// The views the bottom pane can show. Which are offered depends on what is selected, and on
/// whether the repository has a review.
enum BottomPaneTab: String {
    case commit = "Commit"
    case changes = "Changes"
    case terminal = "Terminal"
    case review = "Review"

    /// The bar's tabs. `Terminal` is offered only for Working Changes; single commits offer
    /// `Commit` and `Changes`; compare/multi-commit only show a bar when a review exists.
    static func tabs(context: BottomPaneContext, hasReviews: Bool) -> [BottomPaneTab] {
        var result: [BottomPaneTab]
        switch context {
        case .workingChanges:
            result = [.changes, .terminal]
        case .singleCommit:
            result = [.commit, .changes]
        case .other:
            result = hasReviews ? [.changes] : []
        }
        if hasReviews {
            result.append(.review)
        }
        return result
    }
}

/// Slim strip along the top of the bottom pane: its tabs on the left and the maximize toggle
/// flush right. The panel collapses by dragging its
/// divider down; when collapsed this strip is all that remains visible.
struct BottomPaneBar: View {
    let tabs: [BottomPaneTab]
    @Binding var selection: BottomPaneTab
    @AppStorage(BottomPanelDefaults.collapsedKey) private var isCollapsed = false
    @AppStorage(BottomPanelDefaults.maximizedKey) private var isMaximized = false

    var body: some View {
        HStack(spacing: 4) {
            ForEach(tabs, id: \.self) { item in
                Button {
                    selection = item
                    // Picking a tab while collapsed reopens the panel at its last height.
                    if isCollapsed {
                        withAnimation(BottomPanelDefaults.animation) { isCollapsed = false }
                    }
                } label: {
                    Text(item.rawValue)
                        .font(.system(size: 12, weight: selection == item ? .semibold : .regular))
                        .foregroundStyle(selection == item ? Color.primary : Color.secondary)
                        .padding(.horizontal, 12)
                        .frame(height: 22)
                        .background(
                            RoundedRectangle(cornerRadius: 5)
                                .fill(selection == item ? Color.primary.opacity(0.12) : Color.clear)
                        )
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
            Spacer()
            Button {
                withAnimation(BottomPanelDefaults.animation) {
                    // From the collapsed strip this only reopens the panel at its last height;
                    // a second click maximizes.
                    if isCollapsed {
                        isCollapsed = false
                    } else {
                        isMaximized.toggle()
                    }
                }
            } label: {
                PhosphorIcon(glyph: .maximize, size: 16)
                    .foregroundStyle(isMaximized ? Color.accentColor : Color.primary.opacity(0.8))
                    .padding(.horizontal, 6)
                    .frame(height: 22)
                    .background(
                        RoundedRectangle(cornerRadius: 5)
                            .fill(isMaximized ? Color.primary.opacity(0.12) : Color.clear)
                    )
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help(
                isCollapsed ? "Show the bottom panel"
                    : isMaximized ? "Restore the bottom panel size" : "Maximize the bottom panel"
            )
        }
        .padding(.horizontal, 8)
        .frame(height: 30)
        .background(Color(nsColor: .controlBackgroundColor))
        // Collapsing is a divider drag, which VoiceOver and keyboard users can't do, so expose
        // the same toggle as a labeled action on the bar.
        .accessibilityElement(children: .contain)
        .accessibilityAction(named: isCollapsed ? "Show Panel" : "Collapse Panel") {
            withAnimation(BottomPanelDefaults.animation) {
                if isMaximized { isMaximized = false }
                isCollapsed.toggle()
            }
        }
    }
}
