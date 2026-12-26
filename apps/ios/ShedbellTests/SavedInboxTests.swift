import os
import XCTest
@testable import Shedbell

/// The requests kept for the next start: on screen before a shed answers, never mistaken for its
/// answer, and gone as soon as they are closed, unpaired or a day old.
@MainActor
final class SavedInboxTests: XCTestCase {
    private let url = FileManager.default.temporaryDirectory.appending(path: "inbox-\(UUID().uuidString).json")
    private let host = "mini.ts.net"

    override func tearDown() async throws {
        for file in [url, notes] { try? FileManager.default.removeItem(at: file) }
    }

    // MARK: - Starting

    func testTheNextStartShowsWhatWasWaiting() async throws {
        await lastRun([pending("r_a", at: 1)])
        let inbox = InboxModel(saved: SavedInbox(url: url))
        inbox.use([FakeShed(host, name: "Mac mini")])
        XCTAssertEqual(inbox.requests.map(\.request.id), ["r_a"], "before any answer")
        XCTAssertEqual(inbox.requests.map(\.isConfirmed), [false])
        XCTAssertFalse(inbox.hasLoaded)
        XCTAssertEqual(inbox.reachability, [host: .checking])
        XCTAssertNil(inbox.shedID(for: "r_a"), "a tapped notification asks the sheds, as before")

        await inbox.refresh(sheds: [FakeShed(host, requests: [pending("r_a", at: 1)])])
        XCTAssertEqual(inbox.requests.map(\.isConfirmed), [true])
        XCTAssertEqual(inbox.shedID(for: "r_a"), host)
    }

    func testWithoutAnyShedItStaysUnconfirmedAndSaysWhy() async {
        await lastRun([pending("r_a", at: 1)])
        let inbox = InboxModel(saved: SavedInbox(url: url))
        await inbox.refresh(sheds: [FakeShed(host, name: "Mac mini", failure: .forbidden)])
        XCTAssertEqual(inbox.requests.map(\.isConfirmed), [false])
        XCTAssertEqual(inbox.problems.map(\.shedID), [host])
        XCTAssertEqual(onDisk, ["r_a"], "still there for the next start")
    }

    func testOneShedAnsweringConfirmsOnlyItsOwn() async {
        await lastRun([pending("r_a", at: 1)])
        await lastRun([pending("r_b", at: 2)], on: "book.ts.net")
        let inbox = InboxModel(saved: SavedInbox(url: url))
        await inbox.refresh(sheds: [
            FakeShed(host, requests: [pending("r_a", at: 1)]), FakeShed("book.ts.net", failure: .forbidden),
        ])
        XCTAssertEqual(inbox.requests.map(\.request.id), ["r_b", "r_a"])
        XCTAssertEqual(inbox.requests.map(\.isConfirmed), [false, true])
    }

    func testNothingWaitingIsNotSaved() async {
        await lastRun([pending("r_a", at: 1)])
        await lastRun([closed("r_a", at: 2)])
        XCTAssertFalse(fileExists)
        let inbox = InboxModel(saved: SavedInbox(url: url))
        inbox.use([FakeShed(host)])
        XCTAssertFalse(inbox.hasLoaded, "no \"Nothing needs you\" until a shed says so")
        XCTAssertTrue(inbox.history.isEmpty, "what was closed is not kept, and clears no notification")
    }

    // MARK: - On disk

    func testOnlyWhatACardShowsIsSaved() async throws {
        let request = HelpRequest(
            id: "r_a", status: .pending, reason: "Sign in", app: "Safari", title: "Example", agent: "Codex",
            createdAt: Date(timeIntervalSince1970: 1), updatedAt: Date(timeIntervalSince1970: 2), note: "secret note",
            ask: "secret question", answer: "secret answer")
        await lastRun([
            request, HelpRequest(id: "r_remote", kind: .remote, status: .pending, reason: "Remote session"),
            closed("r_closed", at: 3), pending("r_op1", at: 4), pending("r_su1", at: 5),
        ])
        let text = try String(contentsOf: url, encoding: .utf8)
        for hidden in ["secret", "r_remote", "r_closed", "r_op1", "r_su1"] { XCTAssertFalse(text.contains(hidden), hidden) }
        XCTAssertEqual(try url.resourceValues(forKeys: [.isExcludedFromBackupKey]).isExcludedFromBackup, true)

        let card = try XCTUnwrap(SavedInbox(url: url).requests(on: host)?.requests.first)
        XCTAssertEqual(card, HelpRequest(
            id: "r_a", status: .pending, reason: "Sign in", app: "Safari", title: "Example", agent: "Codex",
            createdAt: Date(timeIntervalSince1970: 1), ask: ""))
    }

