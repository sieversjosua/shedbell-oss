import AVFoundation
import SwiftUI

@main
struct ShedbellRXApp: App {
    var body: some Scene {
        WindowGroup { ContentView() }
    }
}

struct ContentView: View {
    @StateObject private var receiver = Receiver()
    @AppStorage("server") private var server = "127.0.0.1"

    var body: some View {
        ZStack(alignment: .topLeading) {
            Color.black.ignoresSafeArea()
            VideoView(receiver: receiver).ignoresSafeArea()
            VStack(alignment: .leading, spacing: 8) {
                if receiver.connected {
                    Text(receiver.hud)
                        .font(.system(size: 11, design: .monospaced))
                        .padding(8)
                        .background(.black.opacity(0.7), in: RoundedRectangle(cornerRadius: 6))
                    Button("Disconnect") { receiver.disconnect() }
                        .buttonStyle(.bordered)
                } else {
                    TextField("Sender tailnet IP", text: $server)
                        .textFieldStyle(.roundedBorder)
                        .keyboardType(.numbersAndPunctuation)
                        .autocorrectionDisabled()
                    Button("Connect") { receiver.connect(to: server) }
                        .buttonStyle(.borderedProminent)
                }
                Text(receiver.status)
                    .font(.system(size: 11, design: .monospaced))
            }
            .foregroundStyle(.white)
            .padding()
        }
        .persistentSystemOverlays(.hidden)
        .onAppear {
            UIApplication.shared.isIdleTimerDisabled = true
            // `-autoconnect` lets a benchmark script start a session without touching the phone.
            if ProcessInfo.processInfo.arguments.contains("-autoconnect") { receiver.connect(to: server) }
        }
    }
}

struct VideoView: UIViewRepresentable {
    let receiver: Receiver

    func makeUIView(context: Context) -> DisplayLayerView {
        let view = DisplayLayerView()
        receiver.attach(view.displayLayer)
        return view
    }

    func updateUIView(_ uiView: DisplayLayerView, context: Context) {}
}

final class DisplayLayerView: UIView {
    override class var layerClass: AnyClass { AVSampleBufferDisplayLayer.self }
    var displayLayer: AVSampleBufferDisplayLayer { layer as! AVSampleBufferDisplayLayer }
}
