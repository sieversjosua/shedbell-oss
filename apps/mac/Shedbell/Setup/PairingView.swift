import AppKit
import CoreImage.CIFilterBuiltins
import SwiftUI

/// Renders the pairing URL as a QR code (docs/protocol.md, "Pairing (QR)").
enum QRCode {
    static func image(for text: String, side: CGFloat) -> NSImage? {
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(text.utf8)
        filter.correctionLevel = "M"
        guard let output = filter.outputImage else { return nil }
        // Scale with nearest-neighbour so modules stay sharp.
        let scale = side / output.extent.width
        let scaled = output.transformed(by: CGAffineTransform(scaleX: scale, y: scale))
        let rep = NSCIImageRep(ciImage: scaled)
        let image = NSImage(size: rep.size)
        image.addRepresentation(rep)
        return image
    }
}

struct PairingView: View {
    @EnvironmentObject private var model: AppModel
    @State private var copied = false

    var body: some View {
        VStack(spacing: 20) {
            VStack(spacing: 6) {
                Text("Pair your iPhone")
                    .font(.title2.weight(.semibold))
                Text("Open Shedbell on your iPhone and scan this code.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
            }
            qr
            if case let .ready(host, owner) = model.tailscale {
                VStack(spacing: 4) {
                    Text(host).font(.callout.monospaced())
                    Text("Owner: \(owner)")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                }
                Button(copied ? "Copied" : "Copy Address") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(host, forType: .string)
                    copied = true
                    Task { try? await Task.sleep(for: .seconds(1.5)); copied = false }
                }
                .controlSize(.regular)
            }
        }
        .padding(28)
        .frame(width: 340)
        .onAppear { model.windowAppeared() }
        .onDisappear { model.windowDisappeared() }
    }

    @ViewBuilder
    private var qr: some View {
        ZStack {
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .fill(.white)
                .shadow(color: .black.opacity(0.08), radius: 8, y: 2)
            if let url = model.pairing?.url, let image = QRCode.image(for: url, side: 440) {
                Image(nsImage: image)
                    .resizable()
                    .interpolation(.none)
                    .frame(width: 220, height: 220)
                    .accessibilityLabel("Pairing QR code")
            } else {
                VStack(spacing: 8) {
                    Image(systemName: "network.slash")
                        .font(.system(size: 28, weight: .light))
                    Text(model.daemonReachable ? "Waiting for Tailscale" : "Starting Shedbell…")
                        .font(.callout)
                }
                .foregroundStyle(.secondary)
            }
        }
        .frame(width: 252, height: 252)
    }
}
