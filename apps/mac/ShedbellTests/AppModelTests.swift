import Combine
import XCTest
@testable import Shedbell

/// Polls run against canned answers; the real daemon is never asked.
@MainActor
final class AppModelTests: XCTestCase {
    private let model: AppModel = {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [CannedDaemon.self]
        return AppModel(api: LocalAPI(session: URLSession(configuration: config)))
    }()

    override func setUp() async throws {
        CannedDaemon.answers = ["/v1/status": Self.status(pending: 0), "/v1/pairing": #"{"url": "shedbell://pair"}"#]
    }

    func testAPollThatFindsNothingNewPublishesNothing() async {
        await model.poll()
        XCTAssertTrue(model.isReady)

        let changes = await changesDuringPolls(3)
        XCTAssertEqual(changes, 0)
    }

    func testASilentDaemonIsPublishedOnce() async {
        await model.poll()
        CannedDaemon.answers = [:]
        await model.poll()
        XCTAssertFalse(model.daemonReachable)

        let changes = await changesDuringPolls(3)
        XCTAssertEqual(changes, 0)

        CannedDaemon.answers = ["/v1/status": Self.status(pending: 0)]
        await model.poll()
        XCTAssertTrue(model.daemonReachable)
    }

    func testALostTailscaleIsPublished() async {
        await model.poll()
        CannedDaemon.answers["/v1/status"] = Self.status(pending: 0, tailscale: #"{"ok": false, "error": "not logged in"}"#)
        await model.poll()
        XCTAssertFalse(model.tailscale.isReady)
        XCTAssertFalse(model.isReady)
        XCTAssertNil(model.pairing)
    }

    func testRequestAgesAdvanceWhileARequestWaits() async throws {
        await model.poll()
        let idle = model.now
        await model.poll()
        XCTAssertEqual(model.now, idle)

        // The clock stood still until now; the first poll that finds the request must catch up.
        let created = UInt64(Date().addingTimeInterval(-300).timeIntervalSince1970 * 1000)
        CannedDaemon.answers["/v1/status"] = Self.status(pending: 1)
        CannedDaemon.answers["/v1/requests"] = #"[{"id": "r_1", "status": "pending", "reason": "Sign in", "created_at": \#(created), "updated_at": \#(created)}]"#
        await model.poll()
        XCTAssertGreaterThan(model.now, idle)
        XCTAssertEqual(model.age(of: try XCTUnwrap(model.pending.first)), "5 min")

        let first = model.now
        await model.poll()
        XCTAssertGreaterThan(model.now, first)
    }

    func testOnlyAnOpenWindowCountsAsOpen() {
        let windows = Windows()
        XCTAssertFalse(windows.isAnyOpen)
        let setup = offScreen(windows.window(.setup))
        let pairing = offScreen(windows.window(.pairing))
        XCTAssertFalse(windows.isAnyOpen, "created, not shown yet")

        setup.orderBack(nil)
        pairing.orderBack(nil)
        XCTAssertTrue(windows.isAnyOpen)
        setup.performClose(nil)
        XCTAssertTrue(windows.isAnyOpen, "the pairing window is still open")
        pairing.close()
        XCTAssertFalse(windows.isAnyOpen)

        XCTAssertIdentical(windows.window(.setup), setup)
        setup.orderBack(nil)
        XCTAssertTrue(windows.isAnyOpen, "reopened")
        setup.close()
        XCTAssertFalse(windows.isAnyOpen)
    }

    private func offScreen(_ window: NSWindow) -> NSWindow {
        window.alphaValue = 0
        window.setFrameOrigin(NSPoint(x: -5000, y: -5000))
        return window
    }

    private func changesDuringPolls(_ count: Int) async -> Int {
        var changes = 0
        let watch = model.objectWillChange.sink { changes += 1 }
        for _ in 0..<count { await model.poll() }
        watch.cancel()
        return changes
    }

    private static func status(
        pending: Int, tailscale: String = #"{"ok": true, "ip": "100.64.0.1", "host": "mac.tail.ts.net", "owner": "me@github"}"#
    ) -> String {
        #"{"version": "0", "tailscale": \#(tailscale), "permissions": {"screen_recording": true, "accessibility": true}, "push": {"mode": "relay", "devices": 1}, "pending": \#(pending), "session_active": false}"#
    }
}

/// Answers each path with a canned body, and like a daemon that is down if there is none.
private final class CannedDaemon: URLProtocol {
    nonisolated(unsafe) static var answers: [String: String] = [:]

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard let url = request.url, let body = Self.answers[url.path],
              let response = HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil) else {
            client?.urlProtocol(self, didFailWithError: URLError(.cannotConnectToHost))
            return
        }
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }
}
