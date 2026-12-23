import AVFoundation
import SwiftUI
import VisionKit

/// Full-screen camera that reads the pairing QR code from the Mac and pairs on the spot.
/// `onPaired` fires after the success state has been on screen for a moment; the presenter saves
/// the shed and dismisses.
struct PairingScannerView: View {
    let onPaired: (PairingLink, String) -> Void
    /// "Enter address instead"; nil hides the option.
    var onManual: (() -> Void)?

    @Environment(\.dismiss) private var dismiss
    @Environment(\.openURL) private var openURL
    @StateObject private var pairing = PairingModel()
    @State private var camera: CameraAccess = .checking
    /// Brief hint for a QR code that isn't ours.
    @State private var hint: String?
    @State private var hintTask: Task<Void, Never>?
    @State private var rejectedPayload: String?
    @State private var detections = 0

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            cameraLayer
            VStack(spacing: 0) {
                topBar
                Spacer(minLength: 24)
                bottomPanel
            }
            .padding(.horizontal, 20)
            .padding(.bottom, 12)
        }
        .preferredColorScheme(.dark)
        .statusBarHidden()
        .animation(.spring(duration: 0.35), value: pairing.state)
        .animation(.easeInOut(duration: 0.2), value: hint)
        .sensoryFeedback(.impact(weight: .medium), trigger: detections)
        .sensoryFeedback(trigger: pairing.state) { _, state in
            switch state {
            case .paired: .success
            case .failed: .error
            default: nil
            }
        }
        .task {
            camera = await CameraAccess.resolve()
            #if DEBUG
            if ScannerMock.enabled {
                camera = .ready
                if let payload = ScannerMock.payload {
                    try? await Task.sleep(for: .seconds(1.5))
                    found(payload)
                }
            }
            #endif
        }
        .onChange(of: pairing.state) { _, state in
            guard case .paired(let link, let host) = state else { return }
            Task {
                try? await Task.sleep(for: .milliseconds(900))
                onPaired(link, host)
            }
        }
    }

    // MARK: - Camera

    @ViewBuilder
    private var cameraLayer: some View {
        switch camera {
        case .checking:
            EmptyView()
        case .ready:
            #if DEBUG
            if ScannerMock.enabled {
                ScannerMock.Feed()
            } else {
                QRScanner(isActive: pairing.isIdle, onCode: found)
                    .ignoresSafeArea()
                    .accessibilityHidden(true)
            }
            #else
            QRScanner(isActive: pairing.isIdle, onCode: found)
                .ignoresSafeArea()
                .accessibilityHidden(true)
            #endif
            Viewfinder(state: viewfinderState)
                .accessibilityHidden(true)
        case .denied:
            CameraUnavailable(
                symbol: "camera.fill",
                title: "Camera access is off",
                message: "Allow the camera in Settings to scan the code, or enter the address by hand.",
                actionTitle: "Open Settings"
            ) {
                if let url = URL(string: UIApplication.openSettingsURLString) { openURL(url) }
            }
        case .unsupported:
            CameraUnavailable(
                symbol: "qrcode.viewfinder",
                title: "Scanning isn't available here",
                message: "Scan the code with the Camera app instead (it opens Shedbell), or enter the address by hand.",
                actionTitle: nil,
                action: nil)
        }
    }

    private var viewfinderState: Viewfinder.State {
        switch pairing.state {
        case .idle: hint == nil ? .searching : .rejected
        case .connecting: .locked
        case .paired: .done
        case .failed: .rejected
        }
    }

    private func found(_ payload: String) {
        guard pairing.isIdle else { return }
        do {
            let link = try PairingLink(string: payload)
            detections += 1
            hint = nil
            pairing.pair(link)
        } catch let error as PairingLink.ParseError {
            // The same foreign code stays in view; say it once.
            guard payload != rejectedPayload else { return }
            rejectedPayload = payload
            if error == .unsupportedVersion {
                pairing.show(.invalid(error))
            } else {
                showHint("That's not a Shedbell code")
            }
        } catch {}
    }

    private func showHint(_ text: String) {
        hint = text
        hintTask?.cancel()
        hintTask = Task {
            try? await Task.sleep(for: .seconds(2.5))
            guard !Task.isCancelled else { return }
            hint = nil
            rejectedPayload = nil
        }
    }

    // MARK: - Chrome

    private var topBar: some View {
        HStack {
            Button {
                dismiss()
            } label: {
                Image(systemName: "xmark")
                    .font(.body.weight(.semibold))
                    .frame(width: 44, height: 44)
                    .glass(tint: nil, interactive: true, in: Circle(), fallback: .ultraThinMaterial)
            }
            .accessibilityLabel("Close")
            Spacer()
        }
        .padding(.top, 8)
        .foregroundStyle(.white)
    }

    @ViewBuilder
    private var bottomPanel: some View {
        if pairing.isIdle {
            VStack(spacing: 14) {
                VStack(spacing: 6) {
                    Text(hint ?? "Scan the code on your Mac")
                        .font(.title3.weight(.semibold))
                        .contentTransition(.opacity)
                    Text("In Shedbell on your Mac, choose Pair iPhone.")
                        .font(.subheadline)
                        .foregroundStyle(.white.opacity(0.7))
                }
                .multilineTextAlignment(.center)
                .accessibilityElement(children: .combine)
                .accessibilityAddTraits(.updatesFrequently)

                if let onManual {
                    Button("Enter Address Instead", action: onManual)
                        .font(.subheadline.weight(.medium))
                        .foregroundStyle(.white)
                        .padding(.horizontal, 16)
                        .frame(minHeight: 44)
                        .glass(tint: nil, interactive: true, in: Capsule(), fallback: .ultraThinMaterial)
                }
            }
            .foregroundStyle(.white)
            .padding(.bottom, 8)
            .transition(.opacity)
        } else {
            PairingStatusCard(
                state: pairing.state,
                retry: { pairing.retry() },
                secondary: ("Scan Again", {
                    rejectedPayload = nil
                    pairing.reset()
                }))
                .transition(.move(edge: .bottom).combined(with: .opacity))
        }
    }
}

