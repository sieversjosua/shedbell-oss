import XCTest
@testable import Shedbell

/// The demo shed and the demo request flow through the real session controller and app model.
final class DemoShedTests: XCTestCase {
    /// A clock tests can move forward.
    private final class Clock: @unchecked Sendable {
        private let lock = NSLock()
        private var date = Date(timeIntervalSince1970: 1_760_000_000)
        var now: Date { lock.withLock { date } }
        func advance(_ seconds: TimeInterval) { lock.withLock { date += seconds } }
    }

    func testSecondRequestRingsInLater() async throws {
        let clock = Clock()
        let shed = DemoShed(now: { clock.now })
        var requests = try await shed.inbox(after: nil).requests
        XCTAssertEqual(requests.map(\.id), [DemoShed.signInID, DemoShed.historyID])
        do {
            _ = try await shed.request(id: DemoShed.codeID)
            XCTFail("not there yet")
        } catch ShedError.notFound {}

        clock.advance(DemoShed.arrivalDelay)
        requests = try await shed.inbox(after: nil).requests
        XCTAssertEqual(requests.map(\.id), [DemoShed.codeID, DemoShed.signInID, DemoShed.historyID])
        let code = try await shed.request(id: DemoShed.codeID)
        XCTAssertNotNil(code.ask, "the code request asks for an answer")
        XCTAssertEqual(code.status, .pending)
    }

    func testResolveClosesTheRequestOnce() async throws {
        let clock = Clock()
        let shed = DemoShed(now: { clock.now })
        clock.advance(60)
        try await shed.resolve(requestID: DemoShed.codeID, note: nil, answer: DemoShed.oneTimeCode)
        let resolved = try await shed.request(id: DemoShed.codeID)
        XCTAssertEqual(resolved.status, .resolved)
        XCTAssertEqual(resolved.answer, DemoShed.oneTimeCode)
        XCTAssertEqual(resolved.updatedAt, clock.now)

        do {
            try await shed.decline(requestID: DemoShed.codeID, note: nil)
            XCTFail("already closed")
        } catch ShedError.server(409, _) {}
        do {
            try await shed.resolve(requestID: "r_nope", note: nil, answer: nil)
            XCTFail("unknown")
        } catch ShedError.notFound {}
    }

    func testClipboardAndWindowStateBelongToTheRequest() async throws {
        let shed = DemoShed()
        let none = try await shed.clipboard(requestID: DemoShed.signInID)
        XCTAssertNil(none)
        shed.copy("K7QM-4TXD", for: DemoShed.codeID)
        let copied = try await shed.clipboard(requestID: DemoShed.codeID)
        XCTAssertEqual(copied, "K7QM-4TXD")

        var page = shed.page(for: DemoShed.signInID)
        XCTAssertEqual(page.scenario, .signIn)
        XCTAssertEqual(shed.page(for: DemoShed.codeID).scenario, .deviceCode(code: DemoShed.oneTimeCode))
        _ = page.handle(.key(.tab))
        shed.store(page, for: DemoShed.signInID)
        XCTAssertEqual(shed.page(for: DemoShed.signInID).focus, .emailField, "a reconnect finds the window as left")
    }

    func testOnlyTheOneWindow() async throws {
        let shed = DemoShed()
        let windows = try await shed.windows(requestID: DemoShed.signInID)
        XCTAssertEqual(windows.count, 1)
        try await shed.setTarget(requestID: DemoShed.signInID, windowID: windows[0].id)
        do {
            try await shed.setTarget(requestID: DemoShed.signInID, windowID: nil)
            XCTFail("the whole screen isn't simulated")
        } catch is DemoShed.Limitation {}
    }

