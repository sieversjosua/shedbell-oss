import XCTest
@testable import Shedbell

/// How long the open inbox waits before it asks a shed again.
@MainActor
final class InboxPollingTests: XCTestCase {
    private var polling: Task<Void, Never>?

    override func tearDown() async throws {
        polling?.cancel()
    }

    /// Opening the app while Tailscale is still waking: the first request fails, a moment later the shed answers.
    func testAShedThatComesBackIsLoadedSoon() async {
        for (back, loaded) in [(200, 300), (1000, 1300), (5000, 7300)] {
            let time = SkippedTime()
            let shed = FakeShed("mini") { revision in
                if revision != nil { try await untilCancelled() }
                guard await time.now >= .milliseconds(back) else { throw ShedError.badResponse }
                return InboxSnapshot(requests: [pending("r_a", at: 1)], revision: 1)
            }
            let inbox = await poll(shed, time) { $0.requests.map(\.request.id) == ["r_a"] }
            XCTAssertTrue(inbox.problems.isEmpty)
            XCTAssertEqual(time.now, .milliseconds(loaded), "back after \(back) ms")
        }
    }

    func testAShedThatStaysDownIsAskedAtTheUsualPace() async {
        let time = SkippedTime(stopAfter: 6)
        let shed = FakeShed("mini", failure: .badResponse)
        await poll(shed, time) { _ in time.stopped }
        XCTAssertEqual(time.waits, [.milliseconds(300), .seconds(1), .seconds(3), .seconds(3), .seconds(3), .seconds(3)])
    }

    func testAnAnswerMakesTheNextFailureRetrySoonAgain() async {
        let time = SkippedTime(stopAfter: 5)
        let shed = FakeShed("mini") { revision in
            // Down for three requests, then one answer, then down for good.
            guard revision == nil, await time.waits.count == 3 else { throw ShedError.badResponse }
            return InboxSnapshot(requests: [], revision: 1)
        }
        await poll(shed, time) { _ in time.stopped }
        XCTAssertEqual(time.waits, [.milliseconds(300), .seconds(1), .seconds(3), .milliseconds(300), .seconds(1)])
    }

    /// It answers without a revision, which is no failure.
    func testAnOlderShedIsAskedAtTheUsualPace() async {
        let time = SkippedTime(stopAfter: 4)
        let shed = FakeShed("old") { _ in
            guard await time.waits.count > 0 else { throw ShedError.badResponse }
            return InboxSnapshot(requests: [])
        }
        await poll(shed, time) { _ in time.stopped }
        XCTAssertEqual(time.waits, [.milliseconds(300), .seconds(3), .seconds(3), .seconds(3)])
    }

    func testRetriesNeverWaitLongerThanTheInterval() async {
        let time = SkippedTime(stopAfter: 3)
        let shed = FakeShed("mini", failure: .badResponse)
        await poll(shed, time, every: .milliseconds(500)) { _ in time.stopped }
        XCTAssertEqual(time.waits, [.milliseconds(300), .milliseconds(500), .milliseconds(500)])
    }

    func testCancellingDuringARetryDelaySendsNothingMore() async {
        let time = SkippedTime(stopAfter: 1)
        let asked = Counter()
        let shed = FakeShed("mini") { _ in
            await asked.increment()
            throw ShedError.badResponse
        }
        await poll(shed, time) { _ in time.stopped }
        polling?.cancel()
        await polling?.value
        XCTAssertEqual(asked.count, 1)
    }

    /// Polls `shed` until `done`.
    @discardableResult
    private func poll(
        _ shed: FakeShed, _ time: SkippedTime, every interval: Duration? = nil,
        until done: @MainActor (InboxModel) -> Bool
    ) async -> InboxModel {
        let inbox = InboxModel(sleep: { try await time.sleep($0) })
        polling?.cancel()
        polling = Task {
            if let interval { await inbox.poll(sheds: [shed], every: interval) } else { await inbox.poll(sheds: [shed]) }
        }
        let deadline = Date().addingTimeInterval(10)
        while !done(inbox) {
            guard Date() < deadline else {
                XCTFail("timed out")
                break
            }
            try? await Task.sleep(for: .milliseconds(5))
        }
        return inbox
    }
}

/// Time that only passes in the inbox's waits, and at once. The wait numbered `stopAfter` lasts until cancelled.
@MainActor
private final class SkippedTime {
    private(set) var waits: [Duration] = []
    private let stopAfter: Int

    init(stopAfter: Int = 100) {
        self.stopAfter = stopAfter
    }

    var now: Duration { waits.reduce(.zero, +) }
    var stopped: Bool { waits.count == stopAfter }

    func sleep(_ duration: Duration) async throws {
        waits.append(duration)
        if stopped { try await untilCancelled() }
    }
}

@MainActor
private final class Counter {
    private(set) var count = 0
    func increment() { count += 1 }
}

private func untilCancelled() async throws {
    try await Task.sleep(for: .seconds(3600))
}
