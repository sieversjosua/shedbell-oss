import AVFoundation
import notify
import XCTest

/// Drives the demo end to end like a reviewer: Try the Demo, both requests, the trackpad, the
/// keyboard, the copied-code card, the finish sheet, the Done screen and Undo. With `TEST_RUNNER_DEMO_SCREENSHOTS=<dir>` set for
/// `xcodebuild test`, it also writes the `demo-*.png` screenshots there.
final class DemoFlowUITests: XCTestCase {
    private let app = XCUIApplication()

    override func setUp() {
        continueAfterFailure = false
        // Start at setup, whatever the simulator remembers.
        app.launchArguments = ["-demoMode", "NO", "-shedAddress", ""]
        app.launch()
    }

    func testNativeApproval() throws {
        let device = XCUIDevice.shared
        let appearance = device.appearance
        let orientation = device.orientation
        defer {
            device.appearance = appearance
            device.orientation = orientation
        }
        app.terminate()
        let demo = ["-demoMode", "YES", "-demoApproval", "YES"]
        app.launchArguments = demo + ["-openRequest", "r_opdemo"]
        app.launch()
        device.appearance = .dark
        device.orientation = .landscapeLeft
        let sample = app.buttons["Try sample login"]
        XCTAssertTrue(sample.waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["Show keyboard"].exists)
        XCTAssertTrue(app.staticTexts["example.com"].exists)
        pause(0.5)
        screenshot("demo-native-approval-dark")
        try checkApprovalLabel(sample)
        sample.tap()
        app.buttons["Cancel"].tap()
        XCTAssertTrue(sample.waitForExistence(timeout: 3))
        sample.tap()
        app.buttons["Use alex@example.com"].tap()
        XCTAssertTrue(sample.waitForNonExistence(timeout: 4))
        app.terminate()
        device.appearance = .light
        device.orientation = .portrait
        app.launchArguments = demo
        app.launch()
        let login = row("Sign in to example.com")
        XCTAssertTrue(login.waitForExistence(timeout: 8))
        login.tap()
        XCTAssertTrue(sample.waitForExistence(timeout: 5))
        screenshot("demo-native-approval")
        try checkApprovalLabel(sample)
        app.buttons["Decline"].tap()
        XCTAssertTrue(sample.waitForNonExistence(timeout: 4))
    }

    func testSudoWithoutBiometricsCannotFallBackToPasscode() {
        Self.biometrics("com.apple.BiometricKit.enrollmentChanged", state: 0)
        app.terminate()
        app.launchArguments = ["-demoMode", "YES", "-demoSudo", "YES", "-openRequest", "r_susetup"]
        app.launch()
        let unavailable = row("Biometrics unavailable")
        XCTAssertTrue(unavailable.waitForExistence(timeout: 8))
        XCTAssertFalse(unavailable.isEnabled)
        XCTAssertFalse(row("Passcode").exists)
        XCTAssertTrue(app.buttons["Decline"].isEnabled)
    }

