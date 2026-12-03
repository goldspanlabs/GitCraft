import AppKit
import SwiftUI

/// A vertical split (top / bottom) whose bottom pane height is remembered across launches.
/// SwiftUI's `VSplitView` can't persist its divider, so this draws its own.
///
/// Dragging the divider down past the minimum height (plus a threshold) collapses the bottom
/// pane to its tab strip; dragging it back up reopens it. The pane can also be maximized, which
/// covers the top pane and gives the bottom pane the whole split.
struct PersistentVSplit<Top: View, Bottom: View>: View {
    let minTop: CGFloat
    let minBottom: CGFloat
    /// Whether dragging the divider down can collapse the bottom pane. Off for a bottom pane that
    /// has no tab strip to reopen it from; the divider then only resizes.
    var canCollapse = true
    /// When true, expands the bottom pane to `maxBottom` (leaving `minTop` for the top pane)
    /// without overwriting `storedHeight` or entering the full-split `isMaximized` mode.
    @Binding var isExpandedToMax: Bool
    @ViewBuilder let top: () -> Top
    @ViewBuilder let bottom: () -> Bottom

    @AppStorage(BottomPanelDefaults.storageKey) private var storedHeight: Double = 290
    @AppStorage(BottomPanelDefaults.collapsedKey) private var isCollapsed = false
    @AppStorage(BottomPanelDefaults.maximizedKey) private var isMaximized = false
    @State private var dragStartHeight: Double?
    @State private var dragStartedCollapsed = false

    var body: some View {
        GeometryReader { geo in
            let maxBottom = max(minBottom, geo.size.height - minTop - 1)
            let targetHeight = isExpandedToMax ? maxBottom : CGFloat(storedHeight)
            let expandedHeight = min(max(targetHeight, minBottom), maxBottom)
            let bottomHeight = isCollapsed ? BottomPanelDefaults.collapsedHeight : expandedHeight

            ZStack(alignment: .bottom) {
                VStack(spacing: 0) {
                    top()
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                        .clipped()
                        .allowsHitTesting(!isMaximized)
                        .accessibilityHidden(isMaximized)

                    Divider()
                        .overlay {
                            // Wider invisible grab area around the 1pt line. It stays active while
                            // collapsed so the panel can be dragged back open.
                            if !isMaximized {
                                Color.clear
                                    .frame(height: 9)
                                    .contentShape(Rectangle())
                                    .onHover { inside in
                                        if inside { NSCursor.resizeUpDown.push() } else { NSCursor.pop() }
                                    }
                                    .gesture(
                                        DragGesture(minimumDistance: 0, coordinateSpace: .global)
                                            .onChanged { value in
                                                handleDrag(
                                                    translation: value.translation.height,
                                                    currentHeight: bottomHeight,
                                                    maxBottom: maxBottom
                                                )
                                            }
                                            .onEnded { _ in dragStartHeight = nil }
                                    )
                            }
                        }
                        .accessibilityHidden(isMaximized)

                    Color.clear
                        .frame(height: bottomHeight)
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                }

                // The layout never changes when maximizing: the top pane keeps its size in the
                // underlying VStack while the bottom pane grows upward over it to fill the split.
                bottom()
                    .frame(maxWidth: .infinity)
                    .frame(height: isMaximized ? geo.size.height : bottomHeight, alignment: .top)
                    .background(isMaximized ? Color(nsColor: .windowBackgroundColor) : Color.clear)
                    .clipped()
            }
        }
    }

    /// Resizes the pane while dragging, collapsing or reopening it at the thresholds.
    ///
    /// The collapse decision depends on where the drag started, not on the current state, so a
    /// drag that hovers near a threshold can't flicker between open and collapsed.
    private func handleDrag(translation: CGFloat, currentHeight: CGFloat, maxBottom: CGFloat) {
        if dragStartHeight == nil {
            dragStartHeight = Double(currentHeight)
            dragStartedCollapsed = isCollapsed
        }
        if isExpandedToMax {
            isExpandedToMax = false
        }
        let proposed = CGFloat(dragStartHeight ?? Double(currentHeight)) - translation

        let shouldCollapse = if dragStartedCollapsed {
            proposed <= BottomPanelDefaults.collapsedHeight + BottomPanelDefaults.expandDragThreshold
        } else {
            canCollapse && proposed < minBottom - BottomPanelDefaults.collapseDragThreshold
        }

        if shouldCollapse != isCollapsed {
            withAnimation(BottomPanelDefaults.animation) { isCollapsed = shouldCollapse }
        }
        if shouldCollapse {
            // The drag shrank the stored height on its way down; put back the height the pane had
            // when the drag began, so reopening doesn't depend on how many drag events fired.
            if !dragStartedCollapsed, let start = dragStartHeight {
                storedHeight = Double(min(max(CGFloat(start), minBottom), maxBottom))
            }
        } else {
            let clamped = Double(min(max(proposed, minBottom), maxBottom))
            // Reopening from the collapsed strip restores the last height; only pulling beyond it
            // makes the pane taller.
            storedHeight = dragStartedCollapsed ? max(storedHeight, clamped) : clamped
        }
    }
}
