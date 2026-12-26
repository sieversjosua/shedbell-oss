import UIKit
import XCTest
@testable import Shedbell

/// Done / Can't fix has to reach the shed even when the phone goes into the pocket right away.
@MainActor
final class FinishDeliveryTests: XCTestCase {
    /// Stands in for UIKit's background tasks.
    @MainActor
    private final class Background {
        private(set) var begun: [Int] = []
        private(set) var ended: [Int] = []
        private(set) var expire: (() -> Void)?

        var system: BackgroundTime.System {
            BackgroundTime.System(
                begin: { expired in
                    self.expire = expired
                    self.begun.append(self.begun.count + 1)
                    return UIBackgroundTaskIdentifier(rawValue: self.begun.count)
                },
                end: { self.ended.append($0.rawValue) })
        }
    }

    private let background = Background()
    private let key = RequestKey(shed: "a", request: "r_1")

    private func makeModel(_ shed: FakeShed, retryAfter: Duration = .milliseconds(10)) -> AppModel {
        let model = AppModel(
            store: ShedStore(inMemory: [PairedShed(host: "a")]), client: { _ in shed },
            finishRetryAfter: retryAfter, background: background.system)
        if model.demo != nil { model.leaveDemo() }
        return model
    }

    private func finish(on shed: FakeShed, _ outcome: PendingFinish.Outcome = .resolve(note: nil)) -> PendingFinish {
        PendingFinish(shed: shed, requestID: "r_1", reason: "Sign in", outcome: outcome)
    }

    /// Sent, or given up on: the row is no longer held back.
    private func waitUntilOver(_ model: AppModel) async throws {
        try await waitUntil { !model.inbox.hidden.contains(self.key) }
    }

    func testBackgroundTimeCoversTheDelivery() async throws {
        let shed = FakeShed("a", requests: [pending("r_1", at: 1)])
        let model = makeModel(shed)
        model.finishLater(finish(on: shed))
        XCTAssertEqual(background.begun, [], "the undo window needs none")
        model.commitFinish()
        XCTAssertEqual(background.begun, [1], "begun before the app can be suspended")
        XCTAssertEqual(background.ended, [])
        try await waitUntilOver(model)
        XCTAssertEqual(shed.resolved, ["r_1"])
        XCTAssertEqual(shed.finishAttempts, 1)
        XCTAssertEqual(background.ended, [1])
        model.commitFinish()
        XCTAssertEqual(background.begun, [1], "nothing left to send")
    }

    func testAShedThatComesBackHearsIt() async throws {
        for error in [ShedError.unreachable, .hostNotFound] {
            let shed = FakeShed("a", requests: [pending("r_1", at: 1)])
            shed.failFinishes(with: error)
            let model = makeModel(shed)
            model.finishLater(finish(on: shed, .decline(note: nil)))
            model.commitFinish()
            try await waitUntilOver(model)
            XCTAssertEqual(shed.declined, ["r_1"])
            XCTAssertEqual(shed.finishAttempts, 2)
            XCTAssertNil(model.finishError)
        }
        XCTAssertEqual(background.begun, [1, 2])
        XCTAssertEqual(background.ended, [1, 2])
    }

    func testTheRowStaysHiddenUntilTheRetry() async throws {
        let shed = FakeShed("a", requests: [pending("r_1", at: 1)])
        shed.failFinishes(with: .unreachable)
        let model = makeModel(shed, retryAfter: .seconds(600))
        model.finishLater(finish(on: shed))
        model.commitFinish()
        try await waitUntil { shed.finishAttempts == 1 }
        await model.inbox.refresh(sheds: model.sheds)
        XCTAssertEqual(model.inbox.requests, [])
        XCTAssertNil(model.finishError)
        XCTAssertEqual(background.ended, [], "still needed for the retry")
    }

    func testAnUnreachableShedIsTriedTwiceThenReported() async throws {
        let shed = FakeShed("a", failure: .unreachable)
        let model = makeModel(shed)
        model.finishLater(finish(on: shed))
        model.commitFinish()
        try await waitUntilOver(model)
        XCTAssertEqual(shed.finishAttempts, 2)
        XCTAssertNotNil(model.finishError)
        XCTAssertEqual(background.ended, [1])
    }

    /// The shed answered, so asking again changes nothing.
    func testARefusalIsReportedAtOnce() async throws {
        for error in [ShedError.forbidden, .notFound, .server(status: 500, message: nil), .badResponse] {
            let shed = FakeShed("a", requests: [pending("r_1", at: 1)])
            shed.failFinishes(with: error)
            // A retry would run into the timeout.
            let model = makeModel(shed, retryAfter: .seconds(600))
            model.finishLater(finish(on: shed))
            model.commitFinish()
            try await waitUntilOver(model)
            XCTAssertEqual(shed.finishAttempts, 1)
            XCTAssertTrue(model.finishError?.contains(error.localizedDescription) == true)
        }
        XCTAssertEqual(background.ended, [1, 2, 3, 4])
    }

    func testExpiredBackgroundTimeEndsOnlyOnce() async throws {
        let shed = FakeShed("a", requests: [pending("r_1", at: 1)], delay: .milliseconds(50))
        let model = makeModel(shed)
        model.finishLater(finish(on: shed))
        model.commitFinish()
        background.expire?()
        XCTAssertEqual(background.ended, [1], "iOS kills an app that keeps its task")
        try await waitUntilOver(model)
        XCTAssertEqual(shed.resolved, ["r_1"])
        XCTAssertEqual(background.ended, [1])
    }

    private func waitUntil(timeout: TimeInterval = 5, _ condition: @MainActor () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition() {
            guard Date() < deadline else { return XCTFail("timed out") }
            try await Task.sleep(for: .milliseconds(20))
        }
    }
}
