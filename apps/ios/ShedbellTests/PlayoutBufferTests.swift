import CoreVideo
import XCTest

@testable import Shedbell

final class PlayoutBufferTests: XCTestCase {
    /// Two seconds of 60 fps whose transit swings by 60 ms, then one more frame.
    private func jittery() throws -> (buffer: PlayoutBuffer, last: Double) {
        let pixelBuffer = try pixels()
        let buffer = PlayoutBuffer()
        var last = 0.0
        for i in 0..<120 {
            let sent = Double(i) * 1000 / 60
            last = sent + (i % 4 == 0 ? 60 : 0)
            buffer.push(DecodedFrame(pixelBuffer: pixelBuffer, rtpMs: sent, receivedMs: last, decodedMs: last))
        }
        while buffer.take(dueBy: last + 1000) != nil {}
        last += 50
        buffer.push(DecodedFrame(pixelBuffer: pixelBuffer, rtpMs: last, receivedMs: last, decodedMs: last))
        return (buffer, last)
    }

    func testJitterIsSmoothed() throws {
        let (buffer, now) = try jittery()
        XCTAssertGreaterThan(buffer.currentDelay, 30)
        XCTAssertNil(buffer.take(dueBy: now + 5))
    }

    /// Scrolling keeps to the finger, a frame behind at most.
    func testScrollingWaitsOneFrameAtMost() throws {
        let (buffer, now) = try jittery()
        buffer.steer(at: now)
        XCTAssertNil(buffer.take(dueBy: now + 5))
        XCTAssertNotNil(buffer.take(dueBy: now + 9))
    }

    /// The view hears of each frame, and a due one can go on screen right then.
    func testFramesAreAnnounced() throws {
        let (buffer, now) = try jittery()
        let arrived = expectation(description: "arrived")
        buffer.onArrival { arrived.fulfill() }
        let pixels = try XCTUnwrap(buffer.take(dueBy: now + 1000)).pixelBuffer
        buffer.push(DecodedFrame(pixelBuffer: pixels, rtpMs: now, receivedMs: now, decodedMs: now))
        wait(for: [arrived], timeout: 1)
    }

    /// A click's answer doesn't wait for the smoothing.
    func testFramesComeAtOnceAfterAClick() throws {
        let (buffer, now) = try jittery()
        buffer.hurry(at: now)
        XCTAssertNotNil(buffer.take(dueBy: now + 5))
    }

    /// A video at `fps` on a 120 Hz display, on a simulated clock: when each picture that was seen
    /// went up, and when it was sent. `transit` is how long a frame sent at a given time takes; they
    /// arrive in order.
    private func play(
        fps: Double, seconds: Double, transit: (Double) -> Double
    ) throws -> [(at: Double, sent: Double)] {
        let pixelBuffer = try pixels()
        let buffer = PlayoutBuffer()
        var frames: [(sent: Double, at: Double)] = []
        for i in 0..<Int(seconds * fps) {
            let sent = Double(i) * 1000 / fps
            frames.append((sent, max(frames.last?.at ?? 0, sent + transit(sent))))
        }
        var next = 0
        var seen: [(at: Double, sent: Double)] = []
        for refresh in stride(from: 3.0, to: seconds * 1000, by: 1000.0 / 120) {
            // The display link asks one refresh ahead; a frame that arrives later is tried right away.
            var shown = buffer.take(dueBy: refresh)
            while next < frames.count, frames[next].at <= refresh {
                let (sent, at) = frames[next]
                next += 1
                buffer.push(DecodedFrame(pixelBuffer: pixelBuffer, rtpMs: sent, receivedMs: at, decodedMs: at))
                shown = buffer.take(dueBy: at) ?? shown
            }
            if let shown { seen.append((refresh, shown.rtpMs)) }
        }
        return seen
    }

    /// The network is gone for a moment, then everything arrives at once: the picture stands still
    /// for that moment, not for seconds after it.
    func testAVideoMovesOnRightAfterAHiccup() throws {
        for fps in [30.0, 60, 120] {
            for stall in [100.0, 200, 300, 1000] {
                let seen = try play(fps: fps, seconds: 11) { sent in
                    5 + (sent >= 5000 && sent < 5000 + stall ? 5000 + stall - sent : 0)
                }
                let name = "\(Int(fps)) fps, \(Int(stall)) ms"
                let gaps = zip(seen, seen.dropFirst()).map { $1.at - $0.at }
                XCTAssertLessThan(try XCTUnwrap(gaps.max()), stall + 40, name)
                // Once it moves again it does so evenly, at most the delay behind.
                let after = seen.filter { $0.at > 5000 + stall + 50 }
                let steps = zip(after, after.dropFirst()).map { $1.sent - $0.sent }
                XCTAssertLessThan(try XCTUnwrap(steps.max()), 2.5 * 1000 / fps, name)
                XCTAssertLessThan(try XCTUnwrap(after.map { $0.at - $0.sent }.max()), 170, name)
            }
        }
    }

