import SwiftUI

/// A paired shed in the inbox's Machines section: whether it answers, and a tap to see its screen
/// without an agent asking.
struct MachineRow: View {
    let name: String
    /// What the inbox last heard from the shed; nil before the first answer.
    let reachability: InboxModel.Reachability?
    let isConnecting: Bool
    let connect: () -> Void

    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        Button(action: connect) {
            HStack(spacing: 12) {
                MachineGlyph(name: name)
                if typeSize.isAccessibilitySize {
                    // No room beside the name: the capsule goes under it.
                    VStack(alignment: .leading, spacing: 6) {
                        details
                        connectCapsule
                    }
                } else {
                    details
                    Spacer(minLength: 8)
                    connectCapsule
                }
            }
            .contentShape(Rectangle())
        }
        .disabled(isConnecting)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Connect to \(name)")
        .accessibilityValue(status)
        .accessibilityAddTraits(.isButton)
    }

    private var details: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(name)
                .font(.body)
                .foregroundStyle(Color.primary)
                .lineLimit(typeSize.isAccessibilitySize ? 2 : 1)
            StatusDot(label: status, color: dotColor)
        }
    }

    private var connectCapsule: some View {
        ZStack {
            Text("Connect")
                .font(.subheadline.weight(.semibold))
                .lineLimit(1)
                .opacity(isConnecting ? 0 : 1)
            if isConnecting { ProgressView().controlSize(.small) }
        }
        .foregroundStyle(.tint)
        .padding(.horizontal, 14)
        .padding(.vertical, 6)
        .background(.fill.tertiary, in: Capsule())
        .fixedSize()
    }

    private var status: String {
        if isConnecting { return "Connecting…" }
        switch reachability {
        case .reachable: return "Online"
        case .unreachable: return "Can't reach"
        case .checking, nil: return "Checking…"
        }
    }

    private var dotColor: Color {
        switch reachability {
        case .reachable: .green
        case .unreachable: .red
        case .checking, nil: .gray
        }
    }
}

/// A colored dot and a short status word.
struct StatusDot: View {
    let label: String
    let color: Color

    var body: some View {
        HStack(spacing: 5) {
            Circle()
                .fill(color)
                .frame(width: 7, height: 7)
            Text(label)
                .font(.footnote)
                .foregroundStyle(.secondary)
        }
    }
}

/// The machine, as a tile: a Mac mini looks like one, a MacBook like a laptop.
struct MachineGlyph: View {
    let name: String
    @ScaledMetric(relativeTo: .body) private var side: CGFloat = 36

    var body: some View {
        let side = min(self.side, 50)
        Image(systemName: Self.symbol(for: name))
            .font(.system(size: side * 0.46, weight: .medium))
            .foregroundStyle(.white)
            .frame(width: side, height: side)
            .background(Color.gray.gradient, in: RoundedRectangle(cornerRadius: side * 0.26, style: .continuous))
            .accessibilityHidden(true)
    }

    static func symbol(for name: String) -> String {
        let name = name.lowercased()
        if name.contains("mini") { return "macmini" }
        if name.contains("studio") { return "macstudio" }
        if name.contains("book") || name.contains("laptop") { return "laptopcomputer" }
        if name.contains("linux") || name.contains("server") { return "server.rack" }
        return "desktopcomputer"
    }
}
