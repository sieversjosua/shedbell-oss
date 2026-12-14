import XCTest

/// Drives the installed Shedbell build (bundle id com.shedbell.app) in demo capture mode for the
/// website video: inbox, a push banner (sent by the capture script once /tmp/p6-cap/ready exists),
/// tap it, the whole landscape window, a pinch into the form, two clicks in the window (Sign in,
/// Authorize), Done. Marker files in /tmp/p6-cap record when each step happened so the Mac side of
/// the hero can be synced to the video.
final class P6CaptureTests: XCTestCase {
    private let app = XCUIApplication(bundleIdentifier: "com.shedbell.app")
    private let springboard = XCUIApplication(bundleIdentifier: "com.apple.springboard")
    private let dir = "/tmp/p6-cap"
    /// Pinch factor into the sign-in column; the column (480 of 1120 pt) then fills the width.
    private let zoom: CGFloat = 2.2

    func testVideoFlow() throws {
        continueAfterFailure = false
        app.launchArguments = ["-demoMode", "YES", "-demoCapture", "YES", "-demoCaptureLandscape", "YES", "-shedAddress", ""]
        app.launch()
        // Notification permission (capture mode asks on launch).
        let allow = springboard.buttons.matching(NSPredicate(format: "label IN %@", ["Allow", "Erlauben"])).firstMatch
        if allow.waitForExistence(timeout: 6) { allow.tap() }
        let row = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Quarry sign-in")).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 10))
        pause(1.0)
        mark("ready")                                   // the script pushes the notification now
        let banner = springboard.descendants(matching: .any)
            .matching(NSPredicate(format: "label CONTAINS %@", "An agent needs you")).firstMatch
        if banner.waitForExistence(timeout: 15) {
            pause(1.6)
            mark("banner-tap")
            banner.tap()
        } else {
            mark("banner-missing")
            row.tap()
        }
        var pad = try Trackpad(app: app)
        pause(2.0)                                       // the whole window up, the coach mark visible
        mark("pinch")
        pad.pinch(zoom)                                  // into the form: a real remote desktop
        pause(1.0)
        mark("move-signin")
        pad.move(to: Target.signIn)
        pause(0.7)
        mark("click-signin")
        pad.click()
        pause(1.6)                                       // authorize page
        mark("move-authorize")
        pad.move(to: Target.authorize)
        pause(0.7)
        mark("click-authorize")
        pad.click()
        pause(1.6)                                       // "You're all set"
        mark("tap-done")
        app.buttons["Done"].tap()
        XCTAssertTrue(app.staticTexts["Marked as done"].waitForExistence(timeout: 5))
        pause(2.5)
        mark("end")
    }

    /// The second video: the push rings for the Nimbus device login (record-phone.sh sends it with
    /// REQUEST=r_demo_code), the window opens, Allow, Copy code, "Use copied text", Done. The agent
    /// gets the code as the answer.
    func testCodeFlow() throws {
        continueAfterFailure = false
        app.launchArguments = ["-demoMode", "YES", "-demoCapture", "YES", "-demoCaptureAllRequests", "YES",
                               "-demoCaptureLandscape", "YES", "-shedAddress", ""]
        app.launch()
        let allow = springboard.buttons.matching(NSPredicate(format: "label IN %@", ["Allow", "Erlauben"])).firstMatch
        if allow.waitForExistence(timeout: 6) { allow.tap() }
        let row = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Nimbus CLI login")).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 15))
        pause(1.0)
        mark("ready")
        let banner = springboard.descendants(matching: .any)
            .matching(NSPredicate(format: "label CONTAINS %@", "An agent needs you")).firstMatch
        if banner.waitForExistence(timeout: 15) {
            pause(1.6)
            mark("banner-tap")
            banner.tap()
        } else {
            mark("banner-missing")
            row.tap()
        }
        var pad = try Trackpad(app: app)
        pause(2.0)
        mark("pinch")
        pad.pinch(zoom)
        pause(1.0)
        mark("move-allow")
        pad.move(to: Target.allow)
        pause(0.7)
        mark("click-allow")
        pad.click()
        pause(1.4)                                       // the code page
        mark("move-copy")
        pad.move(to: Target.copyCode)
        pause(0.7)
        mark("click-copy")
        pad.click()
        let chip = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Use text copied'")).firstMatch
        XCTAssertTrue(chip.waitForExistence(timeout: 5))
        pause(1.4)
        mark("tap-chip")
        chip.tap()
        XCTAssertTrue(app.textFields["Answer for the agent"].waitForExistence(timeout: 3))
        pause(1.4)
        mark("tap-done")
        app.buttons["Done"].tap()
        XCTAssertTrue(app.staticTexts["Marked as done"].waitForExistence(timeout: 5))
        pause(2.5)
        mark("end")
    }

