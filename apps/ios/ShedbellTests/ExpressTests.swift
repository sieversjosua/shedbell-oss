import XCTest
@testable import Shedbell

/// Which sheds are asked with a single packet, and when they aren't.
final class ExpressTests: XCTestCase {
    private var express = Express(defaults: .standard)
    private let suite = "ExpressTests"

    override func setUp() {
        UserDefaults.standard.removePersistentDomain(forName: suite)
        express = Express(defaults: UserDefaults(suiteName: suite)!)
    }

    private func answer(express header: String?) -> HTTPURLResponse {
        HTTPURLResponse(
            url: URL(string: "http://shed")!, statusCode: 200, httpVersion: nil,
            headerFields: header.map { ["shedbell-express": $0] } ?? [:])!
    }

    func testOnlyAShedThatSaysSoIsAsked() {
        XCTAssertFalse(express.isOpen(to: "shed"))
        express.heard(answer(express: "1"), from: "shed")
        XCTAssertTrue(express.isOpen(to: "shed"))
        XCTAssertFalse(express.isOpen(to: "other"))
        // The next launch still knows.
        XCTAssertTrue(Express(defaults: UserDefaults(suiteName: suite)!).isOpen(to: "shed"))
        // An older version was installed.
        express.heard(answer(express: nil), from: "shed")
        XCTAssertFalse(express.isOpen(to: "shed"))
    }

    func testABlockedNetworkIsLeftAloneForAWhile() {
        express.heard(answer(express: "1"), from: "shed")
        let now = Date.now
        // The tunnel was only waking up.
        express.wasSilent("shed", thenAnsweredIn: .seconds(4), now: now)
        XCTAssertTrue(express.isOpen(to: "shed", now: now))
        express.wasSilent("shed", thenAnsweredIn: .milliseconds(200), now: now)
        XCTAssertFalse(express.isOpen(to: "shed", now: now))
        XCTAssertTrue(express.isOpen(to: "shed", now: now + 601))
        XCTAssertTrue(express.isOpen(to: "shed", now: now - 200_000), "the clock was set back")
        // Again: for longer, until it works once or the shed has a new version.
        express.wasSilent("shed", thenAnsweredIn: .milliseconds(200), now: now)
        XCTAssertFalse(express.isOpen(to: "shed", now: now + 601))
        express.worked(with: "shed")
        XCTAssertTrue(express.isOpen(to: "shed", now: now))
        express.wasSilent("shed", thenAnsweredIn: .milliseconds(200), now: now)
        XCTAssertTrue(express.isOpen(to: "shed", now: now + 601))
        express.heard(answer(express: nil), from: "shed")
        express.heard(answer(express: "1"), from: "shed")
        XCTAssertTrue(express.isOpen(to: "shed", now: now))
    }

    func testAnswersMeanTheSameAsOverHTTP() throws {
        func read(_ json: String) throws -> ExpressAnswer { try JSONDecoder().decode(ExpressAnswer.self, from: Data(json.utf8)) }
        let open = try read(#"{"status":200,"text":""}"#)
        XCTAssertNil(open.refusal)
        XCTAssertNil(open.unansweredKey)
        let silent = try read(#"{"status":0,"text":"ab12"}"#)
        XCTAssertNil(silent.refusal)
        XCTAssertEqual(silent.unansweredKey, "ab12")
        XCTAssertEqual(try read(#"{"status":404,"text":""}"#).refusal, .notFound)
        XCTAssertEqual(try read(#"{"status":422,"text":"The shed's screen is locked."}"#).refusal,
                       .server(status: 422, message: "The shed's screen is locked."))
    }
}
