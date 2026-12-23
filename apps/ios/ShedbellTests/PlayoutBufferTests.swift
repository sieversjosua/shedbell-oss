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

    /// A click's answer doesn't wait for the smoothing.
    func testFramesComeAtOnceAfterAClick() throws {
        let (buffer, now) = try jittery()
        buffer.hurry(at: now)
        XCTAssertNotNil(buffer.take(dueBy: now + 5))
    }
}
