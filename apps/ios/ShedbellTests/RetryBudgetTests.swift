import XCTest
@testable import Shedbell

final class RetryBudgetTests: XCTestCase {
    private let start = ContinuousClock.now

    func testSpendsEveryDelayThenAsksTheHumanAndStartsOver() {
        var budget = RetryBudget()
        let delays = RetryBudget.delays.indices.map { _ in budget.nextDelay(at: start) }
        XCTAssertEqual(delays, RetryBudget.delays)
        XCTAssertNil(budget.nextDelay(at: start), "spent: the Reconnect card")
        XCTAssertEqual(budget.nextDelay(at: start), RetryBudget.delays[0], "the next drop starts over")
    }

    /// A shed that drops every stream right after it starts must not get its budget back each time.
    func testShortLivedStreamsDontRefill() {
        var budget = RetryBudget()
        var now = start
        for delay in RetryBudget.delays {
            budget.streamUp(at: now)
            now += .seconds(3)
            XCTAssertEqual(budget.nextDelay(at: now), delay)
        }
        budget.streamUp(at: now)
        XCTAssertNil(budget.nextDelay(at: now + .seconds(3)))
    }

    func testStableStreamRefills() {
        var budget = RetryBudget()
        for _ in 0..<4 { _ = budget.nextDelay(at: start) }
        budget.streamUp(at: start)
        budget.streamUp(at: start + .seconds(20)) // a later frame doesn't restart the clock
        XCTAssertEqual(budget.nextDelay(at: start + RetryBudget.stableAfter), RetryBudget.delays[0])
    }

    func testResetStartsOver() {
        var budget = RetryBudget()
        for _ in 0..<5 { _ = budget.nextDelay(at: start) }
        budget.reset()
        XCTAssertEqual(budget.nextDelay(at: start), RetryBudget.delays[0])
    }
}

/// The shed ending a session on purpose is final until the human reconnects.
@MainActor
final class SessionEndTests: XCTestCase {
    /// Every quiet retry would be over within 70 ms.
    private let quickRetries = SessionController.Timing(retryDelays: RetryBudget.delays.map { _ in .milliseconds(10) })

    func testShortCanvasKeepsItsAspectAndResizesOnlyOnReconnect() {
        let shed = FakeShed("a", requests: [pending("r_1", at: 1)])
        let session = SessionController(route: SessionRoute(id: "r_1", shed: shed), shed: shed)
        defer { session.stop() }

        session.start(viewport: CGSize(width: 466, height: 502))
        let taller = CGSize(width: 402, height: 705)
        session.start(viewport: taller)
        XCTAssertEqual(shed.viewports.map(\.size), [CGSize(width: 594, height: 640)])
        // The screen's own pixels, spread over the larger window.
        XCTAssertEqual(shed.viewports[0].density * 594, 466 * 3, accuracy: 1)
        session.connect()
        XCTAssertEqual(shed.viewports.last, Viewport(size: taller, density: 3))
    }

    /// Away in another app while choosing a login: back at the same window, in the same shape.
    func testLeavingWhileChoosingALoginKeepsTheChoiceAndTheWindow() async throws {
        let shed = FakeShed("a", requests: [pending("r_1", at: 1)])
        shed.stream([.connected, .focus(ShedFocus(field: .text, site: "login.example.com"))])
        let session = SessionController(route: SessionRoute(id: "r_1", shed: shed), shed: shed)
        defer { session.stop() }
        let canvas = CGSize(width: 402, height: 705)
        session.start(viewport: canvas)
        try await waitUntil { session.loginOffer != nil }
        session.loginFill.start()
        let choice = try XCTUnwrap(session.loginFill.picker?.id)
        session.start(viewport: CGSize(width: 402, height: 340)) // the keyboard is up
        session.scenePhaseChanged(.background)
        XCTAssertEqual(session.loginFill.picker?.id, choice)
        session.scenePhaseChanged(.active)
        try await waitUntil { shed.opens == 2 && session.loginOffer != nil }
        XCTAssertEqual(session.loginFill.picker?.id, choice)
        XCTAssertEqual(shed.viewports.map(\.size), [canvas, canvas])
        session.stop()
        XCTAssertNil(session.loginFill.picker)
    }

    /// Connecting before the screen is laid out uses the last canvas; a different one starts over.
    func testConnectsEarlyWithTheLastCanvas() {
        let shed = FakeShed("a", requests: [pending("r_1", at: 1)])
        let route = SessionRoute(id: "r_1", shed: shed)
        let canvas = CGSize(width: 402, height: 705)
        SessionController.forgetCanvas()
        let first = SessionController(route: route, shed: shed)
        first.startEarly()
        XCTAssertEqual(shed.viewports, [], "no canvas seen yet")
        first.start(viewport: canvas)
        first.stop()

        let second = SessionController(route: route, shed: shed)
        second.startEarly()
        second.start(viewport: canvas)
        XCTAssertEqual(shed.viewports.map(\.size), [canvas, canvas], "once per session")
        second.stop()

        let third = SessionController(route: route, shed: shed)
        third.startEarly()
        let taller = CGSize(width: 402, height: 760)
        third.start(viewport: taller)
        third.start(viewport: canvas) // laid out again later: no reconnect
        XCTAssertEqual(shed.viewports.map(\.size), [canvas, canvas, canvas, taller])
        third.stop()
    }

    func testReplacedSessionWaitsForTheHuman() async throws {
        let shed = FakeShed("a", requests: [pending("r_1", at: 1)])
        shed.stream([.connected, .ended(reason: "replaced")])
        let session = SessionController(route: SessionRoute(id: "r_1", shed: shed), shed: shed, timing: quickRetries)
        session.start()
        try await waitUntil { session.phase == .disconnected("Opened on another device.") }
        session.scenePhaseChanged(.active)
        // Longer than all the quiet retries.
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(session.phase, .disconnected("Opened on another device."))
        XCTAssertEqual(shed.opens, 1)

        session.connect()
        try await waitUntil { shed.opens == 2 }
        session.stop()
    }

    func testClosedSessionIsNotRetried() async throws {
        let shed = FakeShed("a", requests: [pending("r_1", at: 1)])
        shed.stream([.connected, .ended(reason: "closed")])
        let session = SessionController(route: SessionRoute(id: "r_1", shed: shed), shed: shed, timing: quickRetries)
        session.start()
        try await waitUntil { session.phase == .disconnected("The session ended.") }
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(shed.opens, 1)
        session.stop()
    }

    func testDroppedSessionRetriesQuietly() async throws {
        let shed = FakeShed("a", requests: [pending("r_1", at: 1)])
        shed.stream([.connected, .disconnected("disconnected")])
        let session = SessionController(route: SessionRoute(id: "r_1", shed: shed), shed: shed)
        session.start()
        try await waitUntil { shed.opens >= 2 }
        if case .disconnected = session.phase { XCTFail("a drop retries before asking the human") }
        session.stop()
    }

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
