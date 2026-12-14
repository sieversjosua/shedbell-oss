import SwiftUI

/// "DEMO", wherever the demo shows simulated content.
struct DemoPill: View {
    enum Style { case adaptive, onDark }
    var style: Style = .adaptive

    var body: some View {
        if DemoCapture.enabled { EmptyView() } else { pill }
    }

    private var pill: some View {
        Text("DEMO")
            .font(.caption2.weight(.bold))
            .tracking(0.8)
            .foregroundStyle(style == .onDark ? Color.black : Color(.systemBackground))
            .padding(.horizontal, 9)
            .padding(.vertical, 5)
            .background(style == .onDark ? Color.white : Color.primary, in: Capsule())
            .accessibilityLabel("Demo")
    }
}

/// Top of the demo inbox: what's simulated, and the way out.
struct DemoBanner: View {
    let leave: () -> Void

    var body: some View {
        if DemoCapture.enabled { EmptyView() } else { banner }
    }

    private var banner: some View {
        HStack(alignment: .center, spacing: 12) {
            DemoPill()
            Text("A simulated shed on this iPhone. Open a request to try it.")
                .font(.footnote)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 4)
            Button("Leave", action: leave)
                .font(.footnote.weight(.semibold))
                .buttonStyle(.borderless)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 12)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .padding(.vertical, 4)
    }
}

/// The trackpad model in two lines; the demo shows it until the first click.
struct GestureHint: View {
    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: "hand.draw")
                .font(.title3)
            VStack(alignment: .leading, spacing: 2) {
                Text("Drag to move the pointer, tap to click")
                    .font(.footnote.weight(.semibold))
                Text("Pinch to zoom, two fingers to scroll")
                    .font(.caption)
                    .foregroundStyle(.white.opacity(0.7))
            }
        }
        .foregroundStyle(.white)
        .padding(.horizontal, 18)
        .padding(.vertical, 11)
        .background(.black.opacity(0.86), in: Capsule())
        .overlay(Capsule().strokeBorder(.white.opacity(0.14), lineWidth: 1))
        .shadow(color: .black.opacity(0.25), radius: 12, y: 4)
        .allowsHitTesting(false)
        .accessibilityElement(children: .combine)
    }
}
