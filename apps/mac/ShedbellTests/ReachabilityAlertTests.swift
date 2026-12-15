import XCTest
@testable import Shedbell

@MainActor
final class ReachabilityAlertTests: XCTestCase {
    private var posted: [String] = []
    private var withdrawn = 0
    private lazy var alert = ReachabilityAlert(
        post: { [unowned self] title, body in posted.append("\(title): \(body)") },
        withdraw: { [unowned self] in withdrawn += 1 }
    )
    private let start = Date(timeIntervalSinceReferenceDate: 0)
    /// What the 0.2.0 daemon reported for 21 hours on 2026-11-06/07.
    private let guiMode = TailscaleState.connecting("tailscale status: expected value at line 1 column 1")
    private let ready = TailscaleState.ready(host: "mac.tail.ts.net", owner: "me@github")

    func testRingsOnceAfterTheGraceAndWithdrawsOnRecovery() {
        alert.update(tailscale: guiMode, paired: true, now: start)
        alert.update(tailscale: guiMode, paired: true, now: start.addingTimeInterval(59))
        XCTAssertEqual(posted.count, 0, "a short hiccup must not ring")

        alert.update(tailscale: guiMode, paired: true, now: start.addingTimeInterval(60))
        alert.update(tailscale: guiMode, paired: true, now: start.addingTimeInterval(3600))
        XCTAssertEqual(posted.count, 1, "once per outage, not on every poll")
        XCTAssertTrue(posted[0].hasPrefix("Your iPhone can't reach this Mac"))
        XCTAssertTrue(posted[0].contains("expected value at line 1 column 1"))

        alert.update(tailscale: ready, paired: true, now: start.addingTimeInterval(3602))
        XCTAssertEqual(withdrawn, 1)

        // A new outage starts its own grace period and rings again.
        alert.update(tailscale: .notRunning, paired: true, now: start.addingTimeInterval(4000))
        alert.update(tailscale: .notRunning, paired: true, now: start.addingTimeInterval(4030))
        XCTAssertEqual(posted.count, 1)
        alert.update(tailscale: .notRunning, paired: true, now: start.addingTimeInterval(4060))
        XCTAssertEqual(posted.count, 2)
    }

    func testRecoveryInsideTheGraceIsSilent() {
        alert.update(tailscale: guiMode, paired: true, now: start)
        alert.update(tailscale: ready, paired: true, now: start.addingTimeInterval(30))
        alert.update(tailscale: guiMode, paired: true, now: start.addingTimeInterval(40))
        alert.update(tailscale: guiMode, paired: true, now: start.addingTimeInterval(80))
        XCTAssertEqual(posted.count, 0, "the grace restarts after a recovery")
        XCTAssertEqual(withdrawn, 0)
    }

    func testSilentBeforeAPhoneIsPaired() {
        alert.update(tailscale: .notInstalled, paired: false, now: start)
        alert.update(tailscale: .notInstalled, paired: false, now: start.addingTimeInterval(600))
        XCTAssertEqual(posted.count, 0, "setup explains it; nobody expects this Mac to answer yet")
    }
}
