import SwiftUI

/// What the reviewer is told to keep in mind for this review.
struct ReviewInstructionsSheet: View {
    let instructions: [ReviewInstruction]
    /// The instructions being saved: each id being removed, and "" while one is added.
    let changing: Set<String>
    let failure: String?
    /// Adds one, and says whether it was saved.
    let onAdd: (String) async -> Bool
    let onRemove: (String) -> Void
    let onDone: () -> Void

    @State private var draft = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Standing Instructions").font(.headline)
            Text("Sent with every review and reply of this review. Keep them short.")
                .font(.caption)
                .foregroundStyle(.secondary)
            if instructions.isEmpty {
                Text("None yet.")
                    .foregroundStyle(.secondary)
                    .font(.system(size: 12))
            } else {
                ScrollView {
                    VStack(alignment: .leading, spacing: 8) {
                        ForEach(instructions, id: \.id) { instruction in
                            HStack(alignment: .firstTextBaseline, spacing: 8) {
                                Text(instruction.text)
                                    .textSelection(.enabled)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                Button("Remove") { onRemove(instruction.id) }
                                    .controlSize(.small)
                                    .disabled(changing.contains(instruction.id))
                                    .accessibilityIdentifier("review-instruction-remove:\(instruction.id)")
                            }
                            .font(.system(size: 12))
                        }
                    }
                }
                .frame(maxHeight: 180)
            }
            HStack(spacing: 8) {
                TextField("For example: do not flag formatting", text: $draft)
                    .textFieldStyle(.roundedBorder)
                    .onSubmit(add)
                    .accessibilityIdentifier("review-instruction-field")
                Button("Add", action: add)
                    .disabled(draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || changing.contains(""))
                    .accessibilityIdentifier("review-instruction-add")
            }
            if let failure {
                Text(failure)
                    .foregroundStyle(.red)
                    .font(.system(size: 12))
                    .textSelection(.enabled)
                    .accessibilityIdentifier("review-instruction-failure")
            }
            HStack {
                Spacer()
                // Escape closes it. Return belongs to the field, so that it adds what is typed.
                Button("Done", action: onDone)
                    .keyboardShortcut(.cancelAction)
                    .disabled(!changing.isEmpty)
                    .accessibilityIdentifier("review-instructions-done")
            }
        }
        .padding(16)
        .frame(width: 440)
    }

    private func add() {
        let text = draft
        Task {
            // What was typed meanwhile is the next instruction, and stays.
            if await onAdd(text), draft == text { draft = "" }
        }
    }
}
