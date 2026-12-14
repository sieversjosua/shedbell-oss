import SwiftUI

/// A closed request in the inbox's Recent section.
struct HistoryRow: View {
    let request: HelpRequest
    /// Which shed it was on, when there are several.
    var shedName: String?

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Image(systemName: symbol)
                .foregroundStyle(tint)
                .frame(width: 18)
            VStack(alignment: .leading, spacing: 3) {
                Text(request.reason)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
                Text(detail)
                    .font(.caption)
                    .foregroundStyle(.tertiary)
                    .lineLimit(2)
            }
            Spacer(minLength: 8)
            if let date = request.updatedAt ?? request.createdAt {
                Text(date, format: .dateTime.hour().minute())
                    .font(.caption)
                    .monospacedDigit()
                    .foregroundStyle(.tertiary)
            }
        }
        .padding(.vertical, 2)
    }

    private var label: String {
        switch request.status {
        case .resolved: "Done"
        case .declined: "Couldn't fix"
        case .cancelled: "Withdrawn by the agent"
        case .pending, .unknown: "Open"
        }
    }

    private var detail: String {
        [label, request.note, request.context, shedName].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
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
        switch request.status {
        case .resolved: .green
        case .declined: .orange
        default: .secondary
        }
    }
}

/// "Marked as done · Undo", shown while a Done / Can't fix is held back.
struct UndoBar: View {
    let finish: PendingFinish
    let undo: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: finish.isResolve ? "checkmark.circle.fill" : "xmark.circle.fill")
                .foregroundStyle(finish.isResolve ? .green : .orange)
            VStack(alignment: .leading, spacing: 1) {
                Text(finish.isResolve ? "Marked as done" : "Marked as can't fix")
                    .font(.subheadline.weight(.semibold))
                Text(finish.reason)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            Spacer(minLength: 8)
            Button("Undo", action: undo)
                .font(.subheadline.weight(.semibold))
                .buttonStyle(.bordered)
                .buttonBorderShape(.capsule)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
        .overlay(alignment: .bottom) { Countdown().padding(.horizontal, 18) }
        .padding(.horizontal, 16)
        .padding(.bottom, 8)
    }
}

/// A thin bar that drains over the undo window.
private struct Countdown: View {
    @State private var progress: CGFloat = 1

    var body: some View {
        GeometryReader { geometry in
            Capsule()
                .fill(.tint.opacity(0.6))
                .frame(width: geometry.size.width * progress, height: 2)
        }
        .frame(height: 2)
        .onAppear {
            withAnimation(.linear(duration: 5)) { progress = 0 }
        }
    }
}