    func testAVideoKeepsMovingWithAHiccupEveryTwoSeconds() throws {
        for fps in [60.0, 120] {
            let seen = try play(fps: fps, seconds: 15) { sent in
                let into = sent.truncatingRemainder(dividingBy: 2000)
                return 5 + (sent > 2000 && into < 200 ? 200 - into : 0)
            }
            let gaps = zip(seen, seen.dropFirst()).map { $1.at - $0.at }
            XCTAssertLessThan(try XCTUnwrap(gaps.max()), 240, "\(Int(fps)) fps")
        }
    }

    /// Jitter that needs more delay than a calm link's queue has room for is still smoothed: frames
    /// that come in clumps go on screen one by one.
    func testStrongJitterIsSmoothedAt120FramesPerSecond() throws {
        var state: UInt64 = 7
        let seen = try play(fps: 120, seconds: 12) { _ in
            state = state &* 6_364_136_223_846_793_005 &+ 1_442_695_040_888_963_407
            return Double(state >> 33) / Double(UInt64(1) << 31) * 100
        }.filter { $0.at > 3000 }
        let gaps = zip(seen, seen.dropFirst()).map { $1.at - $0.at }
        XCTAssertLessThan(try XCTUnwrap(gaps.max()), 60)
        XCTAssertGreaterThan(Double(seen.count) / (9 * 120), 0.85)
    }

    /// Whatever the timestamps do (repeat, jump, come unevenly), a full queue has a frame to show,
    /// so it never drops one unseen while the view keeps asking.
    func testAFullQueueAlwaysHasAFrameToShow() throws {
        let pixelBuffer = try pixels()
        for seed in 1...20 as ClosedRange<UInt64> {
            var state = seed
            func random() -> Double {
                state = state &* 6_364_136_223_846_793_005 &+ 1_442_695_040_888_963_407
                return Double(state >> 33) / Double(UInt64(1) << 31)
            }
            let buffer = PlayoutBuffer()
            var sent = 0.0, clock = 0.0, now = 0.0, missed = 0
            for i in 0..<400 {
                let kind = random()
                sent += kind < 0.1 ? 0 : kind < 0.2 ? random() * 300 : 1000 / 120
                if random() < 0.005 { clock += (random() - 0.5) * 20_000 }
                now = max(now + 0.1, sent + 5 + (random() < 0.05 ? random() * 400 : 0))
                buffer.push(DecodedFrame(
                    pixelBuffer: pixelBuffer, rtpMs: sent + clock, receivedMs: now, decodedMs: now))
                // Every eighth frame, as if the main thread had been busy since the last one.
                if i % 8 == 7, buffer.take(dueBy: now + 0.01) == nil { missed += 1 }
            }
            XCTAssertEqual(missed, 0, "seed \(seed)")
        }
    }

    /// Two frames with the same timestamp don't end the smoothing: the queue has plenty of room.
    func testAFewCloseFramesKeepTheDelay() throws {
        let (buffer, now) = try jittery()
        let pixelBuffer = try pixels()
        buffer.push(DecodedFrame(pixelBuffer: pixelBuffer, rtpMs: now, receivedMs: now + 1, decodedMs: now + 1))
        XCTAssertNil(buffer.take(dueBy: now + 5))
        XCTAssertNotNil(buffer.take(dueBy: now + 100))
    }

    /// Queued pictures come from the decoder's pool: never more than eight, even if nobody takes them.
    func testAtMostEightPicturesAreHeld() throws {
        final class Picture {
            weak var pixels: CVPixelBuffer?
            init(_ pixels: CVPixelBuffer) { self.pixels = pixels }
        }
        let buffer = PlayoutBuffer()
        var pictures: [Picture] = []
        for i in 0..<100 {
            try autoreleasepool {
                let ms = Double(i) * 1000 / 60
                let pixelBuffer = try pixels()
                pictures.append(Picture(pixelBuffer))
                buffer.push(DecodedFrame(pixelBuffer: pixelBuffer, rtpMs: ms, receivedMs: ms, decodedMs: ms))
            }
            XCTAssertLessThanOrEqual(pictures.filter { $0.pixels != nil }.count, 8)
        }
        XCTAssertNotNil(pictures.last?.pixels)
        withExtendedLifetime(buffer) {}
    }

    private func pixels() throws -> CVPixelBuffer {
        var pixels: CVPixelBuffer?
        CVPixelBufferCreate(nil, 16, 16, kCVPixelFormatType_32BGRA, nil, &pixels)
        return try XCTUnwrap(pixels)
    }
}