    func testADayLaterItIsGone() async {
        await lastRun([pending("r_a", at: 1)])
        var now = Date.now.addingTimeInterval(SavedInbox.maxAge - 60)
        let inbox = InboxModel(saved: SavedInbox(url: url, now: { now }))
        let shed = FakeShed(host, failure: .forbidden)
        await inbox.refresh(sheds: [shed])
        XCTAssertEqual(inbox.requests.count, 1)
        // The day ends while the app is open and the shed still away.
        now += 120
        await inbox.refresh(sheds: [shed])
        XCTAssertTrue(inbox.requests.isEmpty)
        XCTAssertFalse(fileExists)

        await lastRun([pending("r_a", at: 1)])
        XCTAssertNil(SavedInbox(url: url, now: { now }).requests(on: host), "or before the app starts")
        XCTAssertFalse(fileExists)
    }

    func testAnUnreadableFileIsNoSavedInbox() async throws {
        await lastRun([pending("r_a", at: 1)])
        let other = try String(contentsOf: url, encoding: .utf8).replacingOccurrences(of: "\"format\":1", with: "\"format\":2")
        XCTAssertTrue(other.contains("\"format\":2"))
        for text in [other, "{\"format\":1,\"sheds\":{\"\(host)\":[]}}", "", "not json"] {
            try Data(text.utf8).write(to: url)
            XCTAssertNil(SavedInbox(url: url).requests(on: host), text)
            XCTAssertFalse(fileExists, text)
        }
    }

    // MARK: - Locked phone

    func testStartedOnALockedPhoneItKeepsTheFile() async {
        await lastRun([pending("r_a", at: 1), pending("r_b", at: 2)])
        // A silent push starts the app in the background.
        isPhoneLocked = true
        let inbox = InboxModel(saved: SavedInbox(url: url, disk: disk))
        inbox.use([FakeShed(host)])
        XCTAssertTrue(inbox.requests.isEmpty)
        XCTAssertTrue(fileExists)
        inbox.takeBack(["r_a"])
        XCTAssertTrue(fileExists)

        // The same app is opened, or iOS ended it and it starts again.
        isPhoneLocked = false
        inbox.use([FakeShed(host)])
        XCTAssertEqual(inbox.requests.map(\.request.id), ["r_b"])
        XCTAssertEqual(inbox.requests.map(\.isConfirmed), [false])
        XCTAssertEqual(onDisk, ["r_b"])
        XCTAssertFalse(FileManager.default.fileExists(atPath: notes.path))
    }

    func testClosedWhileTheAppSleepsOnALockedPhone() async {
        let shed = FakeShed(host, requests: [pending("r_a", at: 1), pending("r_b", at: 2)])
        let inbox = InboxModel(saved: SavedInbox(url: url, disk: disk))
        await inbox.refresh(sheds: [shed])
        isPhoneLocked = true
        inbox.takeBack(["r_a"])
        isPhoneLocked = false
        XCTAssertEqual(onDisk, ["r_b"], "after iOS ended the app")

        isPhoneLocked = true
        inbox.takeBack(["r_b"])
        XCTAssertFalse(fileExists, "nothing left to keep")
    }

    func testWhatCouldNotBeSavedIsSavedLater() async {
        let inbox = InboxModel(saved: SavedInbox(url: url, disk: disk))
        let shed = FakeShed(host, requests: [pending("r_a", at: 1)])
        isPhoneLocked = true
        await inbox.refresh(sheds: [shed])
        XCTAssertFalse(fileExists)
        isPhoneLocked = false
        await inbox.refresh(sheds: [shed])
        XCTAssertEqual(onDisk, ["r_a"])
    }

    // MARK: - Closed meanwhile

    func testASavedRequestClosedMeanwhileEndsCleanly() async throws {
        await lastRun([pending("r_a", at: 1)])
        let shed = FakeShed(host, requests: [closed("r_a", at: 2)])
        let model = makeModel { _ in shed }
        let card = try XCTUnwrap(model.inbox.requests.first, "there from the first frame")
        model.openSession(card)
        let route = try XCTUnwrap(model.activeSession)
        XCTAssertNil(route.request, "nothing from disk gets into a session")
        let session = model.session(for: route, shed: shed)
        session.start()
        try await waitUntil { session.phase == .ended("This request was already marked as done.") }

        model.closeSession(handled: session.key)
        XCTAssertTrue(model.inbox.requests.isEmpty)
        XCTAssertFalse(fileExists)
    }

    func testAPushThatTakesARequestBackClearsIt() async {
        await lastRun([pending("r_a", at: 1), pending("r_b", at: 2)])
        let inbox = InboxModel(saved: SavedInbox(url: url))
        inbox.use([FakeShed(host)])
        inbox.takeBack(["r_a", "r_older"])
        XCTAssertEqual(inbox.requests.map(\.request.id), ["r_b"])
        XCTAssertEqual(onDisk, ["r_b"])

        // The app is still in memory, and its shed had answered.
        await inbox.refresh(sheds: [FakeShed(host, requests: [pending("r_b", at: 2)])])
        inbox.takeBack(["r_b"])
        XCTAssertTrue(inbox.requests.isEmpty)
        XCTAssertFalse(fileExists)
    }

