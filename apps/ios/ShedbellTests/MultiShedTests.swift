import XCTest
@testable import Shedbell

/// Several sheds at once: the merged inbox, push-tap routing, and finishing on the right shed.
@MainActor
final class MultiShedTests: XCTestCase {
    // MARK: - Inbox

    func testInboxMergesShedsNewestFirst() async {
        let mini = FakeShed("mini", name: "Mac mini", requests: [pending("r_a", at: 300), pending("r_b", at: 100), closed("r_h1", at: 50)])
        let book = FakeShed("book", name: "MacBook Pro", requests: [pending("r_c", at: 200), closed("r_h2", at: 80)])
        let inbox = InboxModel()
        await inbox.refresh(sheds: [mini, book])

        XCTAssertEqual(inbox.requests.map(\.request.id), ["r_a", "r_c", "r_b"])
        XCTAssertEqual(inbox.requests.map(\.shedName), ["Mac mini", "MacBook Pro", "Mac mini"])
        XCTAssertEqual(inbox.history.map(\.request.id), ["r_h2", "r_h1"])
        XCTAssertTrue(inbox.showsShedNames)
        XCTAssertTrue(inbox.problems.isEmpty)
        XCTAssertEqual(inbox.reachability, ["mini": .reachable, "book": .reachable])
    }

    func testAFailingShedDoesNotHideTheOthers() async {
        let mini = FakeShed("mini", name: "Mac mini", requests: [pending("r_a", at: 300)])
        let book = FakeShed("book", name: "MacBook Pro", failure: .unreachable)
        let inbox = InboxModel()
        await inbox.refresh(sheds: [mini, book])

        XCTAssertEqual(inbox.requests.map(\.request.id), ["r_a"])
        XCTAssertTrue(inbox.hasLoaded)
        XCTAssertEqual(inbox.problems.map(\.shedID), ["book"])
        // Mac mini answered, so this iPhone's Tailscale works: the line is about the MacBook.
        XCTAssertEqual(inbox.problems.first?.message, "Can't reach MacBook Pro. Check that it's awake and Shedbell is running.")
        if case .unreachable = inbox.reachability["book"] {} else { XCTFail("book is unreachable") }

        // Back online: the line goes, its requests come in.
        book.fail(with: nil)
        await inbox.refresh(sheds: [mini, book])
        XCTAssertTrue(inbox.problems.isEmpty)

        // A failing refresh keeps the shed's last requests.
        let refreshed = FakeShed("mini", name: "Mac mini", requests: [pending("r_a", at: 300)], failure: .forbidden)
        await inbox.refresh(sheds: [refreshed, book])
        XCTAssertEqual(inbox.requests.map(\.request.id), ["r_a"])
        XCTAssertEqual(inbox.problems.first?.message, "Mac mini only accepts its owner. Sign in to Tailscale with the same account.")
    }

    func testASlowShedDoesNotHoldUpPolling() async throws {
        let mini = FakeShed("mini", requests: [pending("r_a", at: 300)])
        let slow = FakeShed("slow", requests: [pending("r_s", at: 400)], delay: .seconds(30))
        let inbox = InboxModel()
        let polling = Task { await inbox.poll(sheds: [mini, slow], every: .milliseconds(50)) }
        defer { polling.cancel() }
        try await waitUntil { inbox.requests.map(\.request.id) == ["r_a"] && inbox.hasLoaded }
        XCTAssertEqual(inbox.reachability["slow"], .checking)
    }

    func testInboxFollowsChangesAndManualRefreshInterruptsWait() async throws {
        let waiting = expectation(description: "waiting for the next change")
        let interrupted = expectation(description: "manual refresh cancelled the wait")
        let shed = FakeShed("mini") { revision in
            switch revision {
            case nil: return InboxSnapshot(requests: [], revision: 1)
            case 1: return InboxSnapshot(requests: [pending("r_new", at: 1)], revision: 2)
            default:
                waiting.fulfill()
                defer { interrupted.fulfill() }
                try await Task.sleep(for: .seconds(5))
                throw ShedError.unreachable
            }
        }
        let inbox = InboxModel()
        let polling = Task { await inbox.poll(sheds: [shed]) }
        defer { polling.cancel() }
        await fulfillment(of: [waiting], timeout: 1)
        XCTAssertEqual(inbox.requests.map(\.request.id), ["r_new"])
        await inbox.refresh(sheds: [FakeShed("mini", requests: [closed("r_new", at: 2)])])
        await fulfillment(of: [interrupted], timeout: 1)
        XCTAssertTrue(inbox.requests.isEmpty)
        XCTAssertEqual(inbox.history.map(\.request.id), ["r_new"])
        XCTAssertTrue(inbox.problems.isEmpty)
    }

