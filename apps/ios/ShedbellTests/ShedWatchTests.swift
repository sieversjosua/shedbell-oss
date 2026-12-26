import Combine
import XCTest
@testable import Shedbell

/// How long a shed may stay silent, what counts as an answer, and how often it is asked.
@MainActor
final class ShedWatchTests: XCTestCase {
    /// A network that wakes up with the app, a lost question or tunnel handshake: nobody hears about it.
    func testAShedBackWithinSecondsIsNoNews() async throws {
        for timeout in [Duration.zero, ShedWatch.timeout] {
            for back in [Duration.milliseconds(200), .seconds(3), .milliseconds(4500)] {
                let time = SkippedTime()
                let shed = AwayShed(time, until: back, timeout: timeout)
                let answer = await time.watch.answer(about: "r_1", from: shed) { _ in XCTFail("back after \(back)") }
                XCTAssertEqual(answer?.request?.id, "r_1")
                XCTAssertEqual(answer?.wasSilent, timeout == .zero || back >= ShedWatch.overlap)
            }
        }
    }

    /// WireGuard repeats a lost handshake after 5 s; packets sent before that wait in vain.
    func testALostTunnelHandshakeIsNoNews() async {
        let time = SkippedTime()
        let shed = AwayShed(time, until: .milliseconds(5400), timeout: ShedWatch.timeout)
        let answer = await time.watch.answer(about: "r_1", from: shed) { _ in XCTFail() }
        XCTAssertEqual(answer?.request?.id, "r_1")
    }

    func testAShedThatStaysAwayIsReportedWithinSeconds() async {
        // Refused at once, or packets that vanish and time out.
        for timeout in [Duration.zero, ShedWatch.timeout] {
            let time = SkippedTime()
            let shed = AwayShed(time, until: .seconds(20), timeout: timeout)
            var reports: [Duration] = []
            let answer = await time.watch.answer(about: "r_1", from: shed) { error in
                XCTAssertEqual(error, .unreachable)
                reports.append(time.elapsed)
            }
            XCTAssertGreaterThanOrEqual(reports.first ?? .zero, ShedWatch.patience)
            XCTAssertLessThan(reports.first ?? .seconds(99), ShedWatch.patience + .seconds(3))
            XCTAssertEqual(answer?.request?.id, "r_1", "asks until the shed is back")
        }
    }

    /// Late answers count: the shed is there.
    func testASlowNetworkIsNotAShedThatIsAway() async {
        for takes in [Duration.seconds(1), .seconds(3), .milliseconds(4500)] {
            let time = SkippedTime()
            let shed = AwayShed(time, until: .zero, takes: takes)
            let answer = await time.watch.answer(about: "r_1", from: shed) { _ in XCTFail("answers after \(takes)") }
            XCTAssertEqual(answer?.request?.id, "r_1")
            XCTAssertLessThanOrEqual(shed.asked.count, 3)
        }
    }

    func testAnErrorIsAnAnswer() async {
        for error in [ShedError.forbidden, .notFound, .server(status: 401, message: "unknown"), .server(status: 503, message: nil), .badResponse] {
            let time = SkippedTime()
            let answer = await time.watch.answer(about: "r_1", from: FakeShed("a", failure: error)) { _ in XCTFail("\(error)") }
            XCTAssertNotNil(answer)
            XCTAssertNil(answer?.request)
        }
    }

    /// The sudo and 1Password screens: opened from a push while the network wakes up, or the shed is away.
    func testAScreenLoadsByItselfOnceTheShedIsBack() async throws {
        for (back, news) in [(Duration.zero, false), (.milliseconds(200), false), (.seconds(3), false), (.seconds(30), true)] {
            let time = SkippedTime()
            let shed = AwayShed(time, until: back)
            var reports = 0
            let request = try await time.watch.load("r_1", from: shed) {
                XCTAssertEqual($0, .unreachable)
                reports += 1
            } _: {
                try await shed.request(id: "r_1")
            }
            XCTAssertEqual(request.id, "r_1")
            XCTAssertEqual(reports > 0, news, "back after \(back)")
            XCTAssertLessThanOrEqual(time.elapsed, back + .seconds(4))
        }
    }

