import CoreVideo
import Foundation
import OSLog
import Vision

/// Watches the stream for a passkey QR code (a `FIDO:/…` link from a browser's "use a phone"
/// option). Handing that link to iOS lets this iPhone approve the sign-in, provided it is within
/// Bluetooth range of the shed; hybrid passkeys check proximity by design.
final class PasskeyQRDetector: @unchecked Sendable {
    /// Called on the main thread with the current link, or nil once it has left the screen.
    var onChange: @MainActor (URL?) -> Void = { _ in }

    private static let log = Logger(subsystem: "com.shedbell.app", category: "qr")
    /// Someone waits for the result. With `.utility` a busy system ran no scan for over 20 s.
    private let queue = DispatchQueue(label: "com.shedbell.qr", qos: .userInitiated)
    private let lock = NSLock()
    /// Under `lock`: a scan is running or due, and the frame for it with how often it was scanned.
    private var busy = false
    private var waiting: (frame: CVPixelBuffer, scans: Int)?
    /// Only on `queue`.
    private var current: URL?
    private var lastSeen = Date.distantPast
    private var lastError: String?

    private let read: (CVPixelBuffer) throws -> URL?
    /// Twice a second is plenty for a code that stays up until it is used.
    private let interval: TimeInterval
    /// Scans of one frame that find nothing before a window at rest is left alone: about 5 s.
    static let maxScans = 10
    /// Keep offering the link briefly after a missed scan (compression, a cursor over the code).
    private let linger: TimeInterval = 3

    init(interval: TimeInterval = 0.5, read: @escaping (CVPixelBuffer) throws -> URL? = PasskeyQRDetector.fidoLink) {
        self.interval = interval
        self.read = read
    }

    /// Cheap to call per displayed frame; scans at most every `interval`, never concurrently. A window
    /// at rest sends no more frames, so the latest one always gets its scan, and more if that finds nothing.
    func offer(_ pixelBuffer: CVPixelBuffer) {
        let start = lock.withLock {
            waiting = (pixelBuffer, 0)
            defer { busy = true }
            return !busy
        }
        if start { scan() }
    }

    /// Scans what waits, then looks again after `interval` until nothing does.
    private func scan() {
        queue.async { [self] in
            let next = lock.withLock {
                defer { waiting = nil }
                busy = waiting != nil
                return waiting
            }
            guard let (frame, scans) = next else { return }
            let link = readLink(in: frame)
            if link != nil { lastSeen = Date() }
            // A missed scan, no code, or the code's end? Decided by the same frame, a little later.
            let again = current == nil ? scans + 1 < Self.maxScans : Date().timeIntervalSince(lastSeen) <= linger
            if link == nil, again {
                lock.withLock { waiting = waiting ?? (frame, scans + 1) }
            } else if link != current {
                current = link
                DispatchQueue.main.async { MainActor.assumeIsolated { self.onChange(link) } }
            }
            queue.asyncAfter(deadline: .now() + interval) { [self] in scan() }
        }
    }

    /// A failed scan counts as a miss. Logged once until it changes: this runs twice a second.
    private func readLink(in frame: CVPixelBuffer) -> URL? {
        do {
            let link = try read(frame)
            lastError = nil
            return link
        } catch {
            let message = "\(error)"
            if message != lastError { Self.log.error("QR scan failed: \(message, privacy: .public)") }
            lastError = message
            return nil
        }
    }

    static func fidoLink(in pixelBuffer: CVPixelBuffer) throws -> URL? {
        let request = VNDetectBarcodesRequest()
        request.symbologies = [.qr]
        #if targetEnvironment(simulator)
        request.revision = 1 // The later ones find nothing there.
        #endif
        try VNImageRequestHandler(cvPixelBuffer: pixelBuffer).perform([request])
        return (request.results ?? [])
            .compactMap(\.payloadStringValue)
            .first { $0.uppercased().hasPrefix("FIDO:/") }
            .flatMap(URL.init(string:))
    }
}