    func testDoneIsNotSavedAgain() async throws {
        let isAway = OSAllocatedUnfairLock(initialState: false)
        let shed = FakeShed(host) { _ in
            if isAway.withLock({ $0 }) { throw ShedError.forbidden }
            return InboxSnapshot(requests: [pending("r_a", at: 1)])
        }
        let model = makeModel { _ in shed }
        await model.inbox.refresh(sheds: model.sheds)
        XCTAssertEqual(onDisk, ["r_a"])
        model.finishLater(PendingFinish(shed: shed, requestID: "r_a", reason: "A", outcome: .resolve(note: nil)))
        XCTAssertFalse(fileExists)
        model.undoFinish()
        XCTAssertEqual(onDisk, ["r_a"])

        // The shed hears it, but the phone goes into the pocket before the inbox is asked again.
        isAway.withLock { $0 = true }
        model.finishLater(PendingFinish(shed: shed, requestID: "r_a", reason: "A", outcome: .resolve(note: nil)))
        model.commitFinish()
        try await waitUntil { shed.resolved == ["r_a"] && !model.inbox.problems.isEmpty }
        XCTAssertTrue(model.inbox.requests.isEmpty)
        XCTAssertFalse(fileExists)
    }

    // MARK: - Other sheds

    func testUnpairingDeletesIt() async throws {
        await lastRun([pending("r_a", at: 1)])
        let slow = FakeShed(host, requests: [pending("r_a", at: 1)], delay: .milliseconds(200))
        let model = makeModel { _ in slow }
        let refresh = Task { await model.inbox.refresh(sheds: model.sheds) }
        try await Task.sleep(for: .milliseconds(50))
        model.unpair(host: host)
        XCTAssertTrue(model.inbox.requests.isEmpty)
        XCTAssertFalse(fileExists)
        await refresh.value
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertFalse(fileExists, "an answer that was still under way changes nothing")
    }

    func testAShedThatIsNotPairedIsNotShown() async {
        await lastRun([pending("r_a", at: 1)], on: "old.ts.net")
        let model = makeModel { FakeShed($0.host) }
        XCTAssertTrue(model.inbox.requests.isEmpty)
        model.pair(host: "book.ts.net", link: nil)
        XCTAssertFalse(fileExists)
    }

    func testTheDemoNeitherShowsNorSavesAnything() async {
        await lastRun([pending("r_a", at: 1)])
        let saved = SavedInbox(url: url)
        let inbox = InboxModel(saved: saved)
        inbox.use([FakeShed(host)])
        let demo = DemoShed()
        await inbox.refresh(sheds: [demo])
        XCTAssertFalse(inbox.requests.isEmpty)
        XCTAssertTrue(inbox.requests.allSatisfy { $0.shedID == demo.id && $0.isConfirmed })
        XCTAssertEqual(onDisk, ["r_a"])
        XCTAssertNil(SavedInbox(url: url).requests(on: demo.id))
        // Closed while the demo runs.
        inbox.takeBack(["r_a"])
        XCTAssertFalse(fileExists)
    }

    // MARK: - Helpers

    /// An earlier run of the app, in which the shed answered this.
    private func lastRun(_ requests: [HelpRequest], on host: String? = nil) async {
        let inbox = InboxModel(saved: SavedInbox(url: url))
        await inbox.refresh(sheds: [FakeShed(host ?? self.host, requests: requests)])
    }

    private func makeModel(client: @escaping (PairedShed) -> any ShedService) -> AppModel {
        let model = AppModel(
            store: ShedStore(inMemory: [PairedShed(host: host, name: "Mac mini")]), client: client,
            savedInbox: SavedInbox(url: url))
        if model.demo != nil { model.leaveDemo() }
        return model
    }

    private var isPhoneLocked = false
    private var notes: URL { url.appendingPathExtension("closed") }

    /// As with complete file protection: while locked, neither read nor written, but it can be deleted.
    private var disk: SavedInbox.Disk {
        var disk = SavedInbox.Disk()
        let (read, write) = (disk.read, disk.write)
        disk.read = { url in
            let data = try read(url)
            if self.isPhoneLocked { throw CocoaError(.fileReadNoPermission) }
            return data
        }
        disk.write = { data, url in
            if self.isPhoneLocked { throw CocoaError(.fileWriteNoPermission) }
            try write(data, url)
        }
        return disk
    }

    private var fileExists: Bool { FileManager.default.fileExists(atPath: url.path) }

    private var onDisk: [String] { SavedInbox(url: url).requests(on: host)?.requests.map(\.id) ?? [] }

    private func waitUntil(timeout: TimeInterval = 5, _ condition: @MainActor () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition() {
            guard Date() < deadline else { return XCTFail("timed out") }
            try await Task.sleep(for: .milliseconds(20))
        }
    }
}
