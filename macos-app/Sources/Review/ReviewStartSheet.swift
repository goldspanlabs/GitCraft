import SwiftUI

/// Starts a review of one branch: what to compare it against, and how much effort to spend.
struct ReviewStartSheet: View {
    private let tab: RepoTab
    private let session: RepoSession
    @StateObject private var model: ReviewStartModel
    @ObservedObject private var agents: AgentModel
    @Environment(\.dismiss) private var dismiss
    @Environment(\.openSettings) private var openSettings
    @State private var showPrivacyNotice = false
    @State private var showSizeConfirmation = false

    init(tab: RepoTab, branch: ReviewRefChoice, agents: AgentModel? = nil) {
        let agents = agents ?? .shared
        self.tab = tab
        self.session = tab.session
        _agents = ObservedObject(wrappedValue: agents)
        _model = StateObject(wrappedValue: ReviewStartModel(
            session: tab.session, repository: tab.mainCheckoutPath, branch: branch, agents: agents))
    }

    var body: some View {
        ActionSheetLayout(
            title: "Review '\(model.branch.name)'",
            subtitle: "",
            confirmLabel: "Create Review",
            confirmDisabled: model.blocker != nil || model.isCreating,
            // A review being saved can no longer be given up.
            onCancel: { if !model.isCreating { dismiss() } },
            onConfirm: confirm
        ) {
            Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: 10, verticalSpacing: 12) {
                GridRow {
                    SheetFieldLabel("Base:")

                    VStack(alignment: .leading, spacing: 5) {
                        ReviewBasePicker(candidates: model.candidates, selection: model.base) { base in
                            Task { await model.choose(base) }
                        }
                        .disabled(model.isCreating)
                        if let summary = model.summary {
                            Text(summary)
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                    .frame(minWidth: 300, maxWidth: .infinity, alignment: .leading)
                }

                GridRow {
                    SheetFieldLabel("Effort:")

                    Picker("", selection: $model.effort) {
                        ForEach(AgentModelTier.allChoices, id: \.self) { Text($0.title).tag($0) }
                    }
                    .labelsHidden()
                    .fixedSize()
                    .disabled(model.isCreating)
                    .accessibilityIdentifier("review-effort")
                }
            }

            messages
        }
        .frame(width: 460)
        .interactiveDismissDisabled(model.isCreating)
        .task { await model.load() }
        // Again whenever the review agent changes, or its setup does and drops the result.
        .task(id: "\(model.adapter) \(agents.probe(for: model.adapter) == nil)") {
            await model.checkAgent()
        }
        .alert("Before your first review", isPresented: $showPrivacyNotice) {
            Button("Continue") {
                model.acknowledgePrivacyNotice()
                // After this alert is gone, so the next question is not lost with it.
                DispatchQueue.main.async { confirm() }
            }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text(model.privacyNotice)
        }
        .background {
            // An alert of its own, on its own view.
            Color.clear.alert("Review this very large diff?", isPresented: $showSizeConfirmation) {
                Button("Create Review") { create() }
                Button("Cancel", role: .cancel) {}
            } message: {
                Text("It may take a long time, cost more, and miss things.")
            }
        }
    }

    @ViewBuilder private var messages: some View {
        VStack(alignment: .leading, spacing: 6) {
            if model.blocker == .loading || model.isCreating {
                ProgressView().controlSize(.small)
            }
            if let blocker = model.blockerText {
                Text(blocker)
                    .accessibilityIdentifier("review-blocker")
            }
            if case .agent = model.blocker {
                Button("Open Agent Settings") {
                    UserDefaults.standard.set(SettingsView.agentsTab, forKey: SettingsView.tabKey)
                    openSettings()
                }
                .accessibilityIdentifier("review-open-settings")
            }
            ForEach(model.notes, id: \.self) { note in
                Label(note, systemImage: "info.circle")
                    .foregroundStyle(.secondary)
            }
            if let failure = model.failure {
                Text(failure)
                    .foregroundStyle(.red)
                    .textSelection(.enabled)
                    .accessibilityIdentifier("review-failure")
            }
        }
        .font(.system(size: 12))
        .fixedSize(horizontal: false, vertical: true)
    }

    /// Asks what must be asked, then creates the review.
    private func confirm() {
        if model.needsPrivacyNotice {
            showPrivacyNotice = true
        } else if model.needsSizeConfirmation {
            showSizeConfirmation = true
        } else {
            create()
        }
    }

    private func create() {
        Task {
            guard let review = await model.create() else { return }
            tab.reviewCreated(review, from: session)
            dismiss()
        }
    }
}