    /// Saves the key with biometrics, approves a command with it and declines another.
    func testSudo() {
        Self.biometrics("com.apple.BiometricKit.enrollmentChanged", state: 1)
        defer { Self.biometrics("com.apple.BiometricKit.enrollmentChanged", state: 0) }
        for (request, button) in [("r_susetup", "Save with"), ("r_sudemo", "Run with")] {
            app.terminate()
            app.launchArguments = ["-demoMode", "YES", "-demoSudo", "YES", "-openRequest", request]
            if request == "r_susetup" { app.launchArguments += ["-demoNoKey", "YES"] }
            app.launch()
            let approve = row(button)
            XCTAssertTrue(approve.waitForExistence(timeout: 8))
            XCTAssertTrue(approve.wait(for: \.isEnabled, toEqual: true, timeout: 5))
            XCTAssertFalse(approve.label.contains("Passcode"))
            XCTAssertFalse(app.buttons["Show keyboard"].exists)
            if request == "r_sudemo" {
                XCTAssertEqual(app.textViews["Accounts"].value as? String, "alex → root")
            }
            screenshot("demo-\(request)")
            // The simulated finger or face, whichever this iPhone has, sent while the tap still waits for
            // the app to go idle: the system sheet keeps it busy until a match arrives.
            DispatchQueue.global().asyncAfter(deadline: .now() + 1.5) {
                Self.biometrics("com.apple.BiometricKit_Sim.fingerTouch.match")
                Self.biometrics("com.apple.BiometricKit_Sim.pearl.match")
            }
            approve.tap()
            if request == "r_susetup" {
                let fingerprint = app.textViews["Key fingerprint"]
                XCTAssertTrue(fingerprint.waitForExistence(timeout: 8))
                XCTAssertEqual((fingerprint.value as? String)?.count, 64)
            } else {
                XCTAssertTrue(app.buttons["Decline"].waitForNonExistence(timeout: 8))
            }
        }
        app.terminate()
        app.launch()
        XCTAssertTrue(app.textViews["Command"].waitForExistence(timeout: 5))
        XCTAssertEqual(app.textViews["Command"].value as? String, "pacman -Syu")
        app.buttons["Decline"].tap()
        XCTAssertTrue(app.buttons["Decline"].waitForNonExistence(timeout: 4))

        // A command longer than the screen has to be read to its end first.
        app.terminate()
        app.launchArguments += ["-demoEnv", "(\"TZ=UTC\",\"LD_PRELOAD=/tmp/x.so\")"]
        app.launch()
        let flagged = app.textViews["Environment, can load other code"]
        XCTAssertTrue(flagged.waitForExistence(timeout: 5))
        XCTAssertEqual(flagged.value as? String, "LD_PRELOAD=/tmp/x.so")
        app.terminate()
        app.launchArguments += ["-demoScript", String(repeating: "echo one more line && ", count: 60) + "true"]
        app.launch()
        let run = row("Run with")
        XCTAssertTrue(run.waitForExistence(timeout: 5))
        pause(1)
        XCTAssertFalse(run.isEnabled)
        for _ in 0..<8 where !run.isEnabled {
            app.swipeUp()
            pause(0.5)
        }
        XCTAssertTrue(run.isEnabled)
    }

    private static func biometrics(_ name: String, state: UInt64? = nil) {
        if let state {
            var token: Int32 = 0
            notify_register_check(name, &token)
            notify_set_state(token, state)
            notify_cancel(token)
        }
        notify_post(name)
    }

    // Accessibility still exposes the label when SwiftUI paints it white on white.
    private func checkApprovalLabel(_ button: XCUIElement) throws {
        let image = try XCTUnwrap(button.screenshot().image.cgImage)
        let bounds = CGRect(x: 0, y: 0, width: image.width, height: image.height)
        let middle = try XCTUnwrap(image.cropping(to: bounds.insetBy(dx: bounds.width * 0.35, dy: bounds.height * 0.25)))
        var pixels = [UInt8](repeating: 0, count: middle.width * middle.height)
        try pixels.withUnsafeMutableBytes { bytes in
            let context = try XCTUnwrap(CGContext(data: bytes.baseAddress, width: middle.width, height: middle.height,
                                                  bitsPerComponent: 8, bytesPerRow: middle.width,
                                                  space: CGColorSpaceCreateDeviceGray(), bitmapInfo: 0))
            context.draw(middle, in: CGRect(x: 0, y: 0, width: middle.width, height: middle.height))
        }
        XCTAssertGreaterThan(try XCTUnwrap(pixels.max()) - XCTUnwrap(pixels.min()), 128, "Login label blends into button")
    }

