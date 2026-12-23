import CoreVideo
import XCTest
@testable import Shedbell

@MainActor
final class SessionJournalTests: XCTestCase {
    func testAReportThatDoesntGetThroughComesWithTheNextSession() async throws {
        let shed = FakeShed("road-\(UUID())", requests: [pending("r_1", at: 1), pending("r_2", at: 2)])
        shed.fail(with: .unreachable)
        let first = SessionJournal(shed: shed, requestID: "r_1")
        first.step("picture", after: 310)
        first.step("picture", after: 900)
        first.lost("Connection lost.")
        first.step("connected", after: 40)
        first.answered([30, 10, 20])
        first.finish()
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(shed.reports, [])

        shed.fail(with: nil)
        SessionJournal(shed: shed, requestID: "r_2").finish()
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(shed.reports.map(\.request), ["r_1", "r_2"])
        let report = try XCTUnwrap(shed.reports.first)
        XCTAssertEqual(report.opening, ["picture": 310], "the first attempt's first picture")
        XCTAssertEqual(report.lost, ["Connection lost."])
        XCTAssertEqual([report.answers, report.answerMedian, report.answerMax], [3, 20, 30])
    }

    /// A caret that blinks after a key isn't its answer.
    func testAnswersAreTheFirstRealChangeAfterAClick() throws {
        var pixels: CVPixelBuffer?
        CVPixelBufferCreate(nil, 16, 16, kCVPixelFormatType_32BGRA, nil, &pixels)
        let pixelBuffer = try XCTUnwrap(pixels)
        let buffer = PlayoutBuffer()
        func show(at ms: Double, bytes: Int) {
            buffer.push(DecodedFrame(pixelBuffer: pixelBuffer, rtpMs: ms, receivedMs: ms, decodedMs: ms, bytes: bytes))
            _ = buffer.take(dueBy: ms + 1)
        }
        show(at: 1000, bytes: 5000)
        buffer.hurry(at: 1010)
        show(at: 1020, bytes: 200)
        show(at: 1059, bytes: 5000)
        show(at: 1070, bytes: 5000)
        XCTAssertEqual(buffer.takeAnswers(), [50])
        XCTAssertEqual(buffer.takeAnswers(), [])
        buffer.hurry(at: 2000)
        show(at: 9000, bytes: 5000) // nothing the click did
        XCTAssertEqual(buffer.takeAnswers(), [])
    }
}
