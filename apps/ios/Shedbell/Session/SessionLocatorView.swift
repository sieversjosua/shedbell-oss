import SwiftUI

/// The session cover before its shed is known (a push tap with several sheds): looks like a
/// session that is connecting, then either becomes the session or says why it can't.
struct SessionLocatorView: View {
    let route: SessionRoute

    @EnvironmentObject private var model: AppModel

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            switch route.target {
            case .locating, .shed:
                VStack(spacing: 14) {
                    ProgressView().tint(.white)
                    Text("Connecting to your shed…")
                        .font(.footnote)
                        .foregroundStyle(.white.opacity(0.6))
                }
                .transition(.opacity)
            case .missing(let title, let message, let canRetry):
                StatusCard(symbol: "questionmark.app.dashed", title: title, message: message) {
                    HStack(spacing: 10) {
                        if canRetry {
                            Button("Try Again") { model.retryLocating() }
                                .buttonStyle(.bordered)
                                .tint(.white)
                        }
                        Button("Back to Inbox") { model.closeSession() }
                            .buttonStyle(.borderedProminent)
                            .tint(.white)
                            .foregroundStyle(.black)
                    }
                }
            }
        }
        .safeAreaInset(edge: .top, spacing: 0) {
            HStack {
                Button {
                    model.closeSession()
                } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 14, weight: .semibold))
                        .frame(width: 34, height: 34)
                        .background(.white.opacity(0.14), in: Circle())
                }
                .accessibilityLabel("Back to inbox")
                Spacer()
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
        }
        .foregroundStyle(.white)
        .preferredColorScheme(.dark)
        .statusBarHidden()
        .animation(.easeInOut(duration: 0.2), value: route)
    }
}
