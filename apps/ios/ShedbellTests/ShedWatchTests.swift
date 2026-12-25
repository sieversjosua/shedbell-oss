import Combine
import XCTest
@testable import Shedbell

/// How long a shed may stay silent, and what counts as an answer.
@MainActor
final class ShedWatchTests: XCTestCase {
    /// A network that wakes up with the app, or one lost question: nobody hears about it.
    func testAShedBackWithinThreeSecondsIsNoNews() async throws {
        for back in [Duration.milliseconds(200), .seconds(1), .seconds(3)] {
            let time = SkippedTime()
            let shed = AwayShed(time, until: back)
            let answer = await time.watch.answer(about: "r_1", from: shed) { _ in XCTFail("back after \(back)") }
            XCTAssertEqual(answer?.request?.id, "r_1")
            XCTAssertEqual(answer?.wasSilent, true)
            XCTAssertLessThanOrEqual(time.elapsed, back + ShedWatch.interval)
        }
    }

    func testAShedThatStaysAwayIsReportedWithinSeconds() async {
        // Refused at once, or packets that vanish and time out.
        for (timeout, reported) in [(Duration.zero, Duration.seconds(5)), (ShedWatch.timeout, .seconds(6))] {
            let time = SkippedTime()
            let shed = AwayShed(time, until: .seconds(20), timeout: timeout)
            var reports: [Duration] = []
            let answer = await time.watch.answer(about: "r_1", from: shed) { error in
                XCTAssertEqual(error, .unreachable)
                reports.append(time.elapsed)
            }
            XCTAssertEqual(reports.first, reported)
            XCTAssertEqual(answer?.request?.id, "r_1", "asks until the shed is back")
            XCTAssertLessThanOrEqual(time.elapsed, .seconds(20) + ShedWatch.timeout)
        }
    }

    func testAnErrorIsAnAnswer() async {
        for error in [ShedError.forbidden, .notFound, .server(status: 503, message: nil)] {
            let time = SkippedTime()
            let answer = await time.watch.answer(about: "r_1", from: FakeShed("a", failure: error)) { _ in XCTFail("\(error)") }
            XCTAssertNotNil(answer)
            XCTAssertNil(answer?.request)
            XCTAssertEqual(answer?.wasSilent, false)
        }
    }
}

/// The session's side: says why, waits without asking for sessions, and opens by itself.
@MainActor
final class UnreachableSessionTests: XCTestCase {
    private var reasons: [String] = []
    private var following: AnyCancellable?

    private func makeSession(on shed: FakeShed, _ watch: ShedWatch = SkippedTime().watch) -> SessionController {
        let session = SessionController(route: SessionRoute(id: "r_1", shed: shed), shed: shed)
        session.watch = watch
        following = session.$unreachable.sink { [weak self] in if let reason = $0 { self?.reasons.append(reason) } }
        return session
    }

    func testSaysWhyAndOpensOnceTheShedIsBack() async throws {
        let shed = FakeShed("a", name: "studio", requests: [pending("r_1", at: 1)], failure: .unreachable)
        let session = makeSession(on: shed)
        defer { session.stop() }
        session.start()
        try await waitUntil { session.unreachable != nil }
        XCTAssertEqual(session.phase, .connecting, "still trying")

        // An attempt that was under way may end; no new one starts, however long the shed is gone.
        try await Task.sleep(for: .milliseconds(400))
        let opens = shed.opens
        try await Task.sleep(for: .milliseconds(1500))
        XCTAssertEqual(shed.opens, opens)

        shed.stream([.connected])
        shed.fail(with: nil)
        try await waitUntil { session.phase == .live }
        XCTAssertEqual(shed.opens, opens + 1)
        XCTAssertNil(session.unreachable)
    }

    func testABlipIsNotShown() async throws {
        let shed = FakeShed("a", requests: [pending("r_1", at: 1)], failure: .unreachable)
        let session = makeSession(on: shed, ShedWatch())
        defer { session.stop() }
        session.start()
        try await waitUntil { shed.opens == 1 }
        shed.stream([.connected])
        shed.fail(with: nil)
        try await waitUntil { session.phase == .live }
        XCTAssertEqual(reasons, [])
    }

    /// The shed answers, but starting its session takes long: that attempt is left alone.
    func testASlowSessionIsNotShown() async throws {
        let shed = FakeShed("a", requests: [pending("r_1", at: 1)])
        shed.stream([])
        let session = makeSession(on: shed)
        defer { session.stop() }
        session.start()
        try await waitUntil { session.request != nil }
        try await Task.sleep(for: .milliseconds(500))
        shed.emit(.connected)
        try await waitUntil { session.phase == .live }
        XCTAssertEqual(shed.opens, 1)
        XCTAssertEqual(reasons, [])
    }

