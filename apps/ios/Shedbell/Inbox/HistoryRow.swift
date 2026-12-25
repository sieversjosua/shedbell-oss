import SwiftUI

/// A closed request in the inbox's Recent card.
struct HistoryRow: View {
    let request: HelpRequest
    /// Which shed it was on, when there are several.
    var shedName: String?

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Image(systemName: symbol)
                .font(.body)
                .foregroundStyle(tint)
                .frame(minWidth: 22)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(request.reason)
                        .font(.subheadline)
                        .foregroundStyle(.black)
                        .lineLimit(2)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    if let date = request.updatedAt ?? request.createdAt {
                        Text(date, format: .dateTime.hour().minute())
                            .font(.footnote)
                            .monospacedDigit()
                            .foregroundStyle(Theme.muted)
                    }
                }
                Text(detail)
                    .font(.footnote)
                    .foregroundStyle(Theme.muted)
                    .lineLimit(2)
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
        .accessibilityElement(children: .combine)
    }

    private var label: String {
        switch request.status {
        case .resolved: "Done"
        case .declined: "Couldn't fix"
        case .cancelled: request.expired ? "Expired" : "Withdrawn by the agent"
        case .pending, .unknown: "Open"
        }
    }

    /// "Couldn't fix · Needs an admin password · Claude Code"
    private var detail: String {
        // The shed's note on an expired request only repeats that for older apps.
        [label, request.expired ? nil : request.note, AgentLabel(request.agent).name, shedName]
            .compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
    }

    private var symbol: String {
        switch request.status {
        case .resolved: "checkmark.circle.fill"
        case .declined: "xmark.circle.fill"
        case .cancelled: "minus.circle.fill"
        case .pending, .unknown: "circle"
        }
    }

    private var tint: Color {
        request.status == .resolved ? Theme.done : Theme.muted.opacity(0.6)
    }
}

/// Right after Done / Can't fix: who got what, Undo while the shed hasn't heard yet, and the next
/// request one tap away. Goes back to the inbox when the undo window ends.
struct DoneView: View {
    let finish: PendingFinish
    /// The request waiting after this one.
    let next: ShedRequest?
    var showsShedNames = false
    let undo: () -> Void
    let openNext: (ShedRequest) -> Void
    let close: () -> Void

    var body: some View {
        VStack(spacing: 0) {
            Spacer(minLength: 24)
            VStack(spacing: 18) {
                Image(systemName: finish.isResolve ? "checkmark" : "xmark")
                    .font(.system(size: 34, weight: .bold))
                    .foregroundStyle(.white)
                    .frame(width: 84, height: 84)
                    .background(finish.isResolve ? Theme.done : Theme.decline, in: Circle())
                    .accessibilityHidden(true)
                VStack(spacing: 8) {
                    Text(title)
                        .font(.title.weight(.bold))
                        .foregroundStyle(.black)
                        .multilineTextAlignment(.center)
                    Text(finish.reason)
                        .font(.body)
                        .foregroundStyle(Theme.muted)
                        .multilineTextAlignment(.center)
                        .lineLimit(3)
                }
                if let answer {
                    Text(answer)
                        .font(.system(.title3, design: .monospaced).weight(.semibold))
                        .foregroundStyle(.black)
                        .padding(.horizontal, 18)
                        .padding(.vertical, 10)
                        .background(Theme.card, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                        .accessibilityLabel("Sent \(answer)")
                }
                VStack(spacing: 10) {
                    Button(action: undo) {
                        Label("Undo", systemImage: "arrow.uturn.backward")
                            .font(.body.weight(.semibold))
                            .foregroundStyle(.black)
                            .padding(.horizontal, 22)
                            .frame(minHeight: 46)
                            .glass(interactive: true, in: Capsule())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Undo")
                    Countdown()
                        .frame(width: 72)
                        .accessibilityHidden(true)
                }
                .padding(.top, 4)
            }
            .padding(.horizontal, 28)
            .accessibilityElement(children: .contain)

            Spacer(minLength: 24)

            VStack(alignment: .leading, spacing: 10) {
                if let next {
                    Text("Next up")
                        .font(.footnote.weight(.semibold))
                        .foregroundStyle(Theme.muted)
                        .padding(.leading, 4)
                    ThenRow(
                        request: next.request, shedName: showsShedNames ? next.shedName : nil, isConfirmed: next.isConfirmed
                    ) { openNext(next) }
                }
                Button(next == nil ? "Back to inbox" : "Inbox", action: close)
                    .font(.body.weight(.semibold))
                    .foregroundStyle(.black)
                    .frame(maxWidth: .infinity, minHeight: 48)
            }
            .padding(.horizontal, 20)
            .padding(.bottom, 8)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Theme.background.ignoresSafeArea())
    }

    private var agentName: String { AgentLabel(finish.request?.agent).name }

    private var answer: String? {
        if case .resolve(_, let answer?) = finish.outcome { return answer }
        return nil
    }

    private var title: String {
        guard finish.isResolve else { return "\(agentName) knows you couldn't fix it" }
        return answer == nil ? "\(agentName) is back to work" : "\(agentName) has the code"
    }
}

/// A thin bar that drains over the undo window.
private struct Countdown: View {
    @State private var progress: CGFloat = 1

    var body: some View {
        GeometryReader { geometry in
            Capsule()
                .fill(Theme.muted)
                .frame(width: geometry.size.width * progress, height: 3)
        }
        .frame(height: 3)
        .background(Theme.line, in: Capsule())
        .onAppear {
            withAnimation(.linear(duration: AppModel.undoWindow.seconds)) { progress = 0 }
        }
    }
}

private extension Duration {
    var seconds: Double { Double(components.seconds) + Double(components.attoseconds) / 1e18 }
}