    func testDemoFlow() throws {
        openDemo(captureSetup: true)

        // Inbox: the sign-in request right away, the code request rings in a few seconds later.
        let signIn = row("Quarry sign-in")
        XCTAssertTrue(signIn.waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["DEMO"].exists || app.otherElements["Demo"].exists || app.staticTexts["Demo"].exists)
        let code = row("Nimbus CLI login")
        XCTAssertTrue(code.waitForExistence(timeout: 12))
        pause(1)
        screenshot("demo-inbox")

        // Sign-in request: click into the fields, type, submit, authorize.
        signIn.tap()
        var pad = try Trackpad(app: app)
        pause(2)
        screenshot("demo-session")
        pad.move(to: Target.emailField)
        pad.click()
        screenshot("demo-before-keyboard")
        let login = row("AutoFill Login")
        XCTAssertTrue(login.waitForExistence(timeout: 3))
        XCTAssertLessThanOrEqual(login.frame.maxY, app.buttons["Show keyboard"].frame.minY)
        app.buttons["Show keyboard"].tap()
        pause(0.8)
        pad.type("alex@example.com")
        pad.keyboardKey("Tab")
        pad.type("hunter22")
        pause(0.5)
        screenshot("demo-session-typing")
        pad.type("\n")
        pad.keyboardKey("Hide keyboard")
        // Done only shows with the keyboard down.
        XCTAssertTrue(app.buttons["Done"].waitForExistence(timeout: 3))
        pause(0.6)
        pad = try Trackpad(app: app, cursor: pad.cursor)
        pad.move(to: Target.authorize)
        pad.click()
        pause(0.6)
        screenshot("demo-session-signed-in")
        app.buttons["Done"].tap()
        XCTAssertTrue(app.buttons["Undo"].waitForExistence(timeout: 5))
        pause(0.6)
        screenshot("demo-done")

        // Code request, straight from the Done screen's Next up: allow, copy on the "Mac", zoom
        // in, send the copied text.
        XCTAssertTrue(code.waitForExistence(timeout: 5))
        code.tap()
        pad = try Trackpad(app: app)
        pause(0.8)
        pad.move(to: Target.allow)
        pad.click()
        pause(0.6)
        pad.move(to: Target.copyCode)
        pad.click()
        let chip = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Use text copied'")).firstMatch
        XCTAssertTrue(chip.waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["Copied to this iPhone"].waitForExistence(timeout: 2))
        pause(0.6)
        screenshot("demo-chip")

        pad.canvas.pinch(withScale: 2.2, velocity: 3)
        pause(0.8)
        screenshot("demo-session-zoomed")
        app.buttons["Fit"].tap()
        pause(0.6)

        chip.tap()
        let field = app.textFields["Answer for the agent"]
        XCTAssertTrue(field.waitForExistence(timeout: 3))
        let filled = NSPredicate(format: "value == 'K7QM-4TXD'")
        expectation(for: filled, evaluatedWith: field)
        waitForExpectations(timeout: 3)
        pause(0.6)
        screenshot("demo-answer")
        app.buttons["Send and finish"].tap()

        XCTAssertTrue(app.buttons["Undo"].waitForExistence(timeout: 5))
        pause(0.5)
        screenshot("demo-done-undo")

        // After the undo window the inbox is back, quiet, with both in Recent.
        expectation(for: NSPredicate(format: "exists == false"), evaluatedWith: app.buttons["Undo"])
        waitForExpectations(timeout: 10)
        XCTAssertTrue(app.staticTexts["Recent"].waitForExistence(timeout: 3))
        pause(1)
        screenshot("demo-history")

        // Settings: the demo is labelled, and leaving goes back to setup.
        app.buttons["Settings"].tap()
        let leave = app.buttons["Leave Demo"]
        // Short screens (iPhone Duo unfolded): it's further down the list.
        if !leave.waitForExistence(timeout: 2) { app.swipeUp() }
        XCTAssertTrue(leave.waitForExistence(timeout: 3))
        pause(0.6)
        screenshot("demo-settings")
        leave.tap()
        XCTAssertTrue(app.buttons["Try the Demo"].waitForExistence(timeout: 5))
    }

    override func tearDown() {
        XCUIDevice.shared.orientation = .portrait
        super.tearDown()
    }