// MARK: - Pairing status

/// Connecting / paired / failed, as a card. Works on the camera (dark) and in a sheet.
struct PairingStatusCard: View {
    let state: PairingModel.State
    let retry: () -> Void
    let secondary: (title: String, action: () -> Void)?

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack(alignment: .top, spacing: 14) {
                icon
                    .frame(width: 30, height: 30)
                VStack(alignment: .leading, spacing: 4) {
                    Text(title)
                        .font(.headline)
                    if let message {
                        Text(message)
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    if let account {
                        // One unbroken line: an account name must never be hyphenated.
                        Label(account, systemImage: "person.crop.circle")
                            .font(.subheadline.weight(.medium))
                            .lineLimit(1)
                            .minimumScaleFactor(0.7)
                            .padding(.top, 4)
                            .accessibilityLabel("Tailscale account \(account)")
                    }
                }
                .layoutPriority(1)
                Spacer(minLength: 0)
            }
            .accessibilityElement(children: .combine)

            if case .failed(let link, _) = state {
                HStack(spacing: 10) {
                    if let secondary {
                        Button(action: secondary.action) {
                            Text(secondary.title).frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.bordered)
                    }
                    if link != nil {
                        Button(action: retry) {
                            Text("Try Again").fontWeight(.semibold).frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.borderedProminent)
                        .foregroundStyle(Color(.systemBackground)) // the tint is black/white, so the label flips with it
                    }
                }
                .controlSize(.large)
            }
        }
        .padding(18)
        .fixedSize(horizontal: false, vertical: true)
        .glass(tint: nil, in: RoundedRectangle(cornerRadius: 28, style: .continuous), fallback: .regularMaterial)
    }

    @ViewBuilder
    private var icon: some View {
        switch state {
        case .idle, .connecting:
            ProgressView()
        case .paired:
            Image(systemName: "checkmark.circle.fill")
                .font(.title2)
                .foregroundStyle(.green)
                .transition(.scale.combined(with: .opacity))
        case .failed:
            Image(systemName: "exclamationmark.triangle.fill")
                .font(.title2)
                .foregroundStyle(.orange)
        }
    }

    private var title: String {
        switch state {
        case .idle: "Ready"
        case .connecting(let link): "Connecting to \(link.name)…"
        case .paired(let link, _): "Paired with \(link.name)"
        case .failed(_, let failure): failure.title
        }
    }

    private var account: String? {
        switch state {
        case .connecting(let link): link.owner
        case .failed(_, let failure): failure.account
        default: nil
        }
    }

    private var message: String? {
        switch state {
        case .idle: nil
        case .connecting(let link): link.owner == nil ? link.candidates.first : nil
        case .paired: "You'll get a notification when an agent needs you."
        case .failed(_, let failure): failure.message
        }
    }
}

