import XCTest
@testable import Shedbell

/// Copying on the shed copies to this iPhone, but only when the human did it.
@MainActor
final class CopyToPhoneTests: XCTestCase {
    private let shed = FakeShed("a", name: "studio", requests: [pending("r_1", at: 1)])
    private var timing = SessionController.Timing()
    private lazy var session = SessionController(route: SessionRoute(id: "r_1", shed: shed), shed: shed, timing: timing)

    private func goLive() async throws {
        UIPasteboard.general.string = "from the phone"
        shed.stream([.connected])
        session.start()
        try await waitUntil { self.session.phase == .live }
    }

    override func tearDown() async throws {
        session.stop()
    }

    func testCopyKeyBringsTheTextHere() async throws {
        timing.copyNotice = .milliseconds(300)
        try await goLive()
        session.send(.key(.copy))
        shed.copy("ABCD-1234")
        try await waitUntil { self.session.copyNotice != nil }
        XCTAssertEqual(session.copyNotice?.text, "Copied to this iPhone")
        XCTAssertEqual(UIPasteboard.general.string, "ABCD-1234")
        XCTAssertEqual(session.copiedTextLength, 9, "an agent that asked for text can still get it")
        try await waitUntil { self.session.copyNotice == nil }
    }

    func testClickOnACopyButtonBringsTheTextHere() async throws {
        try await goLive()
        session.send(.pointer(.down, .zero))
        session.send(.pointer(.up, .zero))
        shed.copy("https://example.com")
        try await waitUntil { self.session.copyNotice?.succeeded == true }
        XCTAssertEqual(UIPasteboard.general.string, "https://example.com")
    }

    func testAnAgentsCopyStaysOnTheShed() async throws {
        try await goLive()
        session.send(.key(.enter))
        shed.copy("agent's text")
        try await waitUntil { self.session.copiedTextLength == 12 }
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertNil(session.copyNotice)
        XCTAssertEqual(UIPasteboard.general.string, "from the phone")
    }

    func testCopyKeyWithoutASelectionSaysSo() async throws {
        timing.copyCheck = .milliseconds(50)
        try await goLive()
        session.send(.key(.copy))
        try await waitUntil { self.session.copyNotice != nil }
        XCTAssertEqual(session.copyNotice?.succeeded, false)
        XCTAssertEqual(UIPasteboard.general.string, "from the phone")
    }

    func testTooLongAndUnreachableKeepWhatThisPhoneHas() async throws {
        try await goLive()
        session.send(.keyCombo("c", mods: ["cmd"]))
        shed.emit(.clipboardTooLong)
        try await waitUntil { self.session.copyNotice?.text == "Too long to copy to this iPhone." }

        shed.fail(with: .unreachable)
        session.send(.key(.copy))
        shed.copy("lost")
        try await waitUntil { self.session.copyNotice?.text == "Copied on studio, but not to this iPhone." }
        XCTAssertEqual(UIPasteboard.general.string, "from the phone")
    }

    func testLeavingTellsTheShedButABreakDoesNot() async throws {
        try await goLive()
        session.scenePhaseChanged(.background)
        XCTAssertEqual(shed.sent, [], "back in a moment, e.g. from Messages")
        session.scenePhaseChanged(.active)
        try await waitUntil { self.session.phase == .live }
        session.stop()
        XCTAssertEqual(shed.sent, [#"{"t":"bye"}"#])
    }

    private func waitUntil(timeout: TimeInterval = 5, _ condition: @MainActor () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition() {
            guard Date() < deadline else { return XCTFail("timed out") }
            try await Task.sleep(for: .milliseconds(20))
        }
    }
}