    /// A mis-tapped Done: Undo goes straight back into the window, and the request stays open.
    func testUndoReopensTheWindow() {
        openDemo()
        let signIn = row("Quarry sign-in")
        XCTAssertTrue(signIn.waitForExistence(timeout: 5))
        signIn.tap()
        XCTAssertTrue(app.buttons["Done"].waitForExistence(timeout: 5))
        app.buttons["Done"].tap()
        XCTAssertTrue(app.buttons["Undo"].waitForExistence(timeout: 3))
        app.buttons["Undo"].tap()
        XCTAssertTrue(app.otherElements["sessionCanvas"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Done"].waitForExistence(timeout: 5))
        app.buttons["Back to inbox"].tap()
        XCTAssertTrue(signIn.waitForExistence(timeout: 8), "the request is still open")
    }

    /// The keyboard slides over the bottom bar: only the video makes room for it, at the size it had,
    /// and all of it is back in place once the keyboard is gone. It stays gone, too.
    func testKeyboardOnlyMovesTheVideo() throws {
        openDemo()
        let signIn = row("Quarry sign-in")
        XCTAssertTrue(signIn.waitForExistence(timeout: 5))
        signIn.tap()
        var pad = try Trackpad(app: app)
        pause(1)
        let done = app.buttons["Done"]
        let bar = done.frame
        let video = pad.canvas.frame
        pad.move(to: Target.emailField)
        pad.click()
        pause(1)

        app.buttons["Show keyboard"].tap()
        let hide = app.buttons["Hide keyboard"]
        XCTAssertTrue(hide.waitForExistence(timeout: 3))
        pause(1)
        let shown = AVMakeRect(aspectRatio: CGSize(width: 480, height: 700), insideRect: pad.canvas.frame)
        let before = AVMakeRect(aspectRatio: CGSize(width: 480, height: 700), insideRect: video)
        XCTAssertEqual(shown.width, before.width, accuracy: 2, "the window must not shrink")
        XCTAssertFalse(app.buttons["Fit"].exists)

        pad.keyboardKey("Hide keyboard")
        pause(1)
        XCTAssertFalse(hide.exists, "the keyboard came back")
        XCTAssertEqual(done.frame, bar)
        XCTAssertEqual(pad.canvas.frame, video)
    }

    /// The arrows take the row on request, and the next keyboard starts without them.
    func testArrowKeysTakeTheRowOnRequest() throws {
        openDemo()
        let signIn = row("Quarry sign-in")
        XCTAssertTrue(signIn.waitForExistence(timeout: 5))
        signIn.tap()
        let pad = try Trackpad(app: app)
        pause(1)
        let copy = app.buttons["Copy on shed"]
        let left = app.buttons["Left arrow"]

        app.buttons["Show keyboard"].tap()
        XCTAssertTrue(copy.waitForExistence(timeout: 3))
        XCTAssertFalse(left.exists)
        pause(1)
        pad.keyboardKey("Copy on shed")
        XCTAssertTrue(app.staticTexts["Nothing copied. Select text first."].waitForExistence(timeout: 4))
        screenshot("demo-nothing-copied")
        pad.keyboardKey("Arrow keys")
        XCTAssertTrue(left.waitForExistence(timeout: 2))
        XCTAssertFalse(copy.exists)

        pad.keyboardKey("Hide keyboard")
        pause(1)
        app.buttons["Show keyboard"].tap()
        XCTAssertTrue(copy.waitForExistence(timeout: 3))
        XCTAssertFalse(left.exists)
    }

    func testIPhoneAutoFillIsPrimaryEvenWithMacAvailable() throws {
        app.launchArguments += ["-mockOnePassword", "YES"]
        app.launch()
        openDemo()
        let signIn = row("Quarry sign-in")
        XCTAssertTrue(signIn.waitForExistence(timeout: 5))
        signIn.tap()
        let more = app.buttons["More login options"]
        XCTAssertTrue(more.waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["1Password on Mac"].exists)
        var pad = try Trackpad(app: app)
        pause(1)
        pad.move(to: Target.emailField)
        pad.click()
        let phone = app.buttons.matching(NSPredicate(format: "label CONTAINS 'AutoFill Login'")).firstMatch
        XCTAssertTrue(phone.waitForExistence(timeout: 3))
        XCTAssertTrue(phone.label.contains("login.example.com"))
        screenshot("inline-start")
        phone.tap()
        let username = app.webViews.textFields["Username"]
        XCTAssertTrue(username.waitForExistence(timeout: 5))
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 3))
        XCTAssertTrue(username.isHittable)
        XCTAssertTrue(app.webViews.secureTextFields["Password"].isHittable)
        XCTAssertFalse(app.sheets.firstMatch.exists)
        screenshot("inline-login")
        app.buttons["Cancel AutoFill"].tap()
        XCTAssertTrue(phone.waitForExistence(timeout: 3))
        phone.tap()
        XCTAssertTrue(username.waitForExistence(timeout: 3))
        app.buttons["Cancel AutoFill"].tap()
        more.tap()
        XCTAssertTrue(app.buttons["1Password on Mac"].waitForExistence(timeout: 3))
    }