/// Pairing started from a `shedbell://pair` link (e.g. scanned with the Camera app).
struct PairingSheet: View {
    let incoming: IncomingPairing
    let onPaired: (PairingLink, String) -> Void

    @Environment(\.dismiss) private var dismiss
    @StateObject private var pairing = PairingModel()

    var body: some View {
        VStack(spacing: 20) {
            ShedMark(size: 56)
                .padding(.top, 28)
            PairingStatusCard(
                state: pairing.state,
                retry: { pairing.retry() },
                secondary: ("Cancel", { dismiss() }))
        }
        .padding(.horizontal, 20)
        .padding(.bottom, 20)
        .frame(maxHeight: .infinity, alignment: .top)
        .presentationDetents([.height(320)])
        .presentationDragIndicator(.visible)
        .animation(.spring(duration: 0.35), value: pairing.state)
        .sensoryFeedback(trigger: pairing.state) { _, state in
            switch state {
            case .paired: .success
            case .failed: .error
            default: nil
            }
        }
        .task {
            switch incoming {
            case .link(let link): pairing.pair(link)
            case .invalid(let error): pairing.show(.invalid(error))
            }
        }
        .onChange(of: pairing.state) { _, state in
            guard case .paired(let link, let host) = state else { return }
            Task {
                try? await Task.sleep(for: .milliseconds(900))
                onPaired(link, host)
            }
        }
    }
}

// MARK: - Pieces

/// The app icon's tile (black, white mark), for setup and pairing.
struct ShedMark: View {
    var size: CGFloat = 72

    var body: some View {
        let tile = RoundedRectangle(cornerRadius: size * 0.27, style: .continuous)
        Image("ShedTile")
            .resizable()
            .interpolation(.high)
            .frame(width: size, height: size)
            .clipShape(tile)
            // Keeps the black tile's edge visible on a dark background.
            .overlay(tile.strokeBorder(Color.white.opacity(0.14), lineWidth: 1))
            .shadow(color: .black.opacity(0.18), radius: 12, y: 6)
            .accessibilityHidden(true)
    }
}

/// Corner brackets around the scan area; they tighten and change colour with the state.
private struct Viewfinder: View {
    enum State { case searching, locked, done, rejected }
    let state: State

    var body: some View {
        GeometryReader { proxy in
            let side = min(proxy.size.width * 0.68, 300)
            ZStack {
                // Dim everything but the square.
                Rectangle()
                    .fill(.black.opacity(0.45))
                    .mask {
                        Rectangle()
                            .overlay {
                                RoundedRectangle(cornerRadius: 28, style: .continuous)
                                    .frame(width: side, height: side)
                                    .offset(y: lift(proxy))
                                    .blendMode(.destinationOut)
                            }
                            .compositingGroup()
                    }
                Corners()
                    .stroke(color, style: StrokeStyle(lineWidth: 5, lineCap: .round))
                    .frame(width: side, height: side)
                    .scaleEffect(state == .searching || state == .rejected ? 1 : 0.94)
                    .offset(y: lift(proxy))
            }
            .frame(width: proxy.size.width, height: proxy.size.height)
        }
        .ignoresSafeArea()
        .animation(.spring(duration: 0.3), value: state)
    }

    /// Sits a little above centre, clear of the instructions.
    private func lift(_ proxy: GeometryProxy) -> CGFloat { -proxy.size.height * 0.04 }

    private var color: Color {
        switch state {
        case .searching: .white
        case .locked: .white
        case .done: .green
        case .rejected: .orange
        }
    }
}

private struct Corners: Shape {
    func path(in rect: CGRect) -> Path {
        let length = rect.width * 0.18
        let radius: CGFloat = 28
        var path = Path()
        for (corner, dx, dy) in [
            (CGPoint(x: rect.minX, y: rect.minY), 1.0, 1.0), (CGPoint(x: rect.maxX, y: rect.minY), -1.0, 1.0),
            (CGPoint(x: rect.maxX, y: rect.maxY), -1.0, -1.0), (CGPoint(x: rect.minX, y: rect.maxY), 1.0, -1.0),
        ] {
            path.move(to: CGPoint(x: corner.x, y: corner.y + dy * length))
            path.addLine(to: CGPoint(x: corner.x, y: corner.y + dy * radius))
            path.addQuadCurve(
                to: CGPoint(x: corner.x + dx * radius, y: corner.y), control: corner)
            path.addLine(to: CGPoint(x: corner.x + dx * length, y: corner.y))
        }
        return path
    }
}

