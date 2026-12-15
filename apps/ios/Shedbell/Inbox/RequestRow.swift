import SwiftUI

/// A pending request in the inbox: which app, what the agent wants, who asks, and how long ago.
struct RequestRow: View {
    let request: HelpRequest
    /// Which shed it's on, when there are several.
    var shedName: String?

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            AppGlyph(app: request.app)
            VStack(alignment: .leading, spacing: 3) {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(request.reason)
                        .font(.body.weight(.semibold))
                        .foregroundStyle(.primary)
                        .lineLimit(3)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    if let createdAt = request.createdAt {
                        RelativeAge(date: createdAt)
                    }
                }
                if let context = request.context {
                    Text(context)
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                if request.ask != nil || shedName != nil {
                    // Side by side when they fit, stacked at large text sizes.
                    ViewThatFits(in: .horizontal) {
                        HStack(spacing: 8) { tags }
                        VStack(alignment: .leading, spacing: 4) { tags }
                    }
                    .padding(.top, 3)
                }
            }
        }
        .padding(.vertical, 4)
        .contentShape(Rectangle())
    }

    @ViewBuilder private var tags: some View {
        if request.ask != nil { AnswerTag() }
        if let shedName {
            Label(shedName, systemImage: "desktopcomputer")
                .labelStyle(.compact)
                .font(.footnote)
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .accessibilityLabel("On \(shedName)")
        }
    }
}

/// "Answer needed": the agent wants a code or a short text back.
private struct AnswerTag: View {
    var body: some View {
        Label("Answer needed", systemImage: "text.bubble.fill")
            .labelStyle(.compact)
            .font(.caption.weight(.semibold))
            .foregroundStyle(.orange)
            .lineLimit(1)
            .fixedSize()
            .padding(.horizontal, 7)
            .padding(.vertical, 3)
            .background(.orange.opacity(0.14), in: Capsule())
    }
}

/// The app a request is about, as a small rounded tile like Settings uses.
struct AppGlyph: View {
    let app: String?
    var size: CGFloat = 36
    @ScaledMetric(relativeTo: .body) private var scale: CGFloat = 1

    var body: some View {
        let (symbol, color) = Self.style(for: app)
        // Grows with Dynamic Type, but not without bound.
        let side = size * min(scale, 1.4)
        Image(systemName: symbol)
            .font(.system(size: side * 0.48, weight: .medium))
            .foregroundStyle(.white)
            .frame(width: side, height: side)
            .background(color.gradient, in: RoundedRectangle(cornerRadius: side * 0.26, style: .continuous))
            .accessibilityHidden(true)
    }

    static func style(for app: String?) -> (String, Color) {
        let name = (app ?? "").lowercased()
        if name.contains("safari") { return ("safari", .blue) }
        if ["chrome", "firefox", "arc", "edge", "brave", "browser", "orion"].contains(where: name.contains) {
            return ("globe", .blue)
        }
        if ["terminal", "iterm", "ghostty", "warp", "kitty", "shell"].contains(where: name.contains) {
            return ("terminal", Color(white: 0.25))
        }
        if ["xcode", "code", "simulator"].contains(where: name.contains) { return ("hammer", .indigo) }
        if name.contains("screen") { return ("display", .teal) }
        if ["system settings", "preferences", "installer"].contains(where: name.contains) { return ("gearshape", .gray) }
        return ("macwindow", .teal)
    }
}

/// Icon and title close together, for small inline labels.
struct CompactLabelStyle: LabelStyle {
    func makeBody(configuration: Configuration) -> some View {
        HStack(spacing: 4) {
            configuration.icon.imageScale(.small)
            configuration.title
        }
    }
}

extension LabelStyle where Self == CompactLabelStyle {
    static var compact: CompactLabelStyle { CompactLabelStyle() }
}

/// "now", "4 min", "2 h": compact and updated in place.
private struct RelativeAge: View {
    let date: Date

    var body: some View {
        TimelineView(.periodic(from: .now, by: 15)) { context in
            Text(Self.label(for: date, now: context.date))
                .font(.subheadline)
                .monospacedDigit()
                .foregroundStyle(.secondary)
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