    func testPasswordFieldUsesOnlyTheIPhonePassword() throws {
        openDemo()
        let signIn = row("Quarry sign-in")
        XCTAssertTrue(signIn.waitForExistence(timeout: 5))
        signIn.tap()
        var pad = try Trackpad(app: app)
        pause(1)
        let window = pad.canvas.frame
        pad.move(to: Target.passwordField)
        pad.click()
        let password = app.buttons.matching(NSPredicate(format: "label CONTAINS 'AutoFill Password'")).firstMatch
        XCTAssertTrue(password.waitForExistence(timeout: 3))
        XCTAssertEqual(pad.canvas.frame, window)

        // Hand focus from the remote keyboard to AutoFill, then cancel and try again.
        app.buttons["Show keyboard"].tap()
        pad.keyboardKey("Log in to example.com with a saved login")
        let secret = app.webViews.secureTextFields["Password"]
        XCTAssertTrue(secret.waitForExistence(timeout: 5))
        app.buttons["Cancel AutoFill"].tap()
        XCTAssertTrue(password.waitForExistence(timeout: 3))
        password.tap()
        XCTAssertTrue(secret.waitForExistence(timeout: 5))
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 3))
        XCTAssertTrue(secret.isHittable)
        XCTAssertLessThanOrEqual(secret.frame.maxY, app.keyboards.firstMatch.frame.minY)
        XCTAssertFalse(app.webViews.textFields["Username"].exists)
        screenshot("inline-password")
        secret.typeText("example")
        app.webViews.buttons["Fill"].tap()
        XCTAssertTrue(password.waitForExistence(timeout: 3))
    }

    /// The login button: shown with a login field in focus, fills the page from the inline fields.
    func testSavedLoginFillsTheDemoForm() throws {
        openDemo()
        let signIn = row("Quarry sign-in")
        XCTAssertTrue(signIn.waitForExistence(timeout: 5))
        signIn.tap()
        var pad = try Trackpad(app: app)
        pause(1)
        pad.move(to: Target.emailField)
        pad.click()

        let login = app.buttons.matching(NSPredicate(format: "label CONTAINS 'AutoFill Login'")).firstMatch
        XCTAssertTrue(login.waitForExistence(timeout: 3))
        pause(0.5)
        screenshot("demo-login-button")
        login.tap()
        let user = app.webViews.textFields["Username"]
        XCTAssertTrue(user.waitForExistence(timeout: 5))
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 3), "no keyboard, no suggestions")
        pause(0.8)
        screenshot("demo-login-sheet")
        user.typeText("alex@example.com")
        let password = app.webViews.secureTextFields["Password"]
        password.tap()
        password.typeText("hunter22")
        // Manually typed passwords require Fill.
        app.webViews.buttons["Fill"].tap()

        pause(0.8)
        screenshot("demo-login-typed")

        // No "Save Password?" prompt from iOS in the way. It doesn't show in screenshots, but it
        // takes the next tap. Sign in only leads on with both fields filled, and no login field
        // has focus after it.
        XCTAssertEqual(app.sheets.count, 0, "iOS offers to save the login")
        pad = try Trackpad(app: app, cursor: pad.cursor)

        // A text field right after the password: the next thing is probably a code.
        pad.move(to: Target.emailField)
        pad.click()
        let code = app.buttons["Enter code for example.com"]
        XCTAssertTrue(code.waitForExistence(timeout: 3))
        pause(0.5)
        screenshot("demo-code-button")
        code.tap()
        let codeField = app.webViews.textFields["Code"]
        XCTAssertTrue(codeField.waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["Code for example.com"].exists)
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 3), "no keyboard, no suggestions")
        pause(0.8)
        screenshot("demo-code-sheet")
        // Not a code after all: Cancel brings the login button back.
        app.buttons["Cancel code"].tap()
        XCTAssertTrue(login.waitForExistence(timeout: 3))

        pad = try Trackpad(app: app, cursor: pad.cursor)
        pad.move(to: Target.signIn)
        pad.click()
        expectation(for: NSPredicate(format: "exists == false"), evaluatedWith: login)
        waitForExpectations(timeout: 3)
        pause(0.5)
        screenshot("demo-login-filled")

        app.buttons["Done"].tap()
        XCTAssertTrue(app.buttons["Undo"].waitForExistence(timeout: 3))
    }

    /// Most codes reach the phone's clipboard: from 1Password as it fills, or from a mail or message.
    func testCodeOnTheClipboardGoesToTheShed() throws {
        openDemo()
        let signIn = row("Quarry sign-in")
        XCTAssertTrue(signIn.waitForExistence(timeout: 5))
        signIn.tap()
        var pad = try Trackpad(app: app)
        pause(1)
        pad.move(to: Target.emailField)
        pad.click()
        let login = app.buttons.matching(NSPredicate(format: "label CONTAINS 'AutoFill Login'")).firstMatch
        XCTAssertTrue(login.waitForExistence(timeout: 3))
        login.tap()
        let user = app.webViews.textFields["Username"]
        XCTAssertTrue(user.waitForExistence(timeout: 5))
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 3))
        user.typeText("alex@example.com")
        let password = app.webViews.secureTextFields["Password"]
        password.tap()
        password.typeText("hunter22")
        app.webViews.buttons["Fill"].tap()
        pause(0.8)

        pad = try Trackpad(app: app, cursor: pad.cursor)
        pad.move(to: Target.emailField)
        pad.click()
        let code = app.buttons["Enter code for example.com"]
        XCTAssertTrue(code.waitForExistence(timeout: 3))
        UIPasteboard.general.string = "123456"
        code.tap()
        let codeField = app.webViews.textFields["Code"]
        XCTAssertTrue(codeField.waitForExistence(timeout: 5))
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 3))
        pause(1)
        screenshot("demo-code-paste")
        let paste = app.buttons["Paste"].frame
        XCTAssertLessThan(paste.maxY, app.keyboards.firstMatch.frame.minY, "behind the keyboard")
        XCTAssertEqual(paste.midY, app.webViews.textFields["Code"].frame.midY, accuracy: 4, "beside the field")
        // iOS 27 gives XCUITest no hit point for it.
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: paste.midX, dy: paste.midY)).tap()
        expectation(for: NSPredicate(format: "exists == false"), evaluatedWith: codeField)
        waitForExpectations(timeout: 3)
        XCTAssertTrue(login.waitForExistence(timeout: 3), "the code is in, the login button is back")
    }

    // MARK: - Helpers

    private func openDemo(captureSetup: Bool = false) {
        let tryDemo = app.buttons["Try the Demo"]
        XCTAssertTrue(tryDemo.waitForExistence(timeout: 10))
        pause(1)
        if captureSetup { screenshot("demo-setup") }
        // iPhone Duo unfolded: it sits under the pinned button until the page scrolls.
        if app.frame.height < 700 { app.swipeUp() }
        tryDemo.tap()
    }

    private func row(_ text: String) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
    }

    private func pause(_ seconds: TimeInterval) {
        Thread.sleep(forTimeInterval: seconds)
    }

    private func screenshot(_ name: String) {
        let png = XCUIScreen.main.screenshot().pngRepresentation
        let attachment = XCTAttachment(data: png, uniformTypeIdentifier: "public.png")
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
        guard let directory = ProcessInfo.processInfo.environment["DEMO_SCREENSHOTS"], !directory.isEmpty else { return }
        try? png.write(to: URL(fileURLWithPath: directory).appendingPathComponent("\(name).png"))
    }
}