    /// Shedbell for Mac 0.2.0 answers without a revision and drops ⌘R and ⌘Space silently.
    func testOnlyAnOldMacLacksKeys() async {
        let current = FakeShed("mini") { _ in InboxSnapshot(requests: [], revision: 1) }
        let inbox = InboxModel()
        XCTAssertTrue(inbox.takesAnyKey(shedID: "mini"), "not heard from yet")
        await inbox.refresh(sheds: [current, FakeShed("old", requests: []), FakeShed("off") { _ in throw ShedError.unreachable }])
        XCTAssertTrue(inbox.takesAnyKey(shedID: "mini"))
        XCTAssertFalse(inbox.takesAnyKey(shedID: "old"))
        XCTAssertTrue(inbox.takesAnyKey(shedID: "off"), "unknown while unreachable")
    }

    func testRemovingAShedDropsItsRequests() async {
        let mini = FakeShed("mini", requests: [pending("r_a", at: 300)])
        let book = FakeShed("book", requests: [pending("r_c", at: 200)])
        let inbox = InboxModel()
        await inbox.refresh(sheds: [mini, book])
        inbox.use([book])
        XCTAssertEqual(inbox.requests.map(\.request.id), ["r_c"])
        XCTAssertFalse(inbox.showsShedNames, "one shed: rows don't name it")
    }

    func testSameRequestIDOnTwoShedsStaysApart() async {
        let mini = FakeShed("mini", requests: [pending("r_x", at: 300)])
        let book = FakeShed("book", requests: [pending("r_x", at: 200)])
        let inbox = InboxModel()
        await inbox.refresh(sheds: [mini, book])
        XCTAssertEqual(inbox.requests.map(\.id), [RequestKey(shed: "mini", request: "r_x"), RequestKey(shed: "book", request: "r_x")])
        inbox.hidden = [RequestKey(shed: "book", request: "r_x")]
        XCTAssertEqual(inbox.requests.map(\.shedID), ["mini"])
    }

    // MARK: - Push routing

    func testLocatorFindsTheShedThatHasTheRequest() async {
        let mini = FakeShed("mini", requests: [pending("r_a", at: 1)])
        let book = FakeShed("book", requests: [pending("r_b", at: 2)])
        guard case .found(let shed, let request) = await RequestLocator.locate("r_b", on: [mini, book]) else {
            return XCTFail("should be found")
        }
        XCTAssertEqual(shed.id, "book")
        XCTAssertEqual(request.id, "r_b")
    }

    func testLocatorDoesNotWaitForAHangingShed() async {
        let hanging = FakeShed("hanging", requests: [], delay: .seconds(60))
        let book = FakeShed("book", requests: [pending("r_b", at: 2)], delay: .milliseconds(50))
        let start = ContinuousClock.now
        guard case .found(let shed, _) = await RequestLocator.locate("r_b", on: [hanging, book], timeout: .seconds(3)) else {
            return XCTFail("should be found")
        }
        XCTAssertEqual(shed.id, "book")
        XCTAssertLessThan(ContinuousClock.now - start, .seconds(2))
    }

    func testLocatorGivesUpOnSlowShedsAfterTheTimeout() async {
        let hanging = FakeShed("hanging", requests: [pending("r_b", at: 2)], delay: .seconds(60))
        let mini = FakeShed("mini", requests: [])
        let start = ContinuousClock.now
        guard case .missing(let unanswered, _) = await RequestLocator.locate("r_b", on: [mini, hanging], timeout: .milliseconds(200)) else {
            return XCTFail("nobody answered in time")
        }
        XCTAssertEqual(unanswered.map(\.id), ["hanging"])
        XCTAssertLessThan(ContinuousClock.now - start, .seconds(2))
    }

    func testPushTapOpensTheOwningShed() async throws {
        let (model, mini, book) = makeModel(
            mini: [pending("r_a", at: 1)], book: [pending("r_b", at: 2)])
        SessionController.forgetCanvas() // or the session connects right away, and looks as well
        model.openSession(requestID: "r_b")
        XCTAssertEqual(model.activeSession?.id, "r_b")
        try await waitUntil { model.activeSession?.shed != nil }
        XCTAssertEqual(model.activeSession?.shed?.id, book.id)
        XCTAssertEqual(model.activeSession?.request?.id, "r_b", "the title is there right away")
        XCTAssertEqual(mini.lookups + book.lookups, 2, "both asked at once")
    }

    func testPushTapForAKnownRequestSkipsTheLookup() async throws {
        let (model, mini, book) = makeModel(mini: [pending("r_a", at: 1)], book: [pending("r_b", at: 2)])
        await model.inbox.refresh(sheds: model.sheds)
        model.openSession(requestID: "r_b")
        XCTAssertEqual(model.activeSession?.shed?.id, book.id, "no waiting")
        XCTAssertEqual(mini.lookups + book.lookups, 0)
    }