    /// The network drops again between the shed's answer and the loading.
    func testAScreenWaitsAgainWhenTheConnectionDropsAgain() async throws {
        for (drops, news) in [(2, false), (20, true)] {
            let time = SkippedTime()
            let shed = AwayShed(time, until: .zero)
            var loads = 0, reports = 0
            let request = try await time.watch.load("r_1", from: shed) { _ in reports += 1 } _: {
                loads += 1
                if loads <= drops { throw ShedError.unreachable }
                return try await shed.request(id: "r_1")
            }
            XCTAssertEqual(request.id, "r_1")
            XCTAssertEqual(loads, drops + 1)
            XCTAssertEqual(reports > 0, news, "\(drops) drops")
            XCTAssertGreaterThanOrEqual(time.elapsed, ShedWatch.interval * (drops - 1), "not in a tight loop")
        }
    }

    func testAScreenThatIsGoneStopsAsking() async throws {
        let shed = FakeShed("a", failure: .unreachable)
        let time = SkippedTime(second: .milliseconds(5))
        let loading = Task {
            try await time.watch.load("r_1", from: shed) { _ in } _: { try await shed.request(id: "r_1") }
        }
        try await waitUntil { shed.lookups > 3 }
        loading.cancel()
        let result = await loading.result
        XCTAssertThrowsError(try result.get()) { XCTAssertTrue($0 is CancellationError) }
        let asked = shed.lookups
        try await Task.sleep(for: .milliseconds(100)) // 20 s for the watch
        XCTAssertLessThanOrEqual(shed.lookups, asked + 1, "one may have been on its way")
    }

    func testAScreenShowsTheShedsErrorAtOnce() async {
        for error in [ShedError.notFound, .server(status: 410, message: nil), .forbidden] {
            let time = SkippedTime()
            let shed = FakeShed("a", failure: error)
            do {
                _ = try await time.watch.load("r_1", from: shed) { _ in XCTFail("\(error)") } _: { try await shed.request(id: "r_1") }
                XCTFail("loaded")
            } catch {
                XCTAssertEqual(shed.lookups, 1)
            }
        }
    }

    func testAsksLessOftenAfterAMinute() async {
        for timeout in [Duration.zero, ShedWatch.timeout] {
            let time = SkippedTime(second: .milliseconds(4))
            let shed = AwayShed(time, until: .seconds(600), timeout: timeout)
            _ = await time.watch.answer(about: "r_1", from: shed) { _ in }
            let firstMinute = shed.asked.filter { $0 < .seconds(60) }.count
            XCTAssertGreaterThan(firstMinute, 12)
            XCTAssertLessThanOrEqual(firstMinute, 60)
            XCTAssertLessThanOrEqual(shed.asked.filter { $0 > .seconds(70) && $0 < .seconds(590) }.count, 52)
            XCTAssertLessThanOrEqual(shed.mostOpen, 3, "two, and one just ending")
        }
    }

    /// The network changed, or the human is back: asks at once, and often again.
    func testAChanceAsksAtOnce() async throws {
        let time = SkippedTime(second: .milliseconds(8))
        let (chances, chance) = AsyncStream<Void>.makeStream()
        let shed = AwayShed(time, until: .seconds(330), timeout: .zero)
        time.at(.seconds(300)) { chance.yield() }
        var watch = time.watch
        watch.chances = { chances }
        _ = await watch.answer(about: "r_1", from: shed) { _ in }
        let after = shed.asked.filter { $0 >= .seconds(300) }
        XCTAssertLessThanOrEqual(try XCTUnwrap(after.first), .seconds(305))
        XCTAssertGreaterThan(after.count, 10, "every second again")
    }

    /// A network that comes and goes must not turn into a flood of questions.
    func testManyChancesAskOnceASecond() async throws {
        let time = SkippedTime()
        let shed = AwayShed(time, until: .seconds(30), timeout: ShedWatch.timeout)
        var watch = time.watch
        let (chances, chance) = AsyncStream<Void>.makeStream()
        for second in 1..<30 { time.at(.seconds(second)) { for _ in 0..<20 { chance.yield() } } }
        watch.chances = { chances }
        _ = await watch.answer(about: "r_1", from: shed) { _ in }
        XCTAssertLessThanOrEqual(shed.asked.count, 31)
        XCTAssertLessThanOrEqual(shed.mostOpen, 3, "two, and one just ending")
    }

