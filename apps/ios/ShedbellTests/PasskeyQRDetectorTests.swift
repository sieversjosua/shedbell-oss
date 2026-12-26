import CoreImage
import CoreImage.CIFilterBuiltins
import XCTest
@testable import Shedbell

@MainActor
final class PasskeyQRDetectorTests: XCTestCase {
    /// The dialog's last frame arrives right after another one, then the window is at rest.
    func testReadsTheLastFrameOfAWindowAtRest() async throws {
        let detector = PasskeyQRDetector()
        var links: [URL?] = []
        detector.onChange = { links.append($0) }
        detector.offer(try frame(nil))
        try await Task.sleep(for: .milliseconds(100))
        detector.offer(try frame("FIDO:/123456789"))
        try await wait(for: 10) { !links.isEmpty }
        XCTAssertEqual(links, [URL(string: "FIDO:/123456789")])
        detector.offer(try frame(nil))
        try await wait(for: 10) { links.count > 1 }
        XCTAssertEqual(links.last, .some(nil), "gone with the code")
    }

    /// Nothing comes after the dialog's last frame, so one missed or failed scan mustn't be the end.
    func testScansAFrameAtRestAgainAfterAMiss() async throws {
        let link = try XCTUnwrap(URL(string: "FIDO:/123456789"))
        let scans = Counter()
        let detector = PasskeyQRDetector(interval: 0.01) { _ in
            switch scans.next() {
            case 1: return nil
            case 2: throw CocoaError(.featureUnsupported)
            default: return link
            }
        }
        var links: [URL?] = []
        detector.onChange = { links.append($0) }
        detector.offer(try frame(nil))
        try await wait(for: 10) { !links.isEmpty }
        XCTAssertEqual(links, [link])
    }

    /// A window at rest without a code must not be scanned forever.
    func testLeavesAFrameWithoutACodeAloneAfterAWhile() async throws {
        let scans = Counter()
        let detector = PasskeyQRDetector(interval: 0.01) { _ in
            _ = scans.next()
            return nil
        }
        detector.offer(try frame(nil))
        try await wait(for: 10) { scans.count == PasskeyQRDetector.maxScans }
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(scans.count, PasskeyQRDetector.maxScans)
        detector.offer(try frame(nil))
        try await wait(for: 10) { scans.count == 2 * PasskeyQRDetector.maxScans }
        XCTAssertEqual(scans.count, 2 * PasskeyQRDetector.maxScans, "a new frame starts over")
    }

    /// Counts the scans, which run on the detector's queue.
    private final class Counter: @unchecked Sendable {
        private let lock = NSLock()
        private var value = 0
        var count: Int { lock.withLock { value } }
        func next() -> Int {
            lock.withLock {
                value += 1
                return value
            }
        }
    }

    private func wait(for seconds: TimeInterval, _ condition: () -> Bool) async throws {
        let end = Date().addingTimeInterval(seconds)
        while !condition(), Date() < end { try await Task.sleep(for: .milliseconds(50)) }
    }

    private func frame(_ code: String?) throws -> CVPixelBuffer {
        var buffer: CVPixelBuffer?
        CVPixelBufferCreate(nil, 600, 600, kCVPixelFormatType_32BGRA, [kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary, &buffer)
        let frame = try XCTUnwrap(buffer)
        var image = CIImage(color: .white).cropped(to: CGRect(x: 0, y: 0, width: 600, height: 600))
        if let code {
            let filter = CIFilter.qrCodeGenerator()
            filter.message = Data(code.utf8)
            let qr = try XCTUnwrap(filter.outputImage)
            image = qr.transformed(by: .init(scaleX: 12, y: 12)).transformed(by: .init(translationX: 100, y: 100)).composited(over: image)
        }
        CIContext().render(image, to: frame)
        return frame
    }
}
