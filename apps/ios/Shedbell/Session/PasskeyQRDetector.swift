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
    private var busy = false
    private var lastScan = Date.distantPast
    private var current: URL?
    private var lastSeen = Date.distantPast

    /// Twice a second is plenty for a code that stays up until it is used.
    private let interval: TimeInterval = 0.5
    /// Keep offering the link briefly after a missed scan (compression, a cursor over the code).
    private let linger: TimeInterval = 3

    /// Cheap to call per displayed frame; scans at most every `interval`, never concurrently.
    func offer(_ pixelBuffer: CVPixelBuffer) {
        let now = Date()
        let shouldScan = lock.withLock {
            guard !busy, now.timeIntervalSince(lastScan) >= interval else { return false }
            busy = true
            lastScan = now
            return true
        }
        guard shouldScan else { return }
        queue.async { [self] in
            let link = Self.fidoLink(in: pixelBuffer)
            let changed: (Bool, URL?) = lock.withLock {
                busy = false
                if let link {
                    lastSeen = now
                    guard link != current else { return (false, nil) }
                    current = link
                    return (true, link)
                }
                guard current != nil, now.timeIntervalSince(lastSeen) > linger else { return (false, nil) }
                current = nil
                return (true, nil)
            }
            guard changed.0 else { return }
            let url = changed.1
            DispatchQueue.main.async { MainActor.assumeIsolated { self.onChange(url) } }
        }
    }

    private static func fidoLink(in pixelBuffer: CVPixelBuffer) -> URL? {
        let request = VNDetectBarcodesRequest()
        request.symbologies = [.qr]
        try? VNImageRequestHandler(cvPixelBuffer: pixelBuffer).perform([request])
        return (request.results ?? [])
            .compactMap(\.payloadStringValue)
            .first { $0.uppercased().hasPrefix("FIDO:/") }
            .flatMap(URL.init(string:))
    }
}
