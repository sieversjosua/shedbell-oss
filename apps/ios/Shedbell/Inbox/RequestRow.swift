import SwiftUI

/// The request at the top of the inbox, as one big card: who asks, what for, the window it is
/// about, and one black button. The whole card opens the window.
struct FocusCard: View {
    let request: HelpRequest
    /// Which shed it's on, when there are several.
    var shedName: String?
    /// False: from the last time the app ran.
    var isConfirmed = true
    let open: () -> Void

    var body: some View {
        let agent = AgentLabel(request.agent)
        Button(action: open) {
            VStack(alignment: .leading, spacing: 16) {
                HStack(spacing: 12) {
                    AgentBadge(agent: request.agent, size: 40)
                    VStack(alignment: .leading, spacing: 1) {
                        Text(agent.name)
                            .font(.subheadline.weight(.semibold))
                            .foregroundStyle(.black)
                        let detail = [agent.project, shedName].compactMap { $0 }
                        if !detail.isEmpty {
                            Text(detail.joined(separator: " · "))
                                .font(.footnote)
                                .foregroundStyle(Theme.muted)
                                .lineLimit(1)
                        }
                    }
                    Spacer(minLength: 8)
                    WaitingAge(date: request.createdAt, isConfirmed: isConfirmed)
                }

                Text(request.reason)
                    .font(.title2.weight(.bold))
                    .foregroundStyle(.black)
                    .multilineTextAlignment(.leading)
                    .lineLimit(4)
                    .fixedSize(horizontal: false, vertical: true)

                if request.ask != nil { WantsAnswerTag() }

                if !isSudo { WindowPanel(app: request.app, title: request.title) }

                Text(isSudo ? "Review" : "Open the window")
                    .font(.body.weight(.semibold))
                    .foregroundStyle(.white)
                    .frame(maxWidth: .infinity, minHeight: 56)
                    .glass(tint: .black, in: Capsule(), fallback: Color.black)
            }
            .padding(20)
            .background(Theme.card, in: RoundedRectangle(cornerRadius: Theme.cardRadius, style: .continuous))
            .shadow(color: .black.opacity(0.06), radius: 16, y: 6)
            .contentShape(RoundedRectangle(cornerRadius: Theme.cardRadius, style: .continuous))
        }
        .buttonStyle(PressableStyle())
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(accessibilityText)
        .accessibilityHint(isSudo ? "Opens the request" : "Opens the window")
        .accessibilityAddTraits(.isButton)
    }

    /// Approved on its own screen: there is no window to open.
    private var isSudo: Bool { SudoView.shows(request.id) }

    private var accessibilityText: String {
        var parts = [request.reason]
        if let context = request.context { parts.append(context) }
        if request.ask != nil { parts.append("Wants an answer back") }
        if let shedName { parts.append("On \(shedName)") }
        if !isConfirmed { parts.append("Not confirmed yet") }
        return parts.joined(separator: ", ")
    }
}

/// A request waiting behind the focus card: one line of what, one of who.
struct ThenRow: View {
    let request: HelpRequest
    var shedName: String?
    var isConfirmed = true
    let open: () -> Void