    func testCancellingLeavesNothingRunning() async throws {
        let time = SkippedTime(second: .milliseconds(4))
        let (chances, chance) = AsyncStream<Void>.makeStream()
        let ended = expectation(description: "stops listening for network changes")
        chance.onTermination = { _ in ended.fulfill() }
        let shed = AwayShed(time, until: .seconds(100_000), timeout: ShedWatch.timeout)
        var watch = time.watch
        watch.chances = { chances }
        let watching = Task { [watch] in await watch.answer(about: "r_1", from: shed) { _ in } }
        while shed.asked.count < 5 { try await Task.sleep(for: .milliseconds(5)) }
        watching.cancel()
        let answer = await watching.value
        XCTAssertNil(answer)
        await fulfillment(of: [ended], timeout: 5)
        try await Task.sleep(for: .milliseconds(100))
        let (asked, elapsed) = (shed.asked.count, time.elapsed)
        XCTAssertEqual(shed.open, 0)
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(shed.asked.count, asked)
        XCTAssertEqual(time.elapsed, elapsed)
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

    func testLeavingStopsAsking() async throws {
        // The app goes to the background, the screen closes, or the session is simply gone.
        for leave in ["background", "close", "gone"] {
            let shed = FakeShed("a", requests: [pending("r_1", at: 1)], failure: .unreachable)
            var session: SessionController? = makeSession(on: shed)
            session?.start()
            try await waitUntil { session?.unreachable != nil }
            switch leave {
            case "background": session?.scenePhaseChanged(.background)
            case "close": session?.stop()
            default: session = nil
            }
            XCTAssertNil(session?.unreachable)
            try await Task.sleep(for: .milliseconds(100))
            let (lookups, opens) = (shed.lookups, shed.opens)
            try await Task.sleep(for: .milliseconds(500))
            XCTAssertEqual(shed.lookups, lookups, leave)
            XCTAssertEqual(shed.opens, opens, leave)
            session?.stop()
        }
    }

    /// An attempt that failed was still finding out why when the human left.
    func testLeavingWhileFindingOutWhyDoesNotStartOver() async throws {
        let shed = FakeShed("a", requests: [pending("r_1", at: 1)], failure: .unreachable)
        let session = makeSession(on: shed)
        var asked = 0
        session.explain = { _, _ in
            asked += 1
            try? await Task.sleep(for: .milliseconds(1))
            await withCheckedContinuation { done in DispatchQueue.main.asyncAfter(deadline: .now() + 0.2) { done.resume() } }
            return "why"
        }
        session.start()
        try await waitUntil { asked > 0 }
        session.stop()
        try await Task.sleep(for: .milliseconds(800))
        XCTAssertEqual(session.phase, .closed)
        XCTAssertEqual(shed.opens, 1)
    }

    /// What any version of the daemon may answer about a request once it is back, and where that leads.
    func testEveryAnswerEndsInItsScreen() async throws {
        let answers: [(HelpRequest?, String)] = [
            (closed("r_1", at: 100), "This request was already marked as done."),
            (closed("r_1", at: 100, status: .declined), "This request was already declined."),
            (closed("r_1", at: 100, status: .cancelled), "The agent no longer needs help with this."),
            (closed("r_1", at: 100, status: .cancelled, expired: true), "This request has expired. The agent asks again if it still needs you."),
            // Closed so long ago that the shed forgot it.
            (nil, "This request no longer exists."),
        ]
        for (request, message) in answers {
            for wasAway in [false, true] {
                let shed = FakeShed("a", requests: request.map { [$0] } ?? [], failure: wasAway ? .unreachable : nil)
                let session = makeSession(on: shed)
                if !wasAway, request == nil { shed.fail(with: .notFound) }
                session.start()
                if wasAway {
                    try await waitUntil { session.unreachable != nil }
                    shed.fail(with: request == nil ? .notFound : nil)
                }
                try await waitUntil { session.phase == .ended(message) }
                XCTAssertNil(session.unreachable)
                session.stop()
            }
        }
    }

    /// 403 (another account), 401 (a phone it doesn't know): it is there, so no "Can't reach". The
    /// attempts go on, and end in Reconnect with the shed's words, as ever.
    func testARefusalIsNotAbsence() async throws {
        for error in [ShedError.forbidden, .server(status: 401, message: "unknown device")] {
            let shed = FakeShed("a", failure: .unreachable)
            let session = makeSession(on: shed)
            session.start()
            try await waitUntil { session.unreachable != nil }
            reasons = []
            let opens = shed.opens
            shed.fail(with: error)
            try await waitUntil { session.unreachable == nil && shed.opens > opens }
            try await Task.sleep(for: .milliseconds(600))
            XCTAssertEqual(session.phase, .connecting)
            XCTAssertNil(session.unreachable)
            XCTAssertLessThanOrEqual(shed.opens, opens + 3, "with the usual pauses")
            session.stop()
        }
    }
}

private extension XCTestCase {
    @MainActor func waitUntil(timeout: TimeInterval = 5, _ condition: @MainActor () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition() {
            guard Date() < deadline else { return XCTFail("timed out") }
            try await Task.sleep(for: .milliseconds(10))
        }
    }
}

/// Time that only passes in the watch's waits.
private final class SkippedTime: @unchecked Sendable {
    private let lock = NSLock()
    private let start = ContinuousClock.now
    private let second: Duration
    private var passed: Duration = .zero
    private var plans: [(Duration, @Sendable () -> Void)] = []

