import SwiftUI

/// "The agent asks: …" with a field whose content goes back to the agent on Send (or on Done:
/// the session owns the draft).
///
/// Codes usually live on the shed's screen, so text copied there can be pulled in: a chip appears
/// when the shed reports a copy, and the field's "Paste from shed" button works any time. Pulled
/// text only fills the field; the human checks it and sends.
struct AnswerBar: View {
    let prompt: String
    /// Characters the human just copied on the shed, while unused.
    let copiedLength: Int?
    let fetchCopied: () async throws -> String?
    let send: (String) -> Void
    @Binding var text: String
    /// The session lifts the bar above this field's keyboard.
    var focused: FocusState<Bool>.Binding

    @State private var fetching = false
    @State private var notice: String?
    @State private var filled = 0
    @State private var failed = 0

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Label(prompt, systemImage: "questionmark.bubble")
                .font(.footnote.weight(.medium))
                .foregroundStyle(.white.opacity(0.8))
                .lineLimit(2)
                .accessibilityLabel("The agent asks: \(prompt)")

            if let copiedLength {
                copiedChip(copiedLength)
                    .transition(.move(edge: .bottom).combined(with: .opacity))
            }

            HStack(spacing: 8) {
                field
                Button("Send", action: submit)
                    .fontWeight(.semibold)
                    .buttonStyle(.borderedProminent)
                    .tint(.white)
                    .foregroundStyle(.black)
                    .disabled(text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }

            if let notice {
                Label(notice, systemImage: "info.circle")
                    .font(.caption)
                    .foregroundStyle(.white.opacity(0.7))
                    .fixedSize(horizontal: false, vertical: true)
                    .transition(.opacity)
            }
        }
        .padding(.horizontal, 16)
        .padding(.top, 10)
        .animation(.spring(duration: 0.3), value: copiedLength)
        .animation(.easeInOut(duration: 0.2), value: notice)
        .sensoryFeedback(.impact(weight: .light), trigger: copiedLength) { _, length in length != nil }
        .sensoryFeedback(.success, trigger: filled)
        .sensoryFeedback(.warning, trigger: failed)
        .onChange(of: text) { notice = nil }
    }

    private var field: some View {
        HStack(spacing: 2) {
            TextField(
                "Answer", text: $text,
                prompt: Text("Code (leave empty if none)").foregroundStyle(.white.opacity(0.4)))
                .textFieldStyle(.plain)
                .autocorrectionDisabled()
                .textInputAutocapitalization(.never)
                .focused(focused)
                .submitLabel(.send)
                .onSubmit(submit)
                .accessibilityLabel("Answer for the agent")
                .accessibilityHint("Leave empty if no code is shown, and tap Done.")

            Button(action: pullFromShed) {
                ZStack {
                    if fetching {
                        ProgressView().tint(.white)
                    } else {
                        Image(systemName: "doc.on.clipboard")
                            .font(.body.weight(.medium))
                            .foregroundStyle(.white.opacity(0.85))
                    }
                }
                .frame(width: 40, height: 40)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(fetching)
            .accessibilityLabel("Paste from shed")
            .accessibilityHint("Fills in text you copied on the shed.")
        }
        .padding(.leading, 12)
        .padding(.trailing, 2)
        .frame(minHeight: 44)
        .background(.white.opacity(0.12), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
    }

    private func copiedChip(_ length: Int) -> some View {
        Button(action: pullFromShed) {
            HStack(spacing: 6) {
                Image(systemName: "doc.on.clipboard.fill")
                    .imageScale(.small)
                Text("Use copied text")
                    .fontWeight(.semibold)
                Text(length == 1 ? "1 char" : "\(length) chars")
                    .foregroundStyle(.black.opacity(0.55))
                    .monospacedDigit()
            }
            .font(.subheadline)
            .foregroundStyle(.black)
            .padding(.horizontal, 14)
            .frame(minHeight: 36)
            .background(.white, in: Capsule())
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .disabled(fetching)
        .accessibilityLabel("Use text copied on the shed, \(length) characters")
        .accessibilityHint("Fills in the answer so you can check it before sending.")
    }

    private func pullFromShed() {
        guard !fetching else { return }
        fetching = true
        notice = nil
        Task {
            defer { fetching = false }
            do {
                if let copied = try await fetchCopied() {
                    text = copied
                    filled += 1
                } else {
                    notice = "Nothing copied on the shed yet. Use the page's Copy button, or select the code and right-click › Copy."
                    failed += 1
                }
            } catch is CancellationError {
            } catch {
                notice = error.localizedDescription
                failed += 1
            }
        }
    }

    private func submit() {
        let answer = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !answer.isEmpty else { return }
        focused.wrappedValue = false
        send(answer)
    }
}
