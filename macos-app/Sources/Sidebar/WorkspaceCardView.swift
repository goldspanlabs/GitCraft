import AppKit
import SwiftUI

/// Compact 2-line workspace card for the Workspaces-only sidebar.
///
/// Line 1: Left attention ring (`◉` waiting for input, `◌` working/progress) + branch title +
/// right-aligned non-zero pills (dirty count, open review comments / Ready).
/// Line 2: Muted subtitle (active process / notification snippet), clickable live port pills
/// (`🟢:3002`), and `▶`/`■` service toggle when services are configured.
struct WorkspaceCardView: View {
    let workspace: WorkspaceInfo
    let isSelected: Bool
    let attention: WorkspaceAttentionState
    let runtime: WorkspaceRuntimeState
    let reviewBadge: WorkspaceReviewBadge?
    let onSelect: () -> Void
    let onToggleServices: (() -> Void)?
    let onOpenPort: (URL) -> Void

    @State private var isHovered = false

    private var title: String {
        if let branch = workspace.branch, !branch.isEmpty {
            return branch
        }
        if workspace.isDetached {
            return workspace.headOidHex.shortOid
        }
        return workspace.name
    }

    private var subtitleText: String {
        if workspace.isPrunable {
            return "Missing folder"
        }
        if case let .waitingForInput(message) = attention, let message, !message.isEmpty {
            return message
        }
        if let sub = runtime.subtitle, !sub.isEmpty {
            return sub
        }
        if let label = workspace.label, !label.isEmpty {
            return label
        }
        return workspace.isMain ? "main checkout" : "slot \(workspace.slot)"
    }

    var body: some View {
        HStack(alignment: .center, spacing: 8) {
            attentionRing
                .frame(width: 14, height: 14)

            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(title)
                        .font(.system(size: 13, weight: isSelected ? .semibold : .medium))
                        .foregroundStyle(workspace.isPrunable ? .secondary : .primary)
                        .lineLimit(1)
                        .truncationMode(.middle)

                    Spacer(minLength: 4)

                    if workspace.dirtyCount > 0 {
                        dirtyPill(workspace.dirtyCount)
                    }

                    if let reviewBadge {
                        reviewPill(reviewBadge)
                    }
                }

                HStack(spacing: 5) {
                    Text(subtitleText)
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.tail)

                    Spacer(minLength: 4)

                    ForEach(runtime.livePorts) { live in
                        portPill(live)
                    }

                    if runtime.hasConfiguredServices || runtime.isRunningServices, let onToggleServices {
                        Button(action: onToggleServices) {
                            Image(systemName: runtime.isRunningServices ? "stop.fill" : "play.fill")
                                .font(.system(size: 9, weight: .semibold))
                                .foregroundStyle(runtime.isRunningServices ? Color.red : Color.secondary)
                                .frame(width: 18, height: 16)
                                .background(
                                    RoundedRectangle(cornerRadius: 4)
                                        .fill(Color.primary.opacity(0.07))
                                )
                        }
                        .buttonStyle(.plain)
                        .help(runtime.isRunningServices ? "Stop workspace services" : "Start workspace services")
                        .accessibilityLabel(runtime.isRunningServices ? "Stop Services" : "Start Services")
                    }
                }
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 7)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            RoundedRectangle(cornerRadius: 7)
                .fill(cardBackground)
        )
        .contentShape(Rectangle())
        .onTapGesture {
            if !workspace.isPrunable {
                onSelect()
            }
        }
        .onHover { isHovered = $0 }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("workspace-card-\(workspace.slot)")
    }

    private var cardBackground: Color {
        if isSelected {
            return Color.accentColor.opacity(0.16)
        }
        if isHovered {
            return Color.primary.opacity(0.06)
        }
        return Color.clear
    }

    @ViewBuilder
    private var attentionRing: some View {
        switch attention {
        case .waitingForInput:
            Text("◉")
                .font(.system(size: 12, weight: .bold))
                .foregroundStyle(Color.orange)
                .help("Terminal waiting for input")
        case let .working(progress):
            Text("◌")
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(Color.accentColor)
                .help(progress.map { "Working (\(Int($0 * 100))%)" } ?? "Working")
        case .idle:
            Circle()
                .fill(isSelected ? Color.accentColor : Color.secondary.opacity(0.35))
                .frame(width: 6, height: 6)
        }
    }

    private func dirtyPill(_ count: UInt32) -> some View {
        Text("\(count)")
            .font(.system(size: 10, weight: .semibold, design: .monospaced))
            .foregroundStyle(Color.orange)
            .padding(.horizontal, 5)
            .padding(.vertical, 1)
            .background(Capsule().fill(Color.orange.opacity(0.15)))
            .help("\(count) uncommitted change\(count == 1 ? "" : "s")")
    }

    @ViewBuilder
    private func reviewPill(_ badge: WorkspaceReviewBadge) -> some View {
        switch badge {
        case let .openComments(count):
            HStack(spacing: 2) {
                Image(systemName: "text.bubble")
                    .font(.system(size: 9))
                Text("\(count)")
                    .font(.system(size: 10, weight: .semibold, design: .monospaced))
            }
            .foregroundStyle(Color.accentColor)
            .padding(.horizontal, 5)
            .padding(.vertical, 1)
            .background(Capsule().fill(Color.accentColor.opacity(0.14)))
            .help("\(count) open review comment\(count == 1 ? "" : "s")")
        case .ready:
            Text("Ready")
                .font(.system(size: 10, weight: .semibold))
                .foregroundStyle(Color.green)
                .padding(.horizontal, 5)
                .padding(.vertical, 1)
                .background(Capsule().fill(Color.green.opacity(0.14)))
                .help("Review ready")
        }
    }

    private func portPill(_ live: LiveServicePort) -> some View {
        Button {
            if let url = live.url {
                onOpenPort(url)
            }
        } label: {
            HStack(spacing: 3) {
                Circle()
                    .fill(Color.green)
                    .frame(width: 5, height: 5)
                Text(":\(live.port)")
                    .font(.system(size: 10, weight: .medium, design: .monospaced))
                    .foregroundStyle(.primary)
            }
            .padding(.horizontal, 5)
            .padding(.vertical, 1)
            .background(Capsule().fill(Color.green.opacity(0.14)))
        }
        .buttonStyle(.plain)
        .help(live.url?.absoluteString ?? "\(live.serviceName) on port \(live.port)")
    }
}
