import XCTest
@testable import Shedbell

/// A session on a shed whose screen is locked opens by itself once someone unlocks it.
@MainActor
final class LockedShedTests: XCTestCase {
    private let refusal = ShedError.server(status: 422, message: "The shed's screen is locked.")

    private func lockedShed() -> FakeShed {
        let shed = FakeShed("a", requests: [pending("r_1", at: 1, screenLocked: true)])
        shed.stream([.connected])
        shed.refuse(with: refusal)
        return shed
    }

    private func unlock(_ shed: FakeShed) {
        shed.refuse(with: nil)
        shed.set([pending("r_1", at: 1)])
    }

    /// The pauses between questions take 10 ms.
    private func start(on shed: FakeShed) -> SessionController {
        let session = SessionController(route: SessionRoute(id: "r_1", shed: shed), shed: shed)
        session.watch.sleep = { _ in try await Task.sleep(for: .milliseconds(10)) }
        session.start()
        return session
    }

    func testOpensOnceUnlocked() async throws {
        let shed = lockedShed()
        let session = start(on: shed)
        defer { session.stop() }
        try await waitUntil { session.waitsForUnlock }
        let asked = shed.lookups
        try await waitUntil { shed.lookups > asked + 5 }
        XCTAssertEqual(session.phase, .shedNeedsAttention("The shed's screen is locked."))
        XCTAssertEqual(shed.opens, 1, "only asks, until it's unlocked")

        unlock(shed)
        try await waitUntil { session.phase == .live }
        XCTAssertEqual(shed.opens, 2)
        XCTAssertFalse(session.waitsForUnlock)
        let after = shed.lookups
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertLessThanOrEqual(shed.lookups, after + 1, "and then no more questions")
    }

    /// The iPhone may lock itself only while it waits for the unlock.
    func testThePhoneMayLockItselfWhileWaiting() async throws {
        let shed = lockedShed()
        let session = start(on: shed)
        XCTAssertEqual(session.phase, .connecting)
        XCTAssertTrue(session.keepsPhoneAwake)
        try await waitUntil { session.waitsForUnlock }
        XCTAssertFalse(session.keepsPhoneAwake)
        unlock(shed)
        try await waitUntil { session.phase == .live }
        XCTAssertTrue(session.keepsPhoneAwake)
        session.stop()
        XCTAssertFalse(session.keepsPhoneAwake)
    }

    /// The network drops meanwhile: silence isn't an unlocked screen.
    func testKeepsAskingThroughAnOutage() async throws {
        let shed = lockedShed()
        let session = start(on: shed)
        defer { session.stop() }
        try await waitUntil { session.waitsForUnlock }
        shed.fail(with: .unreachable)
        let asked = shed.lookups
        try await waitUntil { shed.lookups > asked + 5 }
        XCTAssertTrue(session.waitsForUnlock)
        XCTAssertEqual(shed.opens, 1)
        shed.fail(with: nil)
        unlock(shed)
        try await waitUntil { session.phase == .live }
    }

    func testARequestClosedMeanwhileIsNotOpened() async throws {
        let ends: [(HelpRequest, String)] = [
            (closed("r_1", at: 100), "This request was already marked as done."),
            (closed("r_1", at: 100, status: .cancelled), "The agent no longer needs help with this."),
        ]
        for (request, message) in ends {
            let shed = lockedShed()
            let session = start(on: shed)
            try await waitUntil { session.waitsForUnlock }
            shed.refuse(with: nil)
            shed.set([request])
            try await waitUntil { session.phase == .ended(message) }
            try await expectSilence(of: shed, "closed")
            XCTAssertEqual(shed.opens, 1)
            session.stop()
        }
    }

    func testLeavingStopsAsking() async throws {
        for leave in ["background", "close", "gone"] {
            let shed = lockedShed()
            var session: SessionController? = start(on: shed)
            try await waitUntil { session?.waitsForUnlock == true }
            switch leave {
            case "background": session?.scenePhaseChanged(.background)
            case "close": session?.stop()
            default: session = nil
            }
            try await expectSilence(of: shed, leave)
            // Unlocked while away: nothing opens behind the human's back.
            unlock(shed)
            try await expectSilence(of: shed, leave)
            guard leave == "background" else { continue }
            session?.scenePhaseChanged(.active)
            try await waitUntil { session?.phase == .live }
            session?.stop()
        }
    }

    /// Permission missing, window gone: those need a hand, as before. A shed from before
    /// `screen_locked` looks the same.
    func testOtherReasonsKeepTryAgain() async throws {
        for message in ["Shedbell on the Mac isn't allowed to record the screen yet.", "The shed's screen is locked."] {
            let shed = FakeShed("a", requests: [pending("r_1", at: 1)])
            shed.stream([.connected])
            shed.refuse(with: .server(status: 422, message: message))
            let session = start(on: shed)
            defer { session.stop() }
            try await waitUntil { session.phase == .shedNeedsAttention(message) }
            try await expectSilence(of: shed, message)
            XCTAssertFalse(session.waitsForUnlock)
            XCTAssertEqual(shed.opens, 1)

            shed.refuse(with: nil)
            session.connect()
            try await waitUntil { session.phase == .live }
        }
    }

    private func expectSilence(of shed: FakeShed, _ why: String) async throws {
        try await Task.sleep(for: .milliseconds(100))
        let (lookups, opens) = (shed.lookups, shed.opens)
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(shed.lookups, lookups, why)
        XCTAssertEqual(shed.opens, opens, why)
    }

    private func waitUntil(timeout: TimeInterval = 5, _ condition: @MainActor () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition() {
            guard Date() < deadline else { return XCTFail("timed out") }
            try await Task.sleep(for: .milliseconds(5))
        }
    }
}