    func testPushTapForAnUnknownRequestSaysSo() async throws {
        let (model, _, _) = makeModel(mini: [pending("r_a", at: 1)], book: [])
        model.openSession(requestID: "r_gone")
        try await waitUntil {
            if case .missing = model.activeSession?.target { return true }
            return false
        }
        guard case .missing(let title, _, let canRetry) = model.activeSession?.target else { return }
        XCTAssertEqual(title, "Request not found")
        XCTAssertFalse(canRetry, "every shed answered")
    }

    func testPushTapWhileAShedIsDownOffersARetry() async throws {
        let (model, _, book) = makeModel(mini: [], book: [pending("r_b", at: 2)])
        book.fail(with: .unreachable)
        model.openSession(requestID: "r_b")
        try await waitUntil {
            if case .missing = model.activeSession?.target { return true }
            return false
        }
        guard case .missing(_, let message, let canRetry) = model.activeSession?.target else { return }
        XCTAssertTrue(canRetry)
        XCTAssertTrue(message.contains("MacBook Pro didn't answer"), message)

        book.fail(with: nil)
        model.retryLocating()
        try await waitUntil { model.activeSession?.shed != nil }
        XCTAssertEqual(model.activeSession?.shed?.id, book.id)
    }

    func testWithOneShedThePushOpensDirectly() {
        let mini = FakeShed("mini.ts.net")
        let model = AppModel(store: ShedStore(inMemory: [PairedShed(host: "mini.ts.net")]), client: { _ in mini })
        model.openSession(requestID: "r_a")
        XCTAssertEqual(model.activeSession?.shed?.id, "mini.ts.net", "as before: no lookup round trip")
        XCTAssertEqual(mini.lookups, 0)
    }

    // MARK: - Finishing

    func testDoneGoesToTheOwningShed() async throws {
        let (model, mini, book) = makeModel(mini: [pending("r_a", at: 1)], book: [pending("r_b", at: 2)])
        await model.inbox.refresh(sheds: model.sheds)
        model.finishLater(PendingFinish(shed: book, requestID: "r_b", reason: "B", outcome: .resolve(note: nil)))
        XCTAssertEqual(model.inbox.requests.map(\.request.id), ["r_a"], "hidden during the undo window")
        model.commitFinish()
        try await waitUntil { book.resolved == ["r_b"] }
        XCTAssertEqual(mini.resolved, [])
    }

    // MARK: - Helpers

    // MARK: - Remote sessions

    func testConnectOpensARemoteSessionOnThatShed() async throws {
        let (model, mini, book) = makeModel(mini: [], book: [])
        model.connect(to: book)
        XCTAssertEqual(model.connecting, "book.ts.net")
        model.connect(to: mini)
        try await waitUntil { model.activeSession != nil }
        XCTAssertEqual(model.activeSession?.shed?.id, "book.ts.net")
        XCTAssertEqual(model.activeSession?.request?.isRemote, true)
        XCTAssertNil(model.connecting)
        XCTAssertEqual(book.remoteStarts, 1)
        XCTAssertEqual(mini.remoteStarts, 0, "a second tap while connecting does nothing")
    }

    func testConnectFailureShowsWhy() async throws {
        let (model, mini, _) = makeModel(mini: [], book: [])
        mini.fail(with: .remoteUnsupported)
        model.connect(to: mini)
        try await waitUntil { model.connecting == nil }
        XCTAssertNil(model.activeSession)
        XCTAssertEqual(model.connectError, ShedError.remoteUnsupported.localizedDescription)
    }

    func testDisconnectClosesTheRemoteRequest() async throws {
        let (model, mini, _) = makeModel(mini: [], book: [])
        model.connect(to: mini)
        try await waitUntil { model.activeSession != nil }
        let id = try XCTUnwrap(model.activeSession?.id)
        model.endRemote(on: mini, requestID: id)
        XCTAssertNil(model.activeSession)
        try await waitUntil { mini.resolved == [id] }
    }

    private func makeModel(mini: [HelpRequest], book: [HelpRequest]) -> (AppModel, FakeShed, FakeShed) {
        let miniShed = FakeShed("mini.ts.net", name: "Mac mini", requests: mini)
        let bookShed = FakeShed("book.ts.net", name: "MacBook Pro", requests: book)
        let store = ShedStore(inMemory: [
            PairedShed(host: "mini.ts.net", name: "Mac mini"), PairedShed(host: "book.ts.net", name: "MacBook Pro"),
        ])
        let model = AppModel(store: store, client: { $0.host == "mini.ts.net" ? miniShed : bookShed })
        if model.demo != nil { model.leaveDemo() }
        return (model, miniShed, bookShed)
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
