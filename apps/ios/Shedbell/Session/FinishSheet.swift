import SwiftUI

/// Finishing a request whose agent wants something back: the code (pulled from the Mac's clipboard
/// or typed), then Send and finish. Pulled text only fills the field; the human checks it and sends.
struct FinishSheet: View {
    let agent: String?
    let prompt: String
    /// Characters the human just copied on the shed, while unused.
    let copiedLength: Int?
    /// Pull the shed's clipboard as soon as the sheet opens (the "Send it" card).
    let pullOnOpen: Bool
    let fetchCopied: () async throws -> String?
    let send: (String) -> Void
    let decline: () -> Void
    @Binding var text: String

    @Environment(\.dismiss) private var dismiss
    @FocusState private var focused: Bool
    @State private var fetching = false
    @State private var notice: String?
    @State private var filled = 0
    @State private var failed = 0

    private var trimmed: String { text.trimmingCharacters(in: .whitespacesAndNewlines) }

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            HStack(spacing: 10) {
                AgentBadge(agent: agent, size: 32)
                Text("\(AgentLabel(agent).name) asks")
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(Theme.muted)
                Spacer()
                Button { dismiss() } label: {
                    Image(systemName: "xmark")
                }
                .buttonStyle(RoundChromeButtonStyle())
                .accessibilityLabel("Close")
            }

            Text(prompt)
                .font(.title3.weight(.semibold))
                .foregroundStyle(.black)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityLabel("The agent asks: \(prompt)")

            field

            if let copiedLength, trimmed.isEmpty, !fetching {
                copiedChip(copiedLength)
                    .transition(.opacity)
            }

            if let notice {
                Label(notice, systemImage: "info.circle")
                    .font(.footnote)
                    .foregroundStyle(Theme.muted)
                    .fixedSize(horizontal: false, vertical: true)
                    .transition(.opacity)
            }

            Spacer(minLength: 0)

            VStack(spacing: 6) {
                Button(trimmed.isEmpty ? "Finish without a code" : "Send and finish") {
                    focused = false
                    send(trimmed)
                }
                .buttonStyle(PrimaryButtonStyle())
                .disabled(fetching)

                Button("I couldn't fix it", action: decline)
                    .font(.body.weight(.semibold))
                    .foregroundStyle(Theme.decline)
                    .frame(maxWidth: .infinity, minHeight: 44)
            }
        }
        .padding(.horizontal, 20)
        .padding(.top, 20)
        .padding(.bottom, 8)
        .presentationDetents([.medium, .large])
        .modifier(PlainSheet())
        .animation(.easeInOut(duration: 0.2), value: notice)
        .animation(.easeInOut(duration: 0.2), value: trimmed.isEmpty)
        .sensoryFeedback(.success, trigger: filled)
        .sensoryFeedback(.warning, trigger: failed)
        .onChange(of: text) { notice = nil }
        .task { if pullOnOpen { pullFromShed() } }
    }

    private var field: some View {
        HStack(spacing: 4) {
            TextField("Answer", text: $text, prompt: Text("Code").foregroundStyle(Theme.muted.opacity(0.6)))
                .font(.system(.title2, design: .monospaced).weight(.semibold))
                .foregroundStyle(.black)
                .textFieldStyle(.plain)
                .autocorrectionDisabled()
                .textInputAutocapitalization(.never)
                .focused($focused)
                .submitLabel(.send)
                .onSubmit { if !trimmed.isEmpty { send(trimmed) } }
                .accessibilityLabel("Answer for the agent")
                .accessibilityHint("Leave empty if no code is shown.")

            Button(action: pullFromShed) {
                ZStack {
                    if fetching {
                        ProgressView().tint(.black)
                    } else {
                        Image(systemName: "doc.on.clipboard")
                            .font(.body.weight(.semibold))
                            .foregroundStyle(.black)
                    }
                }
                .frame(width: 44, height: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(fetching)
            .accessibilityLabel("Paste from shed")
            .accessibilityHint("Fills in text you copied on the Mac.")
        }
        .padding(.leading, 16)
        .padding(.trailing, 4)
        .frame(minHeight: 60)
        .background(Theme.soft, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
    }

    /// Before iOS 26 the sheet is a white card; from then on the system's own glass sheet.
    private struct PlainSheet: ViewModifier {
        func body(content: Content) -> some View {
            if #available(iOS 26, *) {
                content
            } else {
                content
                    .background(Theme.card.ignoresSafeArea())
                    .presentationCornerRadius(Theme.cardRadius)
            }
        }
    }

    private func copiedChip(_ length: Int) -> some View {
        Button(action: pullFromShed) {
            HStack(spacing: 6) {
                Image(systemName: "doc.on.clipboard.fill")
                    .imageScale(.small)
                Text("Use what you copied on the Mac")
                    .fontWeight(.semibold)
                Text(length == 1 ? "1 char" : "\(length) chars")
                    .foregroundStyle(Theme.muted)
                    .monospacedDigit()
            }
            .font(.subheadline)
            .foregroundStyle(.black)
            .padding(.horizontal, 14)
            .frame(minHeight: 36)
            .background(Theme.soft, in: Capsule())
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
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
                    notice = "Nothing copied on the Mac yet. Use the page's Copy button, or select the code and right-click › Copy."
                    failed += 1
                }
            } catch is CancellationError {
            } catch {
                notice = error.localizedDescription
                failed += 1
            }
        }
    }
}