    /// `second`: how long one really takes. Enough for its answers to arrive first, where that matters.
    init(second: Duration = .milliseconds(50)) { self.second = second }

    var elapsed: Duration { lock.withLock { passed } }

    /// Runs `plan` once that much time has passed.
    func at(_ moment: Duration, _ plan: @escaping @Sendable () -> Void) {
        lock.withLock { plans.append((moment, plan)) }
    }

    private func skip(_ duration: Duration) {
        let due = lock.withLock {
            passed += duration
            defer { plans.removeAll { $0.0 <= passed } }
            return plans.filter { $0.0 <= passed }
        }
        due.forEach { $0.1() }
    }

    /// Without chances of its own: the real network's changes would count here too.
    var watch: ShedWatch {
        ShedWatch(now: { self.start + self.elapsed }, sleep: {
            try await Task.sleep(for: self.second * ($0 / .seconds(1)))
            self.skip($0)
        }, chances: { AsyncStream { $0.finish() } })
    }
}

/// A shed that can't be reached until some time has passed, or answers slowly.
private final class AwayShed: ShedService, @unchecked Sendable {
    let id = "away"
    let displayName = "away"
    private let time: SkippedTime
    private let back: Duration
    private let timeout: Duration
    private let takes: Duration
    private let shed = FakeShed("away", requests: [pending("r_1", at: 1)])
    private let lock = NSLock()
    private var _asked: [Duration] = []
    private var _open = 0
    private var _mostOpen = 0

    /// When each question came.
    var asked: [Duration] { lock.withLock { _asked } }
    var open: Int { lock.withLock { _open } }
    var mostOpen: Int { lock.withLock { _mostOpen } }

    /// `timeout`: how long a question to nobody stays open; zero: refused. `takes`: until an answer is here.
    init(_ time: SkippedTime, until back: Duration, timeout: Duration = .zero, takes: Duration = .zero) {
        self.time = time
        self.back = back
        self.timeout = timeout
        self.takes = takes
    }

    func request(id: String) async throws -> HelpRequest {
        let asked = time.elapsed
        lock.withLock {
            _asked.append(asked)
            _open += 1
            _mostOpen = max(_mostOpen, _open)
        }
        defer { lock.withLock { _open -= 1 } }
        while time.elapsed < back {
            guard time.elapsed < asked + timeout else { throw ShedError.unreachable }
            try await Task.sleep(for: .milliseconds(1))
        }
        while time.elapsed < asked + takes { try await Task.sleep(for: .milliseconds(1)) }
        return try await shed.request(id: id)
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