    var body: some View {
        let agent = AgentLabel(request.agent)
        Button(action: open) {
            HStack(spacing: 12) {
                AgentBadge(agent: request.agent, size: 36)
                VStack(alignment: .leading, spacing: 2) {
                    Text(request.reason)
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(.black)
                        .multilineTextAlignment(.leading)
                        .lineLimit(2)
                    Text([agent.name, shedName ?? request.app].compactMap { $0 }.joined(separator: " · "))
                        .font(.footnote)
                        .foregroundStyle(Theme.muted)
                        .lineLimit(1)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                VStack(alignment: .trailing, spacing: 4) {
                    WaitingAge(date: request.createdAt, isConfirmed: isConfirmed)
                    if request.ask != nil {
                        Image(systemName: "arrow.uturn.backward")
                            .font(.caption.weight(.bold))
                            .foregroundStyle(Theme.waiting)
                    }
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 14)
            .background(Theme.card, in: RoundedRectangle(cornerRadius: 22, style: .continuous))
            .contentShape(RoundedRectangle(cornerRadius: 22, style: .continuous))
        }
        .buttonStyle(PressableStyle())
        .accessibilityElement(children: .ignore)
        .accessibilityLabel([request.reason, request.context, request.ask != nil ? "Wants an answer back" : nil,
                              isConfirmed ? nil : "Not confirmed yet"]
            .compactMap { $0 }.joined(separator: ", "))
        .accessibilityAddTraits(.isButton)
    }
}

/// How long an agent has been waiting: an orange dot and "4 min", grey until its shed confirms it.
struct WaitingAge: View {
    let date: Date?
    var isConfirmed = true

    var body: some View {
        HStack(spacing: 5) {
            Circle().fill(isConfirmed ? Theme.waiting : Theme.line).frame(width: 7, height: 7)
            if let date { RelativeAge(date: date) }
        }
        .font(.footnote.weight(.medium))
        .foregroundStyle(Theme.muted)
    }
}

/// "Wants the code back": the agent expects a short answer when you finish.
struct WantsAnswerTag: View {
    var body: some View {
        Label("Wants the code back", systemImage: "arrow.uturn.backward")
            .labelStyle(.compact)
            .font(.footnote.weight(.semibold))
            .foregroundStyle(Theme.waiting)
            .padding(.horizontal, 10)
            .padding(.vertical, 5)
            .background(Theme.waiting.opacity(0.12), in: Capsule())
    }
}

/// The window a request is about, drawn as a window: the shed sends no thumbnail yet, so it shows
/// which app and which title the agent named.
struct WindowPanel: View {
    let app: String?
    let title: String?

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 6) {
                ForEach(0..<3) { _ in Circle().fill(Theme.line).frame(width: 9, height: 9) }
                Spacer()
            }
            .padding(.horizontal, 12)
            .frame(height: 28)
            Divider().overlay(Theme.line)
            VStack(spacing: 10) {
                AppGlyph(app: app, size: 44)
                VStack(spacing: 2) {
                    Text(title ?? app ?? "A window on your Mac")
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(.black)
                        .lineLimit(1)
                    if title != nil, let app {
                        Text(app)
                            .font(.footnote)
                            .foregroundStyle(Theme.muted)
                            .lineLimit(1)
                    }
                }
            }
            .padding(.horizontal, 16)
            .frame(maxWidth: .infinity)
            .frame(height: 124)
        }
        .background(Theme.background, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 18, style: .continuous).strokeBorder(Theme.line, lineWidth: 1))
        .accessibilityHidden(true)
    }
}

/// Cards press in a little, like system buttons.
struct PressableStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .scaleEffect(configuration.isPressed ? 0.98 : 1)
            .opacity(configuration.isPressed ? 0.9 : 1)
            .animation(.easeOut(duration: 0.15), value: configuration.isPressed)
    }
}

/// The app a request is about, as a small black tile.
struct AppGlyph: View {
    let app: String?
    var size: CGFloat = 36
    @ScaledMetric(relativeTo: .body) private var scale: CGFloat = 1

    var body: some View {
        // Grows with Dynamic Type, but not without bound.
        let side = size * min(scale, 1.4)
        Image(systemName: Self.symbol(for: app))
            .font(.system(size: side * 0.46, weight: .medium))
            .foregroundStyle(.white)
            .frame(width: side, height: side)
            .background(Color.black, in: RoundedRectangle(cornerRadius: side * 0.26, style: .continuous))
            .accessibilityHidden(true)
    }

    static func symbol(for app: String?) -> String {
        let name = (app ?? "").lowercased()
        if name.contains("safari") { return "safari" }
        if ["chrome", "firefox", "arc", "edge", "brave", "browser", "orion"].contains(where: name.contains) {
            return "globe"
        }
        if ["terminal", "iterm", "ghostty", "warp", "kitty", "shell"].contains(where: name.contains) { return "terminal" }
        if ["xcode", "code", "simulator"].contains(where: name.contains) { return "hammer" }
        if name.contains("screen") { return "display" }
        if ["system settings", "preferences", "installer"].contains(where: name.contains) { return "gearshape" }
        return "macwindow"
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
