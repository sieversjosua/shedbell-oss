import CoreVideo
import XCTest

@testable import Shedbell

final class PlayoutBufferTests: XCTestCase {
    /// Two seconds of 60 fps whose transit swings by 60 ms, then one more frame.
    private func jittery() throws -> (buffer: PlayoutBuffer, last: Double) {
        var pixels: CVPixelBuffer?
        CVPixelBufferCreate(nil, 16, 16, kCVPixelFormatType_32BGRA, nil, &pixels)
        let pixelBuffer = try XCTUnwrap(pixels)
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
}