/// Element centers on the demo window (480 × 700 pt, 40 pt browser chrome), normalized; they
/// mirror `DemoPage.layout`.
private enum Target {
    static let emailField = CGPoint(x: 240.0 / 480, y: 285.0 / 700)
    static let passwordField = CGPoint(x: 240.0 / 480, y: 361.0 / 700)
    static let signIn = CGPoint(x: 240.0 / 480, y: 429.0 / 700)
    static let authorize = CGPoint(x: 334.0 / 480, y: 427.0 / 700)
    static let allow = CGPoint(x: 334.0 / 480, y: 411.0 / 700)
    static let copyCode = CGPoint(x: 240.0 / 480, y: 331.0 / 700)
}

/// Aims with the session's cursor by dragging on the canvas, like a finger would.
private struct Trackpad {
    let app: XCUIApplication
    let canvas: XCUIElement
    /// Where the video sits on screen (aspect fit of the 480 × 700 window).
    let content: CGRect
    /// Normalized cursor position, as far as we know.
    var cursor: CGPoint

    /// Slow drags keep the pointer acceleration near 1:1.
    private let velocity: CGFloat = 120
    /// Touch movement the pan recognizer uses up before it starts.
    private let slop: CGFloat = 8

    init(app: XCUIApplication, cursor: CGPoint = CGPoint(x: 0.5, y: 0.5)) throws {
        self.app = app
        canvas = app.otherElements["sessionCanvas"]
        XCTAssertTrue(canvas.waitForExistence(timeout: 5))
        let frame = canvas.frame
        let aspect: CGFloat = 480.0 / 700
        let size = frame.width / frame.height > aspect
            ? CGSize(width: frame.height * aspect, height: frame.height)
            : CGSize(width: frame.width, height: frame.width / aspect)
        content = CGRect(x: frame.midX - size.width / 2, y: frame.midY - size.height / 2,
                         width: size.width, height: size.height)
        self.cursor = cursor
    }

