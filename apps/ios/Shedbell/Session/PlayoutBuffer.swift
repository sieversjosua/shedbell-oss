import CoreVideo
import Foundation

struct DecodedFrame {
    let pixelBuffer: CVPixelBuffer
    /// Sender capture clock (ms, arbitrary origin).
    let rtpMs: Double
    /// Local wall clock (ms) when the frame's first packet arrived.
    let receivedMs: Double
    /// Keyframes are large: their extra transit is serialization, not network jitter.
    var keyframe = false
    /// Local wall clock (ms) when decoding finished.
    let decodedMs: Double
    /// Its size on the way here: a picture that only got sharper, or none at all, is a small one.
    var bytes = 0
}

enum WallClock {
    /// Epoch ms, the same clock the receive core uses for `received_ms`.
    static func nowMs() -> Double { Date().timeIntervalSince1970 * 1000 }
}

/// Adaptive playout: each frame is shown at `rtp + base + delay`, where `base` is the fastest recent
/// transit (sender clock → decoded) and `delay` tracks recent transit jitter. On a calm link `delay`
/// shrinks towards zero (show as soon as decoded); during bursts it grows so clumped frames are
/// spread back out to their original spacing instead of flashing past.
///
/// Frames are pushed from the receive thread and taken from the display link on the main thread.
final class PlayoutBuffer: @unchecked Sendable {
    private let lock = NSLock()
    private var queue: [DecodedFrame] = []
    private var transits: [(at: Double, value: Double)] = []
    private var base = 0.0
    private var delay = 0.0
    /// Share of recent transit jitter the delay absorbs. Higher = fewer hitches, a little more
    /// latency. Overridable for benchmarks with `-playoutPercentile 0.99`.
    private let percentile: Double = {
        let value = UserDefaults.standard.double(forKey: "playoutPercentile")
        return value > 0.5 && value < 1 ? value : 0.99
    }()

    /// Current adaptive playout delay (ms), for diagnostics.
    var currentDelay: Double { lock.withLock { delay } }
    private var lastUpdate = 0.0
    private var hurriedUntil = 0.0
    private var steeredUntil = 0.0
    private var onArrival: (@Sendable () -> Void)?
    /// How long after a click or key frames are shown at once.
    private let hurryMs = 600.0
    /// How long after a scroll or drag step the delay stays short, and how short: one frame.
    private let steerMs = 200.0
    private let steeredDelay = 8.0
    private var firstFrameMs: Double?
    /// The click or key whose answer isn't on screen yet.
    private var askedMs: Double?
    private var answers: [Double] = []
    /// Smaller frames aren't answers but keep-alives, a blinking caret, or finer detail.
    private let answerBytes = 600
    private let answerWithinMs = 3_000.0

    private let baseWindowMs = 10_000.0
    private let jitterWindowMs = 2_000.0
    private let decayPerSecond = 30.0
    /// Connection setup produces unrepresentative jitter; ignore it.
    private let warmupMs = 1_000.0
    private let maxDelay = 150.0
    /// Each holds a picture from the decoder. At 60 fps that is 117 ms of delay, at 120 fps 58 ms.
    private let maxQueued = 8
    private let smallSample = 50

    func push(_ frame: DecodedFrame) {
        let onArrival = lock.withLock {
            let now = frame.decodedMs
            let start = firstFrameMs ?? now
            firstFrameMs = start
            if now - start < warmupMs { transits.removeAll() }
            if !frame.keyframe {
                transits.append((now, frame.decodedMs - frame.rtpMs))
            }
            transits.removeAll { now - $0.at > baseWindowMs }
            base = transits.map(\.value).min() ?? 0

            let recent = transits.filter { now - $0.at <= jitterWindowMs }.map { $0.value - base }.sorted()
            // With few samples (a mostly static page sends a few frames per second) a high percentile
            // is just the single worst one; cap it at the second worst.
            let index = min(recent.count - 1, Int(percentile * Double(recent.count)))
            let target = recent.isEmpty ? 0 : recent[recent.count < smallSample ? max(0, min(index, recent.count - 2)) : index]
            let elapsed = lastUpdate == 0 ? 0 : (now - lastUpdate) / 1000
            lastUpdate = now
            // Fast attack, slow release.
            delay = target > delay ? target : max(target, delay - decayPerSecond * elapsed)
            delay = min(delay, maxDelay)

            queue.append(frame)
            // Only the surplus goes: the rest is still to be shown.
            if queue.count > maxQueued { queue.removeFirst(queue.count - maxQueued) }
            return self.onArrival
        }
        onArrival?()
    }

    /// Called on the receive thread after each new frame: one that is due already needn't wait for
    /// the display link's next turn.
    func onArrival(_ action: (@Sendable () -> Void)?) {
        lock.withLock { onArrival = action }
    }

    /// The human clicked or typed and waits for the answer: show frames as they come for a moment.
    /// Smoothing is for motion, and it would add its whole delay to every click and letter.
    func hurry(at now: Double = WallClock.nowMs()) {
        lock.withLock {
            hurriedUntil = now + hurryMs
            if askedMs.map({ now - $0 > answerWithinMs }) ?? true { askedMs = now }
        }
    }

    /// How long the answers since the last call took (ms), from the click or key to the picture.
    func takeAnswers() -> [Double] {
        lock.withLock {
            defer { answers = [] }
            return answers
        }
    }

    /// The picture follows the human's finger: trailing it is worse than a little unevenness.
    func steer(at now: Double = WallClock.nowMs()) {
        lock.withLock { steeredUntil = now + steerMs }
    }

    /// The longest delay the queue can hold: with more, frames would be dropped before they are due
    /// and the picture would stand still. A full queue's oldest frame is always due. Only a nearly
    /// full queue has a limit; a few frames close together say little about how fast it fills.
    private var roomInQueue: Double {
        guard queue.count >= maxQueued - 2, let first = queue.first, let last = queue.last else { return .infinity }
        let interval = (last.rtpMs - first.rtpMs) / Double(queue.count - 1)
        let late = queue.map { $0.decodedMs - $0.rtpMs - base }.min() ?? 0
        return late + interval * Double(maxQueued - 1)
    }

    /// The newest frame scheduled at or before `deadlineMs`; older due frames are skipped.
    func take(dueBy deadlineMs: Double) -> DecodedFrame? {
        lock.withLock {
            let delay = deadlineMs < hurriedUntil ? 0
                : min(delay, deadlineMs < steeredUntil ? steeredDelay : roomInQueue)
            var due: DecodedFrame?
            while let first = queue.first, first.rtpMs + base + delay <= deadlineMs {
                due = queue.removeFirst()
                if let asked = askedMs, first.bytes >= answerBytes, first.receivedMs > asked {
                    if deadlineMs - asked <= answerWithinMs { answers.append(deadlineMs - asked) }
                    askedMs = nil
                }
            }
            return due
        }
    }
}
