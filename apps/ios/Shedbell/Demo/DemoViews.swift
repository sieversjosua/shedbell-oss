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
            .foregroundStyle(style == .onDark ? Color.white : Color.black)
            .padding(.horizontal, 8)
            .padding(.vertical, 4)
            .background(style == .onDark ? Color.black : Theme.soft, in: Capsule())
            .accessibilityLabel("Demo")
    }
}

/// Top of the demo inbox: what's simulated, and the way out. Sits in its own list section.
struct DemoBanner: View {
    let leave: () -> Void

    var body: some View {
        if DemoCapture.enabled { EmptyView() } else { banner }
    }

    private var banner: some View {
        HStack(alignment: .center, spacing: 12) {
            DemoPill()
            Text("A simulated Mac on this iPhone. Open a request to try it.")
                .font(.footnote)
                .foregroundStyle(Theme.muted)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 4)
            Button("Leave", action: leave)
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(.black)
                .buttonStyle(.borderless)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
        .background(Theme.card, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
    }
}

/// The trackpad model in two lines; the demo shows it until the first click.
struct GestureHint: View {
    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: "hand.draw")
                .font(.title3)
            VStack(alignment: .leading, spacing: 2) {
                Text("Tap to click, drag to aim with the pointer")
                    .font(.footnote.weight(.semibold))
                Text("Pinch to zoom, two fingers to scroll")
                    .font(.caption)
                    .foregroundStyle(.white.opacity(0.7))
            }
        }
        .foregroundStyle(.white)
        .padding(.horizontal, 18)
        .padding(.vertical, 11)
        .glass(tint: .black.opacity(0.8), in: Capsule(), fallback: .black.opacity(0.86), raised: true)
        .allowsHitTesting(false)
        .accessibilityElement(children: .combine)
    }
}
