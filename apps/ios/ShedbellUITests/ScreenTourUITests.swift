import XCTest

/// Screenshots of every main screen, for design review. Skipped unless `TEST_RUNNER_SCREEN_TOUR=<dir>`
/// is set for `xcodebuild test`; `TEST_RUNNER_SCREEN_TOUR_SUFFIX` (e.g. `dark`) goes at the end of
/// each file name. The simulator's appearance decides light or dark (`simctl ui <id> appearance`).
final class ScreenTourUITests: XCTestCase {
    private let app = XCUIApplication()
    private var directory: String?
    private var suffix = ""

    override func setUpWithError() throws {
        continueAfterFailure = true
        let env = ProcessInfo.processInfo.environment
        guard let dir = env["SCREEN_TOUR"], !dir.isEmpty else { throw XCTSkip("Set TEST_RUNNER_SCREEN_TOUR to run the tour") }
        directory = dir
        if let s = env["SCREEN_TOUR_SUFFIX"], !s.isEmpty { suffix = "-\(s)" }
        XCUIDevice.shared.orientation = .portrait
    }

    override func tearDown() {
        XCUIDevice.shared.orientation = .portrait
        app.terminate()
        super.tearDown()
    }

    // MARK: - Setup

    func test01Setup() {
        launch(["-shedAddress", ""])
        XCTAssertTrue(app.buttons["Try the Demo"].waitForExistence(timeout: 10))
        shot("01-setup")
    }

    func test02SetupManual() {
        launch(["-shedAddress", ""])
        let manual = app.buttons["Enter Address Manually"]
        XCTAssertTrue(manual.waitForExistence(timeout: 10))
        manual.tap()
        pause(1.2)
        shot("02-setup-manual")
    }

    func test03Scanner() {
        launch(["-shedAddress", "", "-openScanner", "YES", "-mockCamera", "YES"])
        pause(2.5)
        shot("03-scanner")
    }

    // MARK: - Inbox

    func test04InboxFull() {
        launch(["-mockSheds", "YES"])
        pause(3)
        shot("04-inbox-full")
    }

    func test05InboxOneOffline() {
        launch(["-mockSheds", "YES", "-mockShedOffline", "YES"])
        pause(4)
        shot("05-inbox-one-offline")
    }

    func test06InboxEmpty() {
        launch(["-mockSheds", "YES", "-mockShedsQuiet", "YES"])
        pause(3)
        shot("06-inbox-empty")
    }

    func test07InboxUnreachable() {
        launch(["-shedAddress", "127.0.0.1"])
        pause(6)
        shot("07-inbox-unreachable")
    }

    func test08InboxDemo() {
        launch(["-demoMode", "YES"])
        pause(7)
        shot("08-inbox-demo")
    }

    func test09InboxLargeText() {
        launch(["-mockSheds", "YES", "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityM"])
        pause(3)
        shot("09-inbox-large-text")
    }

    // MARK: - Settings and pairing

    func test10Settings() {
        launch(["-mockSheds", "YES", "-mockShedOffline", "YES", "-openSettings", "YES"])
        pause(4)
        shot("10-settings")
    }

    func test11SettingsDemo() {
        launch(["-demoMode", "YES", "-openSettings", "YES"])
        pause(2)
        shot("11-settings-demo")
    }

    func test12PairingSheet() throws {
        launch(["-mockSheds", "YES"])
        pause(2)
        app.open(try XCTUnwrap(URL(string: "shedbell://pair?v=99")))
        pause(2.5)
        shot("12-pairing-sheet")
    }

    // MARK: - Session

    func test13SessionAnswer() {
        launch(["-mockSession", "YES", "-openRequest", "r_mock", "-shedAddress", "127.0.0.1"])
        pause(3)
        shot("13-session-answer")
    }

    func test14SessionDemo() {
        openDemoSession("Quarry sign-in")
        pause(2)
        shot("14-session-demo")
    }

    func test15SessionKeyboard() {
        openDemoSession("Quarry sign-in")
        pause(1.5)
        app.buttons["Show keyboard"].tap()
        pause(1.5)
        shot("15-session-keyboard")
    }

    func test16SessionWindows() {
        openDemoSession("Quarry sign-in")
        pause(1.5)
        app.buttons["Show another window"].tap()
        pause(1.5)
        shot("16-session-windows")
    }

    func test17SessionMissing() {
        launch(["-mockSheds", "YES", "-openRequest", "r_gone"])
        pause(5)
        shot("17-session-missing")
    }

    func test18RemoteOffline() {
        launch(["-mockSheds", "YES"])
        let connect = app.buttons["Connect to Mac mini"]
        XCTAssertTrue(connect.waitForExistence(timeout: 8))
        pause(1)
        connect.tap()
        pause(4)
        shot("18-remote-offline")
    }

    func test19DoneScreen() {
        openDemoSession("Quarry sign-in")
        let done = app.buttons["Done"]
        XCTAssertTrue(done.waitForExistence(timeout: 5))
        pause(1)
        done.tap()
        pause(1.2)
        shot("19-done")
    }

    func test20SessionLandscape() {
        openDemoSession("Quarry sign-in")
        pause(1.5)
        XCUIDevice.shared.orientation = .landscapeLeft
        pause(2.5)
        shot("20-session-landscape")
    }

    func test21SessionDemoCode() {
        launch(["-demoMode", "YES"])
        let row = row("Nimbus CLI login")
        XCTAssertTrue(row.waitForExistence(timeout: 12))
        pause(0.5)
        row.tap()
        pause(2.5)
        shot("21-session-code")
    }

    func test22SessionMenu() {
        openDemoSession("Quarry sign-in")
        pause(1.5)
        app.buttons["More"].tap()
        XCTAssertTrue(app.buttons["Reload Page"].waitForExistence(timeout: 3))
        pause(1)
        shot("22-session-menu")
        app.buttons["Reload Page"].tap()
    }

    func test23InboxRecent() {
        launch(["-mockSheds", "YES"])
        pause(2.5)
        app.swipeUp(velocity: .fast)
        pause(1)
        shot("23-inbox-recent")
    }

    // MARK: - Helpers

    private func launch(_ arguments: [String]) {
        var args = arguments
        if !args.contains("-demoMode") { args += ["-demoMode", "NO"] }
        app.launchArguments = args
        app.launch()
    }

    private func openDemoSession(_ text: String) {
        launch(["-demoMode", "YES"])
        let row = row(text)
        XCTAssertTrue(row.waitForExistence(timeout: 8))
        pause(0.5)
        row.tap()
        XCTAssertTrue(app.otherElements["sessionCanvas"].waitForExistence(timeout: 5))
    }

    private func row(_ text: String) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
    }

    private func pause(_ seconds: TimeInterval) {
        Thread.sleep(forTimeInterval: seconds)
    }

    private func shot(_ name: String) {
        guard let directory else { return }
        let png = XCUIScreen.main.screenshot().pngRepresentation
        try? png.write(to: URL(fileURLWithPath: directory).appendingPathComponent("\(name)\(suffix).png"))
    }
}
