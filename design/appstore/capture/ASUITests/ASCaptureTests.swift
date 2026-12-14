import XCTest

/// App Store screenshots: drives the installed Shedbell debug build in demo capture mode
/// (no DEMO badges or hints, both requests kept) and writes full-resolution PNGs to /tmp/sb-appstore/out.
final class ASCaptureTests: XCTestCase {
    private let app = XCUIApplication(bundleIdentifier: "com.shedbell.app")
    private let springboard = XCUIApplication(bundleIdentifier: "com.apple.springboard")
    private let dir = "/tmp/sb-appstore/out"

    private func start(allRequests: Bool) {
        continueAfterFailure = false
        app.launchArguments = ["-demoMode", "YES", "-demoCapture", "YES", "-demoCaptureAllRequests", allRequests ? "YES" : "NO", "-shedAddress", ""]
        XCUIDevice.shared.press(.home)
        app.launch()
        let allow = springboard.buttons.matching(NSPredicate(format: "label IN %@", ["Allow", "Erlauben"])).firstMatch
        if allow.waitForExistence(timeout: 2) { allow.tap() }
    }

    func test1Quarry() throws {
        start(allRequests: false)

        // 1. Inbox
        let signIn = row("Quarry sign-in")
        XCTAssertTrue(signIn.waitForExistence(timeout: 10))
        pause(1.5)
        shot("01-inbox-one")

        // 2. Live window, pointer visible (a background click clears the trackpad coach mark)
        signIn.tap()
        var pad = try Trackpad(app: app)
        pause(2)
        shot("02-session-hint")
        pad.move(to: CGPoint(x: 0.5, y: 0.80))
        pad.click()
        pause(0.8)
        pad.move(to: CGPoint(x: 0.66, y: 0.555))
        pause(1.2)
        shot("02-session")

        // 3a. Typing variant: click into the password field, keyboard up
        pad.move(to: CGPoint(x: 0.62, y: 0.512))
        pad.click()
        app.buttons["Show keyboard"].tap()
        dismissKeyboardIntro()
        pause(1.5)
        shot("03-typing")
        let hide = app.buttons["Hide keyboard"]
        if hide.waitForExistence(timeout: 2) { hide.tap() }
        pause(1.0)
        pad = try Trackpad(app: app, cursor: pad.cursor)

        // 3. Interaction: hover Sign in, click, hover Authorize, zoom
        pad.move(to: Target.signIn)
        pause(1.0)
        shot("03-signin-hover")
        pad.click()
        pause(1.2)
        pad.move(to: Target.authorize)
        pause(1.0)
        shot("03-authorize-hover")
        pad.canvas.pinch(withScale: 1.4, velocity: 2)
        pause(1.5)
        shot("03-authorize-zoomed")
        pad.click()
        pause(1.0)
        shot("03-signed-in-zoomed")
        if app.buttons["Fit"].exists { app.buttons["Fit"].tap() }
        pause(1.0)
        shot("05-signed-in")

        // 5. Done -> inbox with the undo bar
        app.buttons["Done"].tap()
        XCTAssertTrue(app.staticTexts["Marked as done"].waitForExistence(timeout: 5))
        pause(0.6)
        shot("05-done-undo")
        pause(6)
        shot("05-inbox-after")

    }

    func test2Code() throws {
        start(allRequests: true)
        // 4. Code request: Allow, Copy code, the chip
        let code = row("Nimbus CLI login")
        XCTAssertTrue(code.waitForExistence(timeout: 15))
        pause(1.0)
        shot("01-inbox-two")
        code.tap()
        var pad = try Trackpad(app: app)
        pause(1.5)
        pad.move(to: CGPoint(x: 0.5, y: 0.85))
        pad.click()
        pause(0.5)
        pad.move(to: Target.allow)
        pad.click()
        pause(0.8)
        pad.move(to: Target.copyCode)
        pad.click()
        let chip = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Use text copied'")).firstMatch
        XCTAssertTrue(chip.waitForExistence(timeout: 5))
        pause(0.4)
        pad.move(to: CGPoint(x: 0.80, y: 0.47))
        pause(1.2)
        shot("04-chip")
        chip.tap()
        let field = app.textFields["Answer for the agent"]
        XCTAssertTrue(field.waitForExistence(timeout: 3))
        pause(1.0)
        shot("04-answer")
        app.buttons["Done"].tap()
        XCTAssertTrue(app.staticTexts["Marked as done"].waitForExistence(timeout: 5))
        pause(0.6)
        shot("05-done-undo-code")
    }

    private func row(_ text: String) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
    }
    /// iOS shows a one-time QuickPath intro over the first keyboard on a fresh simulator.
    private func dismissKeyboardIntro() {
        let cont = app.buttons["Continue"]
        if cont.waitForExistence(timeout: 2) { cont.tap(); pause(0.8) }
    }

    private func pause(_ s: TimeInterval) { Thread.sleep(forTimeInterval: s) }
    private func shot(_ name: String) {
        let png = XCUIScreen.main.screenshot().pngRepresentation
        try? png.write(to: URL(fileURLWithPath: "\(dir)/\(name).png"))
    }
}

/// Element centres on the demo window (480 × 700 pt, 40 pt chrome), normalised (DemoPage.layout).
private enum Target {
    static let signIn = CGPoint(x: 240.0 / 480, y: 429.0 / 700)
    static let authorize = CGPoint(x: 334.0 / 480, y: 427.0 / 700)
    static let allow = CGPoint(x: 334.0 / 480, y: 411.0 / 700)
    static let copyCode = CGPoint(x: 240.0 / 480, y: 331.0 / 700)
}

private struct Trackpad {
    let app: XCUIApplication
    let canvas: XCUIElement
    let content: CGRect
    var cursor: CGPoint
    private let velocity: CGFloat = 120
    private let slop: CGFloat = 8

    init(app: XCUIApplication, cursor: CGPoint = CGPoint(x: 0.5, y: 0.5)) throws {
        self.app = app
        canvas = app.otherElements["sessionCanvas"]
        XCTAssertTrue(canvas.waitForExistence(timeout: 8))
        let frame = canvas.frame
        let aspect: CGFloat = 480.0 / 700
        let size = frame.width / frame.height > aspect
            ? CGSize(width: frame.height * aspect, height: frame.height)
            : CGSize(width: frame.width, height: frame.width / aspect)
        content = CGRect(x: frame.midX - size.width / 2, y: frame.midY - size.height / 2, width: size.width, height: size.height)
        self.cursor = cursor
    }

    mutating func move(to target: CGPoint) {
        let delta = CGVector(dx: (target.x - cursor.x) * content.width, dy: (target.y - cursor.y) * content.height)
        let length = hypot(delta.dx, delta.dy)
        guard length > 0.5 else { return }
        let gain = 1 + 1.8 * min(velocity / 1200, 1)
        let distance = length / gain + slop
        let drag = CGVector(dx: delta.dx / length * distance, dy: delta.dy / length * distance)
        let frame = canvas.frame
        let start = CGPoint(x: frame.midX - drag.dx / 2, y: frame.midY - drag.dy / 2)
        let from = app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: start.x, dy: start.y))
        from.press(forDuration: 0.05, thenDragTo: from.withOffset(drag), withVelocity: XCUIGestureVelocity(velocity), thenHoldForDuration: 0.05)
        cursor = target
    }

    func click() { canvas.tap(); Thread.sleep(forTimeInterval: 0.3) }
}