    mutating func move(to target: CGPoint) {
        let delta = CGVector(dx: (target.x - cursor.x) * content.width, dy: (target.y - cursor.y) * content.height)
        let length = hypot(delta.dx, delta.dy)
        guard length > 0.5 else { return }
        // Pointer gain grows with finger speed (InputController); undo it, and add the pan slop.
        let gain = 1 + 1.8 * min(velocity / 1200, 1)
        let distance = length / gain + slop
        let drag = CGVector(dx: delta.dx / length * distance, dy: delta.dy / length * distance)
        let frame = canvas.frame
        let start = CGPoint(x: frame.midX - drag.dx / 2, y: frame.midY - drag.dy / 2)
        let from = app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: start.x, dy: start.y))
        let to = from.withOffset(drag)
        from.press(forDuration: 0.05, thenDragTo: to, withVelocity: XCUIGestureVelocity(velocity), thenHoldForDuration: 0.05)
        cursor = target
    }

    /// Taps where the cursor is: that clicks there whether the cursor still shows or not.
    func click() {
        let frame = AVMakeRect(aspectRatio: CGSize(width: 480, height: 700), insideRect: canvas.frame)
        app.coordinate(withNormalizedOffset: .zero)
            .withOffset(CGVector(dx: frame.minX + cursor.x * frame.width, dy: frame.minY + cursor.y * frame.height)).tap()
        Thread.sleep(forTimeInterval: 0.3)
    }

    func type(_ text: String) {
        let input = app.descendants(matching: .any)["shedKeyInput"]
        if !input.exists { print(app.debugDescription) }
        input.typeText(text)
    }

    /// Taps the frame, not the element: XCUITest computes no hit point for input accessory keys on
    /// iOS 27 ({-1, -1}) and the tap then lands nowhere, while a coordinate tap hit-tests like a finger.
    func keyboardKey(_ label: String) {
        let key = app.buttons[label]
        XCTAssertTrue(key.waitForExistence(timeout: 2), "\(label) is not above the keyboard")
        let frame = key.frame
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: frame.midX, dy: frame.midY)).tap()
    }
}
