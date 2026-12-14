import CoreVideo
import Foundation

struct DecodedFrame {
    let pixelBuffer: CVPixelBuffer
    /// Sender capture clock (ms, arbitrary origin).
    let rtpMs: Double
    /// Local wall clock (ms) when the first packet arrived / when decoding finished.
    let receivedMs: Double
    let decodedMs: Double
    /// Source draw time from the test barcode, in the sender's wall clock (ms).
    let sourceMs: Double?
}

/// Adaptive playout: each frame is shown at `rtp + base + delay`, where `base` is the fastest recent
/// transit (sender clock → decoded) and `delay` tracks recent transit jitter. On a calm link `delay`
/// shrinks towards zero (show as soon as decoded); during bursts it grows so clumped frames are
/// spread back out to their original spacing instead of flashing past.
final class PlayoutBuffer {
    private let lock = NSLock()
    private var queue: [DecodedFrame] = []
    private var transits: [(at: Double, value: Double)] = []
    private var base = 0.0
    private var delay = 0.0
    private var lastUpdate = 0.0

    private let baseWindowMs = 10_000.0
    private let jitterWindowMs = 2_000.0
    private let decayPerSecond = 30.0
    /// Connection setup produces unrepresentative jitter; ignore it.
    private let warmupMs = 1_000.0
    private var firstFrameMs: Double?
    private let maxDelay = 150.0
    private let maxQueued = 8

    var currentDelay: Double { lock.withLock { delay } }

    func push(_ frame: DecodedFrame) {
        lock.withLock {
            let now = frame.decodedMs
            let start = firstFrameMs ?? now
            firstFrameMs = start
            if now - start < warmupMs { transits.removeAll() }
            transits.append((now, frame.decodedMs - frame.rtpMs))
            transits.removeAll { now - $0.at > baseWindowMs }
            base = transits.map(\.value).min() ?? 0

            let recent = transits.filter { now - $0.at <= jitterWindowMs }.map { $0.value - base }.sorted()
            let p95 = recent.isEmpty ? 0 : recent[min(recent.count - 1, Int(0.95 * Double(recent.count)))]
            let elapsed = lastUpdate == 0 ? 0 : (now - lastUpdate) / 1000
            lastUpdate = now
            // Fast attack, slow release.
            delay = p95 > delay ? p95 : max(p95, delay - decayPerSecond * elapsed)
            delay = min(delay, maxDelay)

            queue.append(frame)
            if queue.count > maxQueued { queue.removeFirst(queue.count - 1) }
        }
    }

    /// Returns the newest frame whose scheduled time is at or before `deadlineMs`, plus how many
    /// older due frames were skipped to get there.
    func take(dueBy deadlineMs: Double) -> (frame: DecodedFrame, skipped: Int)? {
        lock.withLock {
            var due: DecodedFrame?
            var skipped = 0
            while let first = queue.first, first.rtpMs + base + delay <= deadlineMs {
                if due != nil { skipped += 1 }
                due = queue.removeFirst()
            }
            return due.map { ($0, skipped) }
        }
    }

    func reset() {
        lock.withLock {
            queue.removeAll()
            transits.removeAll()
            delay = 0
            lastUpdate = 0
            firstFrameMs = nil
        }
    }
}