private struct CameraUnavailable: View {
    let symbol: String
    let title: String
    let message: String
    let actionTitle: String?
    let action: (() -> Void)?

    var body: some View {
        VStack(spacing: 14) {
            Image(systemName: symbol)
                .font(.system(size: 40, weight: .light))
                .foregroundStyle(.white.opacity(0.7))
                .accessibilityHidden(true)
            Text(title)
                .font(.title3.weight(.semibold))
            Text(message)
                .font(.subheadline)
                .foregroundStyle(.white.opacity(0.7))
                .multilineTextAlignment(.center)
            if let actionTitle, let action {
                Button(actionTitle, action: action)
                    .buttonStyle(.borderedProminent)
                    .foregroundStyle(Color(.systemBackground)) // the tint is black/white, so the label flips with it
                    .padding(.top, 4)
            }
        }
        .foregroundStyle(.white)
        .padding(32)
        .frame(maxWidth: 360)
        .offset(y: -40)
    }
}

/// Camera permission and device support for scanning.
enum CameraAccess {
    case checking, ready, denied, unsupported

    @MainActor
    static func resolve() async -> CameraAccess {
        guard DataScannerViewController.isSupported else { return .unsupported }
        switch AVCaptureDevice.authorizationStatus(for: .video) {
        case .authorized: return .ready
        case .notDetermined: return await AVCaptureDevice.requestAccess(for: .video) ? .ready : .denied
        default: return .denied
        }
    }
}

/// VisionKit's live QR scanner. Scans while `isActive`; reports each newly seen code's text.
private struct QRScanner: UIViewControllerRepresentable {
    let isActive: Bool
    let onCode: (String) -> Void

    func makeCoordinator() -> Coordinator { Coordinator(onCode: onCode) }

    func makeUIViewController(context: Context) -> DataScannerViewController {
        let scanner = DataScannerViewController(
            recognizedDataTypes: [.barcode(symbologies: [.qr])],
            qualityLevel: .balanced,
            recognizesMultipleItems: false,
            isHighFrameRateTrackingEnabled: false,
            isPinchToZoomEnabled: true,
            isGuidanceEnabled: false,
            isHighlightingEnabled: false)
        scanner.delegate = context.coordinator
        return scanner
    }

    func updateUIViewController(_ scanner: DataScannerViewController, context: Context) {
        context.coordinator.onCode = onCode
        if isActive, !scanner.isScanning {
            try? scanner.startScanning()
        } else if !isActive, scanner.isScanning {
            scanner.stopScanning()
        }
    }

    static func dismantleUIViewController(_ scanner: DataScannerViewController, coordinator: Coordinator) {
        scanner.stopScanning()
    }

    final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        var onCode: (String) -> Void

        init(onCode: @escaping (String) -> Void) {
            self.onCode = onCode
        }

        func dataScanner(
            _ dataScanner: DataScannerViewController, didAdd addedItems: [RecognizedItem], allItems: [RecognizedItem]
        ) {
            for item in addedItems {
                if case .barcode(let code) = item, let payload = code.payloadStringValue {
                    onCode(payload)
                    return
                }
            }
        }
    }
}

#if DEBUG
/// Simulator screenshots (no camera): `-mockCamera YES` shows a stand-in feed, and `-mockScan <text>`
/// "scans" that text after a moment.
enum ScannerMock {
    static var enabled: Bool { UserDefaults.standard.bool(forKey: "mockCamera") }
    static var payload: String? { UserDefaults.standard.string(forKey: "mockScan") }

    struct Feed: View {
        var body: some View {
            ZStack {
                LinearGradient(colors: [Color(white: 0.32), Color(white: 0.12)], startPoint: .top, endPoint: .bottom)
                RoundedRectangle(cornerRadius: 18, style: .continuous)
                    .fill(Color(white: 0.93))
                    .frame(width: 330, height: 420)
                    .overlay {
                        Image(systemName: "qrcode")
                            .resizable()
                            .interpolation(.none)
                            .scaledToFit()
                            .frame(width: 190)
                            .foregroundStyle(.black)
                    }
                    .rotationEffect(.degrees(-4))
                    .blur(radius: 0.6)
            }
            .ignoresSafeArea()
        }
    }
}
#endif