    /// The full request: connect, a frame, click Allow and Copy on the page, use the copied text, Done.
    @MainActor
    func testSessionControllerRunsTheCodeRequest() async throws {
        let clock = Clock()
        let shed = DemoShed(now: { clock.now })
        clock.advance(DemoShed.arrivalDelay)
        let session = SessionController(route: SessionRoute(id: DemoShed.codeID, shed: shed), shed: shed)
        session.start()
        XCTAssertEqual(session.phase, .connecting)
        try await waitUntil { session.phase == .live && session.request?.ask != nil }

        let playout = try XCTUnwrap(session.playout)
        try await waitUntil { playout.peekFrame() }
        session.didShowFirstFrame()

        var page = shed.page(for: DemoShed.codeID)
        let allow = try XCTUnwrap(page.point(of: .allow))
        session.send(.pointer(.down, allow))
        session.send(.pointer(.up, allow))
        page = shed.page(for: DemoShed.codeID)
        XCTAssertEqual(page.step, .code)

        let copy = try XCTUnwrap(page.point(of: .copyCode))
        session.send(.pointer(.move, copy))
        session.send(.pointer(.down, copy))
        session.send(.pointer(.up, copy))
        try await waitUntil { session.copiedTextLength == DemoShed.oneTimeCode.count }

        let copied = try await session.copiedText()
        XCTAssertEqual(copied, DemoShed.oneTimeCode)
        XCTAssertNil(session.copiedTextLength, "the chip goes away once used")

        session.resolve(answer: copied ?? "")
        XCTAssertTrue(session.isFinished)
        XCTAssertEqual(session.outcome, .resolve(note: nil, answer: DemoShed.oneTimeCode))
        XCTAssertEqual(session.phase, .closed)
        // The controller only decides; the app model tells the shed after the undo window.
        let request = try await shed.request(id: DemoShed.codeID)
        XCTAssertEqual(request.status, .pending)
    }

    @MainActor
    func testClosedRequestEndsTheSession() async throws {
        let shed = DemoShed()
        try await shed.resolve(requestID: DemoShed.signInID, note: nil, answer: nil)
        let session = SessionController(route: SessionRoute(id: DemoShed.signInID, shed: shed), shed: shed)
        session.start()
        try await waitUntil {
            if case .ended = session.phase { return true }
            return false
        }
    }

    /// Done goes through the undo window, Undo brings the request back, and the commit reaches the
    /// demo shed, which then lists it in the history.
    @MainActor
    func testAppModelDoneUndoAndHistory() async throws {
        let model = AppModel()
        model.enterDemo()
        defer { model.leaveDemo() }
        let shed = try XCTUnwrap(model.demo)
        XCTAssertEqual(model.sheds.map(\.id), ["demo"])
        await model.inbox.refresh(sheds: [shed])
        XCTAssertEqual(model.inbox.requests.map(\.request.id), [DemoShed.signInID])

        let finish = PendingFinish(
            shed: shed, requestID: DemoShed.signInID, reason: "Sign in", outcome: .resolve(note: nil))
        model.finishLater(finish)
        XCTAssertEqual(model.pendingFinish, finish)
        XCTAssertTrue(model.inbox.requests.isEmpty, "hidden during the undo window")
        model.undoFinish()
        XCTAssertNil(model.pendingFinish)
        XCTAssertEqual(model.inbox.requests.map(\.request.id), [DemoShed.signInID])

        model.finishLater(finish)
        model.commitFinish()
        try await waitUntil { model.inbox.history.first?.request.id == DemoShed.signInID }
        XCTAssertEqual(model.inbox.history.first?.request.status, .resolved)
        XCTAssertTrue(model.inbox.requests.isEmpty)
        XCTAssertNil(model.finishError)
    }

    @MainActor
    func testLeavingTheDemoFallsBackToThePairedSheds() {
        let store = ShedStore(inMemory: [PairedShed(host: "mini.example.ts.net"), PairedShed(host: "100.64.0.7")])
        let model = AppModel(store: store)
        model.enterDemo()
        XCTAssertNotNil(model.demo)
        XCTAssertEqual(model.sheds.map(\.id), ["demo"], "the demo replaces the real sheds")
        model.leaveDemo()
        XCTAssertNil(model.demo)
        XCTAssertEqual(model.sheds.map(\.id), ["mini.example.ts.net", "100.64.0.7"])
    }

    @MainActor
    private func waitUntil(timeout: TimeInterval = 5, _ condition: @MainActor () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition() {
            guard Date() < deadline else {
                XCTFail("timed out")
                return
            }
            try await Task.sleep(for: .milliseconds(20))
        }
    }
}

private extension PlayoutBuffer {
    /// Whether a frame is waiting (takes it).
    func peekFrame() -> Bool {
        take(dueBy: .greatestFiniteMagnitude) != nil
    }
}