    private func pause(_ s: TimeInterval) { Thread.sleep(forTimeInterval: s) }
    private func mark(_ name: String) {
        let stamp = String(format: "%.3f", Date().timeIntervalSince1970)
        try? stamp.write(toFile: "\(dir)/\(name)", atomically: true, encoding: .utf8)
    }
}

/// Element centres on the landscape demo window (1120 × 700 pt, 40 pt chrome), normalised
/// (DemoPage.layout with DemoCapture.landscape: the 360 pt column starts at x = 380).
private enum Target {
    static let signIn = CGPoint(x: 560.0 / 1120, y: 429.0 / 700)
    static let authorize = CGPoint(x: 654.0 / 1120, y: 427.0 / 700)
    static let allow = CGPoint(x: 654.0 / 1120, y: 411.0 / 700)
    static let copyCode = CGPoint(x: 560.0 / 1120, y: 331.0 / 700)
}

private struct Trackpad {
    let app: XCUIApplication
    let canvas: XCUIElement
    let content: CGRect
    var cursor: CGPoint
    /// InputController's local zoom; the cursor moves `gain / (content × zoom)` per finger point.
    var zoom: CGFloat = 1
    /// Slow, so the pointer moves calmly and about 1:1.
    private let velocity: CGFloat = 70
    private let slop: CGFloat = 8

    init(app: XCUIApplication, cursor: CGPoint = CGPoint(x: 0.5, y: 0.5)) throws {
        self.app = app
        canvas = app.otherElements["sessionCanvas"]
        XCTAssertTrue(canvas.waitForExistence(timeout: 8))
        let frame = canvas.frame
        let aspect: CGFloat = 1120.0 / 700
        let size = frame.width / frame.height > aspect
            ? CGSize(width: frame.height * aspect, height: frame.height)
            : CGSize(width: frame.width, height: frame.width / aspect)
        content = CGRect(x: frame.midX - size.width / 2, y: frame.midY - size.height / 2, width: size.width, height: size.height)
        self.cursor = cursor
    }

    /// Pinches around the canvas centre, which is the content centre; the cursor stays put.
    mutating func pinch(_ factor: CGFloat) {
        canvas.pinch(withScale: factor, velocity: 1.6)
        zoom *= factor
        Thread.sleep(forTimeInterval: 0.3)
    }

    mutating func move(to target: CGPoint) {
        let delta = CGVector(dx: (target.x - cursor.x) * content.width * zoom, dy: (target.y - cursor.y) * content.height * zoom)
        let length = hypot(delta.dx, delta.dy)
        guard length > 0.5 else { return }
        let gain = 1 + 1.8 * min(velocity / 1200, 1)
        let distance = length / gain + slop
        let drag = CGVector(dx: delta.dx / length * distance, dy: delta.dy / length * distance)
        let frame = canvas.frame
        let start = CGPoint(x: frame.midX - drag.dx / 2, y: frame.midY - drag.dy / 2)
        let from = app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: start.x, dy: start.y))
        from.press(forDuration: 0.08, thenDragTo: from.withOffset(drag), withVelocity: XCUIGestureVelocity(velocity), thenHoldForDuration: 0.08)
        cursor = target
    }

    func click() { canvas.tap(); Thread.sleep(forTimeInterval: 0.3) }
}