    /// A second session would end the first one on the shed.
    func testAShedThatIsBackKeepsTheAttemptUnderWay() async throws {
        let shed = FakeShed("a", requests: [pending("r_1", at: 1)], failure: .unreachable)
        shed.stream([])
        let session = makeSession(on: shed)
        defer { session.stop() }
        session.start()
        try await waitUntil { session.unreachable != nil }
        shed.fail(with: nil)
        try await waitUntil { session.unreachable == nil }
        XCTAssertEqual(session.phase, .connecting)
        shed.emit(.connected)
        try await waitUntil { session.phase == .live }
        XCTAssertEqual(shed.opens, 1)
    }

    func testARequestClosedMeanwhileIsNotOpened() async throws {
        let shed = FakeShed("a", requests: [closed("r_1", at: 100)], failure: .unreachable)
        let session = makeSession(on: shed)
        defer { session.stop() }
        session.start()
        try await waitUntil { session.unreachable != nil }
        try await Task.sleep(for: .milliseconds(400))
        let opens = shed.opens
        shed.fail(with: nil)
        try await waitUntil { session.phase == .ended("This request was already marked as done.") }
        XCTAssertNil(session.unreachable)
        XCTAssertEqual(shed.opens, opens)
    }

    /// The Mac falls asleep in the middle of a session.
    func testADroppedSessionSaysWhyToo() async throws {
        let shed = FakeShed("a", requests: [pending("r_1", at: 1)])
        shed.stream([.connected])
        let session = makeSession(on: shed)
        defer { session.stop() }
        session.start()
        try await waitUntil { session.phase == .live }
        shed.fail(with: .unreachable)
        shed.stream([.disconnected("disconnected")])
        shed.emit(.disconnected("disconnected"))
        try await waitUntil { session.unreachable != nil }
        XCTAssertEqual(session.phase, .connecting)
    }

    func testLeavingTheAppStopsAsking() async throws {
        let shed = FakeShed("a", requests: [pending("r_1", at: 1)], failure: .unreachable)
        let session = makeSession(on: shed)
        defer { session.stop() }
        session.start()
        try await waitUntil { session.unreachable != nil }
        session.scenePhaseChanged(.background)
        XCTAssertNil(session.unreachable)
        try await Task.sleep(for: .milliseconds(50))
        let lookups = shed.lookups
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertEqual(shed.lookups, lookups)
    }

    private func waitUntil(timeout: TimeInterval = 5, _ condition: @MainActor () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition() {
            guard Date() < deadline else { return XCTFail("timed out") }
            try await Task.sleep(for: .milliseconds(10))
        }
    }
}

/// Time that only passes in the watch's waits, and while a shed doesn't answer.
private final class SkippedTime: @unchecked Sendable {
    private let lock = NSLock()
    private let start = ContinuousClock.now
    private var passed: Duration = .zero

    var elapsed: Duration { lock.withLock { passed } }

    func skip(_ duration: Duration) {
        lock.withLock { passed += duration }
    }

    var watch: ShedWatch {
        ShedWatch(now: { self.start + self.elapsed }, sleep: {
            self.skip($0)
            try await Task.sleep(for: .milliseconds(1))
        })
    }
}

/// A shed that can't be reached until some time has passed.
private final class AwayShed: ShedService {
    let id = "away"
    let displayName = "away"
    private let time: SkippedTime
    private let back: Duration
    private let timeout: Duration
    private let shed = FakeShed("away", requests: [pending("r_1", at: 1)])

    init(_ time: SkippedTime, until back: Duration, timeout: Duration = .zero) {
        self.time = time
        self.back = back
        self.timeout = timeout
    }

    func request(id: String) async throws -> HelpRequest {
        guard time.elapsed < back else { return try await shed.request(id: id) }
        time.skip(timeout)
        throw ShedError.unreachable
    }

    func inbox(after revision: UInt64?) async throws -> InboxSnapshot { try await shed.inbox(after: revision) }
    func resolve(requestID: String, note: String?, answer: String?) async throws {}
    func decline(requestID: String, note: String?) async throws {}
    func clipboard(requestID: String) async throws -> String? { nil }
    func windows(requestID: String) async throws -> [ShedWindow] { [] }
    func setTarget(requestID: String, windowID: UInt32?) async throws {}
    func startRemote(device: String) async throws -> HelpRequest { try await shed.startRemote(device: device) }
    @MainActor func makeTransport(requestID: String, viewport: Viewport?) -> SessionTransport {
        shed.makeTransport(requestID: requestID, viewport: viewport)
    }
}
