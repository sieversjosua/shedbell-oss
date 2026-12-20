import SwiftUI

/// The session cover before its shed is known (a push tap with several sheds): looks like a
/// session that is connecting, then either becomes the session or says why it can't.
struct SessionLocatorView: View {
    let route: SessionRoute

    @EnvironmentObject private var model: AppModel

    var body: some View {
        ZStack {
            Theme.background.ignoresSafeArea()
            switch route.target {
            case .locating, .shed:
                VStack(spacing: 14) {
                    ProgressView().tint(.black)
                    Text("Connecting to your Mac…")
                        .font(.footnote)
                        .foregroundStyle(Theme.muted)
                }
                .transition(.opacity)
            case .missing(let title, let message, let canRetry):
                StatusCard(symbol: "questionmark.app.dashed", title: title, message: message) {
                    VStack(spacing: 10) {
                        Button("Back to Inbox") { model.closeSession() }
                            .buttonStyle(PrimaryButtonStyle(height: 48))
                        if canRetry {
                            Button("Try Again") { model.retryLocating() }
                                .buttonStyle(SoftButtonStyle(height: 48))
                        }
                    }
                }
            }
        }
        .safeAreaInset(edge: .top, spacing: 0) {
            HStack {
                Button {
                    model.closeSession()
                } label: {
                    Image(systemName: "chevron.left")
                }
                .buttonStyle(RoundChromeButtonStyle())
                .accessibilityLabel("Back to inbox")
                Spacer()
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 8)
        }
        .foregroundStyle(.black)
        .preferredColorScheme(.light)
        .animation(.easeInOut(duration: 0.2), value: route)
    }
}
