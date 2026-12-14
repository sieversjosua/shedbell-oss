import SwiftUI

struct RequestRow: View {
    let request: HelpRequest
    /// Which shed it's on, when there are several.
    var shedName: String?

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                Text(request.reason)
                    .font(.body.weight(.medium))
                    .foregroundStyle(.primary)
                    .lineLimit(3)
                if request.ask != nil {
                    Label("Answer needed", systemImage: "questionmark.bubble")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.orange)
                }
                if let context = request.context {
                    Text(context)
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                if let shedName {
                    Text("\(Image(systemName: "desktopcomputer")) \(shedName)")
                        .font(.caption)
                        .foregroundStyle(.tertiary)
                        .lineLimit(1)
                        .accessibilityLabel("On \(shedName)")
                }
            }
            Spacer(minLength: 8)
            if let createdAt = request.createdAt {
                RelativeAge(date: createdAt)
            }
        }
        .padding(.vertical, 6)
        .contentShape(Rectangle())
    }
}

/// "now", "4 min", "2 h": compact and updated in place.
private struct RelativeAge: View {
    let date: Date

    var body: some View {
        TimelineView(.periodic(from: .now, by: 15)) { context in
            Text(Self.label(for: date, now: context.date))
                .font(.footnote)
                .monospacedDigit()
                .foregroundStyle(.tertiary)
        }
    }

    static func label(for date: Date, now: Date) -> String {
        let seconds = now.timeIntervalSince(date)
        switch seconds {
        case ..<60: return "now"
        case ..<3600: return "\(Int(seconds / 60)) min"
        case ..<86_400: return "\(Int(seconds / 3600)) h"
        default: return date.formatted(.dateTime.month(.abbreviated).day())
        }
    }
}
