import XCTest
@testable import Shedbell

@MainActor
final class ShortcutKeyTests: XCTestCase {
    func testShiftedShortcutsGoOutAsTheirBaseKey() {
        // ⌘⇧] and ⌘⇧3 on a US layout: ⌘ alone types `]` and `3`.
        XCTAssertEqual(MacVideoView.shortcutKey(unmodified: "]", keyCode: 30), "]")
        XCTAssertEqual(MacVideoView.shortcutKey(unmodified: "3", keyCode: 20), "3")
        XCTAssertEqual(MacVideoView.shortcutKey(unmodified: "Z", keyCode: 6), "z")
        XCTAssertEqual(MacVideoView.shortcutKey(unmodified: " ", keyCode: 49), "space")
    }

    func testUnknownBaseCharactersGoByTheirUSPosition() {
        // German layout: the keys at US `[` and `]` type `ü` and `+`.
        XCTAssertEqual(MacVideoView.shortcutKey(unmodified: "ü", keyCode: 33), "[")
        XCTAssertEqual(MacVideoView.shortcutKey(unmodified: "+", keyCode: 30), "]")
        // French layout: the digit row types `&é"'…` unshifted.
        XCTAssertEqual(MacVideoView.shortcutKey(unmodified: "\"", keyCode: 20), "3")
        XCTAssertNil(MacVideoView.shortcutKey(unmodified: "ö", keyCode: 200))
        XCTAssertNil(MacVideoView.shortcutKey(unmodified: nil, keyCode: 200))
    }
}

final class ProbeBackoffTests: XCTestCase {
    private let start = Date(timeIntervalSince1970: 1_000_000)

    func testSkippedPeersComeDueAfterTheirWait() {
        var backoff = ProbeBackoff(retryAfter: 600)
        backoff.record(probed: ["phone", "shed"], answered: ["shed"], now: start)
        XCTAssertFalse(backoff.isDue("phone", now: start + 60))
        XCTAssertTrue(backoff.isDue("shed", now: start + 60))

        // Rounds that skip the phone don't restart its wait.
        for minute in 1..<10 {
            let now = start + TimeInterval(minute * 60)
            let probed = ["phone", "shed"].filter { backoff.isDue($0, now: now) }
            XCTAssertEqual(probed, ["shed"])
            backoff.record(probed: probed, answered: ["shed"], now: now)
        }
        XCTAssertTrue(backoff.isDue("phone", now: start + 600))
    }

    func testAPeerThatAnswersIsForgotten() {
        var backoff = ProbeBackoff(retryAfter: 600)
        backoff.record(probed: ["mini"], answered: [], now: start)
        backoff.record(probed: ["mini"], answered: ["mini"], now: start + 600)
        XCTAssertNil(backoff.failed["mini"])
    }
}
