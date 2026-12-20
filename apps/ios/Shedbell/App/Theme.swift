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
}

/// The one black button per screen: Open the window, Done, Send and finish.
struct PrimaryButtonStyle: ButtonStyle {
    var height: CGFloat = 56
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.body.weight(.semibold))
            .foregroundStyle(.white)
            .frame(maxWidth: .infinity, minHeight: height)
            .background(Color.black, in: RoundedRectangle(cornerRadius: height * 0.32, style: .continuous))
            .contentShape(RoundedRectangle(cornerRadius: height * 0.32, style: .continuous))
            .opacity(isEnabled ? (configuration.isPressed ? 0.75 : 1) : 0.35)
            .animation(.easeOut(duration: 0.12), value: configuration.isPressed)
    }
}

/// Second rank next to the primary button: a soft grey fill, black text.
struct SoftButtonStyle: ButtonStyle {
    var height: CGFloat = 56
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.body.weight(.semibold))
            .foregroundStyle(.black)
            .frame(maxWidth: .infinity, minHeight: height)
            .background(Theme.soft, in: RoundedRectangle(cornerRadius: height * 0.32, style: .continuous))
            .contentShape(RoundedRectangle(cornerRadius: height * 0.32, style: .continuous))
            .opacity(isEnabled ? (configuration.isPressed ? 0.7 : 1) : 0.35)
            .animation(.easeOut(duration: 0.12), value: configuration.isPressed)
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
