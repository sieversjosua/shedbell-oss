import CoreVideo
import Foundation
import Vision

/// Watches the stream for a passkey QR code (a `FIDO:/…` link from a browser's "use a phone"
/// option). Handing that link to iOS lets this iPhone approve the sign-in, provided it is within
/// Bluetooth range of the shed; hybrid passkeys check proximity by design.
final class PasskeyQRDetector: @unchecked Sendable {
    /// Called on the main thread with the current link, or nil once it has left the screen.
    var onChange: @MainActor (URL?) -> Void = { _ in }

    private let queue = DispatchQueue(label: "com.shedbell.qr", qos: .utility)
    private let lock = NSLock()
    /// Under `lock`: a scan is running or due, and the frame for it.
    private var busy = false
    private var waiting: CVPixelBuffer?
    /// Only on `queue`.
    private var current: URL?
    private var lastSeen = Date.distantPast

    /// Twice a second is plenty for a code that stays up until it is used.
    private let interval: TimeInterval = 0.5
    /// Keep offering the link briefly after a missed scan (compression, a cursor over the code).
    private let linger: TimeInterval = 3

    /// Cheap to call per displayed frame; scans at most every `interval`, never concurrently. A window
    /// at rest sends no more frames, so the latest one always gets its scan.
    func offer(_ pixelBuffer: CVPixelBuffer) {
        let start = lock.withLock {
            waiting = pixelBuffer
            defer { busy = true }
            return !busy
        }
        if start { scan() }
    }

    /// Scans what waits, then looks again after `interval` until nothing does.
    private func scan() {
        queue.async { [self] in
            let next: CVPixelBuffer? = lock.withLock {
                defer { waiting = nil }
                busy = waiting != nil
                return waiting
            }
            guard let frame = next else { return }
            let link = Self.fidoLink(in: frame)
            if link != nil { lastSeen = Date() }
            if link == nil, current != nil, Date().timeIntervalSince(lastSeen) <= linger {
                // A missed scan or the code's end? Decided by the same frame, a little later.
                lock.withLock { waiting = waiting ?? frame }
            } else if link != current {
                current = link
                DispatchQueue.main.async { MainActor.assumeIsolated { self.onChange(link) } }
            }
            queue.asyncAfter(deadline: .now() + interval) { [self] in scan() }
        }
    }

    private static func fidoLink(in pixelBuffer: CVPixelBuffer) -> URL? {
        let request = VNDetectBarcodesRequest()
        request.symbologies = [.qr]
        #if targetEnvironment(simulator)
        request.revision = 1 // The later ones find nothing there.
        #endif
        try? VNImageRequestHandler(cvPixelBuffer: pixelBuffer).perform([request])
        return (request.results ?? [])
            .compactMap(\.payloadStringValue)
            .first { $0.uppercased().hasPrefix("FIDO:/") }
            .flatMap(URL.init(string:))
    }
}
