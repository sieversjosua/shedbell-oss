import SwiftUI

/// The brand, as the app uses it: light only, black on white. Orange means an agent is waiting,
/// green that something is done. Nothing else gets a colour.
enum Theme {
    /// Screen background behind cards and the live window.
    static let background = Color(red: 0.961, green: 0.961, blue: 0.969) // #F5F5F7
    static let card = Color.white
    /// Quiet fills: chips, inactive buttons, the code field.
    static let soft = Color(red: 0.941, green: 0.941, blue: 0.949) // #F0F0F2
    static let line = Color(red: 0.890, green: 0.890, blue: 0.902) // #E3E3E6
    static let muted = Color(red: 0.431, green: 0.431, blue: 0.451) // #6E6E73
    static let waiting = Color(red: 1, green: 0.584, blue: 0) // #FF9500
    static let done = Color(red: 0.157, green: 0.655, blue: 0.271) // #28A745
    static let decline = Color(red: 1, green: 0.231, blue: 0.188) // #FF3B30

    static let cardRadius: CGFloat = 32

    /// Keeps glass light over a dark window, e.g. a terminal, so the black labels stay readable:
    /// iOS 26 turns it dark there, iOS 27 a mid grey.
    static let lightGlass: Color = if #available(iOS 27, *) { .white.opacity(0.3) } else { .white.opacity(0.8) }
}

extension View {
    /// Apple's Liquid Glass, for what floats above the content: buttons, bars, banners. Cards and
    /// lists stay plain. Before iOS 26 it's the flat `fallback`, with a shadow where it is `raised`,
    /// and dims while `pressed`, which glass shows by itself.
    @ViewBuilder
    func glass(
        tint: Color? = Theme.lightGlass, interactive: Bool = false, in shape: some Shape,
        fallback: some ShapeStyle = Theme.card, raised: Bool = false, pressed: Bool = false
    ) -> some View {
        if #available(iOS 26, *) {
            glassEffect(.regular.tint(tint).interactive(interactive), in: shape)
        } else {
            background(fallback, in: shape)
                .shadow(color: .black.opacity(raised ? 0.12 : 0), radius: 10, y: 3)
                .opacity(pressed ? 0.7 : 1)
                .animation(.easeOut(duration: 0.12), value: pressed)
        }
    }

    /// The system's prominent button in the app's black.
    @ViewBuilder
    func prominentButton() -> some View {
        if #available(iOS 26, *) {
            buttonStyle(.glassProminent).buttonBorderShape(.capsule)
        } else {
            buttonStyle(.borderedProminent).buttonBorderShape(.capsule)
        }
    }

    /// Buttons under a scrolling page: on glass the page runs on beneath them.
    @ViewBuilder
    func bottomActions(fallback: some ShapeStyle, @ViewBuilder _ actions: () -> some View) -> some View {
        if #available(iOS 26, *) {
            safeAreaBar(edge: .bottom, spacing: 0, content: actions)
                .scrollEdgeEffectStyle(.soft, for: .bottom)
        } else {
            safeAreaInset(edge: .bottom, spacing: 0) { actions().background(fallback) }
        }
    }
}

/// Glass buttons side by side: drawn together, so they reflect the same surroundings. An opacity on
/// the glass itself has no effect in here; disabled buttons dim their label.
struct GlassGroup<Content: View>: View {
    @ViewBuilder let content: Content

    var body: some View {
        if #available(iOS 26, *) {
            GlassEffectContainer(spacing: 4) { content }
        } else {
            content
        }
    }
}

/// The one black button per screen: Open the window, Done, Send and finish.
struct PrimaryButtonStyle: ButtonStyle {
    var height: CGFloat = 56
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.body.weight(.semibold))
            .foregroundStyle(.white)
            .opacity(isEnabled ? 1 : 0.4)
            .frame(maxWidth: .infinity, minHeight: height)
            .contentShape(Capsule())
            .glass(tint: .black, interactive: isEnabled, in: Capsule(), fallback: Color.black, pressed: configuration.isPressed)
    }
}

/// Second rank next to the primary button: clear glass, black text.
struct SoftButtonStyle: ButtonStyle {
    var height: CGFloat = 56
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.body.weight(.semibold))
            .foregroundStyle(.black)
            .opacity(isEnabled ? 1 : 0.4)
            .frame(maxWidth: .infinity, minHeight: height)
            .contentShape(Capsule())
            .glass(interactive: isEnabled, in: Capsule(), fallback: Theme.soft, pressed: configuration.isPressed)
    }
}

/// "Claude Code · checkout-service" split into who asks and for which project.
struct AgentLabel {
    let name: String
    let project: String?

    init(_ agent: String?) {
        let parts = (agent ?? "").components(separatedBy: " · ")
        let name = parts.first?.trimmingCharacters(in: .whitespaces) ?? ""
        name.isEmpty ? (self.name = "An agent") : (self.name = name)
        let rest = parts.dropFirst().joined(separator: " · ")
        project = rest.isEmpty ? nil : rest
    }

    /// "CC" for Claude Code, "CX" for Codex.
    var initials: String {
        let words = name.split(separator: " ")
        if words.count > 1 { return words.prefix(2).compactMap(\.first).map(String.init).joined().uppercased() }
        let letters = Array(name.uppercased())
        guard let first = letters.first else { return "?" }
        let second = letters.dropFirst().first { "AEIOU".contains($0) == false } ?? letters.dropFirst().first
        return String(first) + (second.map(String.init) ?? "")
    }
}

/// The agent as a small grey disc with its initials.
struct AgentBadge: View {
    let agent: String?
    var size: CGFloat = 36

    var body: some View {
        Text(AgentLabel(agent).initials)
            .font(.system(size: size * 0.34, weight: .bold))
            .foregroundStyle(.black)
            .frame(width: size, height: size)
            .background(Color(red: 0.91, green: 0.91, blue: 0.93), in: Circle())
            .accessibilityHidden(true)
    }
}

/// "now", "4 min", "2 h": compact and updated in place.
struct RelativeAge: View {
    let date: Date

    var body: some View {
        TimelineView(.periodic(from: .now, by: 15)) { context in
            Text(Self.label(for: date, now: context.date))
                .monospacedDigit()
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
