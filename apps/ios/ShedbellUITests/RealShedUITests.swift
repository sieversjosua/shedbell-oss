import notify
import XCTest

/// Drives the app against a real shed, the way a person would, and
/// checks what arrived in the page rather than what the phone believes it sent. Skipped unless
/// `TEST_RUNNER_REAL_SHED=<host>` is set. The shed's local API and the test pages' server are
/// expected on 127.0.0.1 (an ssh tunnel), right after the daemon's port.
final class RealShedUITests: XCTestCase {
    private let app = XCUIApplication()
    private var shed = ""
    /// The daemon's tailnet port; its local API and the pages' server are the next two.
    private let port = Int(ProcessInfo.processInfo.environment["REAL_PORT"] ?? "") ?? 8830
    private var api: String { "http://127.0.0.1:\(port + 1)" }
    private var request = ""
    private var began = Date()
    /// Things the person did: taps, drags, app switches.
    private var gestures = 0
    private var page = ""

    override func setUpWithError() throws {
        continueAfterFailure = true
        shed = ProcessInfo.processInfo.environment["REAL_SHED"] ?? ""
        try XCTSkipIf(shed.isEmpty, "needs a real shed")
    }

    override func tearDown() {
        if !request.isEmpty { _ = http("POST", "\(api)/v1/requests/\(request)/cancel") }
        app.terminate()
        super.tearDown()
    }

    // MARK: Scenarios

    /// Type a login by hand: point at the field, click, keyboard, both fields, submit.
    func test1TypeLogin() throws {
        try open(page: "Test Sign-In")
        try click("user")
        note("clicked user", arrived("focus") { $0["id"] as? String == "user" })
        showKeyboard()
        type("jo.test@example.com")
        key("Tab")
        type("Hunter2-Zebra!9")
        shot("1-typed")
        note("user", last("input", id: "user") == "jo.test@example.com", last("input", id: "user"))
        note("password", last("input", id: "pass") == "Hunter2-Zebra!9", last("input", id: "pass"))
        type("\n")
        note("submitted", arrived("submit"))
        report("type login")
    }

    /// A code from another app: leave, copy, come back. The code field waits, one tap pastes.
    func test2PasteCodeAfterSwitchingApps() throws {
        try open(page: "Test One Code")
        note("offers a code", codeButton.waitForExistence(timeout: 3), codeButton.exists ? codeButton.label : nil)
        shot("2-code-field")
        switchAppsAndCopy("482913")
        note("code field waits", app.webViews.textFields["Code"].waitForExistence(timeout: 3))
        shot("2-back")
        pasteKey()
        note("pasted", eventually { self.last("input", id: "code") == "482913" }, last("input", id: "code"))
        shot("2-pasted")
        report("paste code")
    }

    func test3PasteIntoSplitCode() throws {
        try open(page: "Test Split Code")
        note("offers a code", codeButton.waitForExistence(timeout: 3))
        UIPasteboard.general.string = "739120"
        tap(codeButton)
        note("code field up", app.webViews.textFields["Code"].waitForExistence(timeout: 3))
        shot("3-field")
        pasteKey()
        note("pasted", eventually { self.last("split", id: nil) == "739120" }, last("split", id: nil))
        shot("3-split")
        report("paste split code")
    }

    /// A code read off another device and typed.
    func test8TypeCode() throws {
        try open(page: "Test One Code")
        XCTAssertTrue(codeButton.waitForExistence(timeout: 3))
        tap(codeButton)
        let field = app.webViews.textFields["Code"]
        note("code field up", field.waitForExistence(timeout: 3))
        field.typeText("115599")
        shot("8-typed")
        tap(app.webViews.buttons["Fill"])
        note("arrived", eventually { self.last("input", id: "code") == "115599" }, last("input", id: "code"))
        report("type code")
    }

    /// The shed's keyboard is up, the human leaves and comes back: it is still up.
    func test9KeyboardSurvivesSwitchingApps() throws {
        try open(page: "Test Sign-In")
        try click("user")
        showKeyboard()
        shot("9-keyboard")
        switchAppsAndCopy("jo.test@example.com")
        note("keyboard still up", app.buttons["Hide keyboard"].waitForExistence(timeout: 2))
        shot("9-back")
        pasteKey()
        note("pasted", eventually { self.last("input", id: "user") == "jo.test@example.com" }, last("input", id: "user"))
        key("Tab")
        type("pw")
        note("tabbed on", last("input", id: "pass") == "pw", last("input", id: "pass"))
        shot("9-second-field")
        report("paste user after switching")
    }

    /// Username, next page, password: the second step must not ask for the login again.
    func testATwoSteps() throws {
        try open(page: "Two Step Sign-In")
        try click("user")
        let login = app.buttons.matching(NSPredicate(format: "label CONTAINS 'AutoFill Login'")).firstMatch
        note("offers a login", login.waitForExistence(timeout: 3))
        guard login.exists else { return }
        tap(login)
        fillLogin()
        note("user", eventually { self.last("input", id: "user") == "jo.test@example.com" }, last("input", id: "user"))
        try click("go")
        let password = app.buttons.matching(NSPredicate(format: "label CONTAINS 'Type password'")).firstMatch
        note("offers the password", password.waitForExistence(timeout: 5))
        shot("A-password")
        guard password.exists else { return report("two steps") }
        tap(password)
        note("password", eventually { self.last("input", id: "pass") == "Hunter2-Zebra!9" }, last("input", id: "pass"))
        report("two steps")
    }

    /// Drag to aim, tap anywhere to click: for targets smaller than a finger.
    func testBAim() throws {
        try open(page: "Test Sign-In")
        let canvas = app.otherElements["sessionCanvas"].frame
        let start = app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: canvas.midX, dy: canvas.midY))
        start.press(forDuration: 0.05, thenDragTo: start.withOffset(CGVector(dx: 0, dy: -60)), withVelocity: 100, thenHoldForDuration: 0.1)
        shot("B-aiming")
        start.tap()
        gestures += 2
        let click = eventually { !self.events("click").isEmpty }
        let y = events("click").last?["y"] as? Double ?? 0, h = events("layout").last?["h"] as? Double ?? 1
        note("clicked at the cursor, not the finger", click && y / h < 0.47, "at \(Int(y / h * 100)) % of the height")
        Thread.sleep(forTimeInterval: 1)
        shot("B-after")
        report("aim")
    }

    /// Taps that turn the whole page black or white. The delay from finger to picture is read off
    /// a screen recording made meanwhile: the tap mark shows the finger, the page the answer.
    func testCLatency() throws {
        try open(page: "Test Flash")
        let canvas = app.otherElements["sessionCanvas"].frame
        for i in 0..<30 {
            app.coordinate(withNormalizedOffset: .zero)
                .withOffset(CGVector(dx: canvas.midX, dy: canvas.minY + canvas.height * (i % 2 == 0 ? 0.4 : 0.7))).tap()
            Thread.sleep(forTimeInterval: 0.6)
        }
        note("all taps clicked", eventually { self.events("click").count == 30 }, "\(events("click").count) of 30")
        report("latency")
    }

    /// The shed stops answering for a while: the human keeps typing, then it comes back.
    func testDConnectionDrops() throws {
        try open(page: "Test Copy Source")
        try click("note")
        showKeyboard()
        type("before ")
        _ = http("GET", "http://127.0.0.1:\(port + 2)/freeze?4")
        type("during ")
        note("says so", app.descendants(matching: .any).matching(NSPredicate(format: "label == 'No signal'")).firstMatch.waitForExistence(timeout: 3))
        shot("D-frozen")
        Thread.sleep(forTimeInterval: 2)
        let back = Date()
        note("typed during the drop", eventually(timeout: 10) { self.last("input", id: "note")?.hasSuffix("before during ") == true }, last("input", id: "note"))
        type("after")
        note("typed after it", eventually(timeout: 10) { self.last("input", id: "note")?.hasSuffix("before during after") == true }, last("input", id: "note"))
        shot("D-back")
        print("FLOW   back \(ms(back)) ms")
        report("drop")
    }

    /// The daemon restarts in the middle of a session.
    func testEDaemonRestarts() throws {
        try open(page: "Test Copy Source")
        try click("note")
        showKeyboard()
        type("one ")
        _ = http("GET", "http://127.0.0.1:\(port + 2)/restart")
        let gone = Date()
        Thread.sleep(forTimeInterval: 2)
        shot("E-gone")
        var tries = 0
        while last("input", id: "note")?.contains("two") != true, Date().timeIntervalSince(gone) < 25 {
            tries += 1
            if app.descendants(matching: .any)["shedKeyInput"].exists { type("two ") } else { Thread.sleep(forTimeInterval: 1) }
        }
        note("types again", last("input", id: "note")?.contains("two") == true, "\(ms(gone)) ms, \(tries) tries")
        shot("E-back")
        report("restart")
    }

    /// Two sites side by side in one browser: the code goes to the one asked about.
    func testFOtherHost() throws {
        try open(page: "Other Host Code")
        note("offers a code", codeButton.waitForExistence(timeout: 3), codeButton.exists ? codeButton.label : nil)
        note("for the right site", codeButton.exists && codeButton.label.contains("localhost"))
        UIPasteboard.general.string = "246810"
        guard codeButton.exists else { return }
        tap(codeButton)
        _ = app.webViews.textFields["Code"].waitForExistence(timeout: 3)
        pasteKey()
        note("pasted", eventually { self.last("input", id: "code") == "246810" }, last("input", id: "code"))
        shot("F-other")
        report("other host")
    }

    func testGTerminal() throws {
        try open(page: "Test Terminal", in: "foot")
        showKeyboard()
        UIPasteboard.general.string = "echo Grüße | wc -c"
        pasteKey()
        Thread.sleep(forTimeInterval: 0.5)
        shot("G-pasted")
        type("\n")
        note("pasted into the terminal", eventually { self.last("line", id: nil) == "echo Grüße | wc -c" }, last("line", id: nil))
        type("typed: a|b\n")
        note("typed into the terminal", eventually { self.last("line", id: nil) == "typed: a|b" }, last("line", id: nil))
        report("terminal")
    }

    func testHLandscape() throws {
        XCUIDevice.shared.orientation = .landscapeLeft
        defer { XCUIDevice.shared.orientation = .portrait }
        try open(page: "Test Sign-In")
        try click("user")
        showKeyboard()
        type("jo.test@example.com")
        shot("H-keyboard")
        key("Tab")
        type("Hunter2-Zebra!9")
        note("user", last("input", id: "user") == "jo.test@example.com", last("input", id: "user"))
        note("password", last("input", id: "pass") == "Hunter2-Zebra!9", last("input", id: "pass"))
        report("landscape")
    }

    /// With the keyboard up the window is scrolled: taps still land under the finger.
    func testITapWithTheKeyboardUp() throws {
        try open(page: "Test Sign-In")
        try click("user")
        showKeyboard()
        shot("I-before")
        let canvas = app.otherElements["sessionCanvas"].frame
        var seen: [Double] = []
        for y in [0.3, 0.5] {
            let count = events("click").count
            app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: canvas.midX, dy: canvas.minY + y * canvas.height)).tap()
            gestures += 1
            _ = eventually { self.events("click").count > count }
            seen.append(events("click").last?["y"] as? Double ?? -1)
            Thread.sleep(forTimeInterval: 1.2)
            shot("I-tap-\(Int(y * 100))")
        }
        note("two taps", seen[1] > seen[0], "page y \(seen), canvas \(canvas)")
        report("tap with keyboard")
    }

    /// The same text into a field again and again: every paste counts.
    func test4PasteTwentyTimes() throws {
        try open(page: "Test Copy Source")
        try click("note")
        showKeyboard()
        UIPasteboard.general.string = "abcdefghij0123456789"
        for _ in 0..<20 { pasteKey(); Thread.sleep(forTimeInterval: 0.15) }
        Thread.sleep(forTimeInterval: 2)
        let value = last("input", id: "note") ?? ""
        note("all 20 arrived", value.hasSuffix(String(repeating: "abcdefghij0123456789", count: 20)), "\(value.count) of 400 characters")
        report("paste 20x")
    }

    /// AutoFill's button and its inline fields, filled by hand (no password manager here).
    func test5SavedLogin() throws {
        try open(page: "Test Sign-In")
        try click("user")
        let login = app.buttons.matching(NSPredicate(format: "label CONTAINS 'AutoFill Login'")).firstMatch
        note("offers a login", login.waitForExistence(timeout: 3), login.exists ? login.label : nil)
        shot("5-offer")
        guard login.exists else { return report("saved login") }
        tap(login)
        shot("5-fields")
        fillLogin()
        note("user", eventually { self.last("input", id: "user") == "jo.test@example.com" }, last("input", id: "user"))
        note("password", eventually { self.last("input", id: "pass") == "Hunter2-Zebra!9" }, last("input", id: "pass"))
        shot("5-filled")
        report("saved login")
    }

    /// Off to another app in the middle of choosing a login, also with the password manager's own
    /// sheet up, and back: the fields are there again, with the keyboard's way to the saved logins.
    func testLLoginSurvivesSwitchingApps() throws {
        try open(page: "Test Sign-In")
        try click("user")
        let login = app.buttons.matching(NSPredicate(format: "label CONTAINS 'AutoFill Login'")).firstMatch
        guard login.waitForExistence(timeout: 3) else { return note("offers a login", false) }
        tap(login)
        noteSavedLogins("first")
        for (name, sheet) in [("switched", false), ("switched with the sheet up", true)] {
            if sheet {
                tap(savedLogins)
                Thread.sleep(forTimeInterval: 2)
                shot("L-sheet")
            }
            XCUIApplication(bundleIdentifier: "com.apple.mobilesafari").activate()
            Thread.sleep(forTimeInterval: 4)
            app.activate()
            let kept = app.webViews.textFields["Username"].waitForExistence(timeout: 5)
            note("\(name): fields still there", kept)
            if !kept, login.waitForExistence(timeout: 5) { tap(login) }
            noteSavedLogins(name)
        }
        report("login across apps")
    }

    /// A field low on the page has focus before anyone taps: it moves up above the login fields.
    func testMLowFieldStaysInSight() throws {
        try open(page: "Test Low")
        showKeyboard()
        let offer = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Log in to'")).firstMatch
        guard offer.waitForExistence(timeout: 3) else { return note("login offered", false) }
        let frame = offer.frame
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: frame.midX, dy: frame.midY)).tap()
        note("fields up", app.webViews.secureTextFields["Password"].waitForExistence(timeout: 5))
        Thread.sleep(forTimeInterval: 1.5)
        shot("M-low-field")
        report("low field")
    }

    private var savedLogins: XCUIElement {
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Passw'")).firstMatch
    }

    private func noteSavedLogins(_ name: String) {
        note("\(name): fields up", app.webViews.textFields["Username"].waitForExistence(timeout: 5))
        note("\(name): saved logins on the keyboard", savedLogins.waitForExistence(timeout: 3), savedLogins.exists ? savedLogins.label : nil)
        shot("L-\(name.replacingOccurrences(of: " ", with: "-"))")
    }

    /// Copy on the shed, then see it on the phone.
    func test6CopyFromShed() throws {
        UIPasteboard.general.string = "old text from the phone"
        try open(page: "Test Copy Source")
        try click("key")
        showKeyboard()
        key("Copy on shed")
        let pressed = Date()
        let copied = app.staticTexts["Copied to this iPhone"]
        note("says it's on the phone", copied.waitForExistence(timeout: 3), "\(ms(pressed)) ms")
        shot("6-copied")
        // Back into another field: what gets pasted is what was copied over there.
        try click("note")
        if !app.buttons["Hide keyboard"].exists { showKeyboard() }
        pasteKey()
        note("pasted what was copied", eventually { self.last("input", id: "note")?.hasSuffix("sk-test-4711-ABCDEF") == true }, last("input", id: "note"))
        shot("6-pasted")
        report("copy")
    }

    /// Opening the same window again and again, for the app's own times in its log.
    func test8OpenTimes() throws {
        for _ in 0..<4 {
            try open(page: "Test Copy Source")
            app.buttons["Back to inbox"].tap()
            Thread.sleep(forTimeInterval: 1.5)
        }
    }

    /// From the shed's keyboard to the login fields and back: the picture should move once.
    func testKKeyboardToLogin() throws {
        try open(page: "Test Sign-In")
        try click("user")
        showKeyboard()
        let offer = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Log in to'")).firstMatch
        note("login offered", offer.waitForExistence(timeout: 3), offer.exists ? offer.label : "")
        let frame = offer.frame
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: frame.midX, dy: frame.midY)).tap()
        note("fields up", app.webViews.textFields["Username"].waitForExistence(timeout: 5))
        Thread.sleep(forTimeInterval: 1.5)
        tap(app.buttons["Cancel AutoFill"])
        Thread.sleep(forTimeInterval: 1.5)
    }

    /// A page left open for hours may ignore clicks: the menu reloads it.
    func testJReload() throws {
        try open(page: "Test Sign-In")
        try click("user")
        showKeyboard()
        type("half")
        tap(app.buttons["Hide keyboard"])
        began = Date()
        tap(app.buttons["More"])
        tap(app.buttons["Reload Page"])
        note("page loaded again", eventually {
            self.events("layout").contains { ($0["at"] as? Double ?? 0) > self.began.timeIntervalSince1970 * 1000 }
        })
        Thread.sleep(forTimeInterval: 0.8)
        shot("j-reloaded")
        report("reload")
    }

    /// Long and awkward text, typed fast.
    func test7TypeFast() throws {
        try open(page: "Test Copy Source")
        try click("note")
        showKeyboard()
        let text = "The quick brown fox jumps over 13 lazy dogs. ÄÖÜ äöü ß € @ {[]} \\ | ~ \"quoted\" 'single' #!?"
        type(text)
        note("all characters", eventually(timeout: 15) { self.last("input", id: "note")?.hasSuffix(text) == true }, last("input", id: "note"))
        report("type fast")
    }

    /// The iPhone as the browser's security key: no passkey yet, save one, sign in twice, delete it.
    /// Needs a Linux shed and Face ID or Touch ID enrolled in the simulator.
    func testNPasskeys() throws {
        deletePasskey()
        try open(page: "Test Passkey")
        try click("get")
        let otherWay = app.buttons["Another way"]
        note("says there is none", otherWay.waitForExistence(timeout: 6))
        Thread.sleep(forTimeInterval: 1.8) // The code's link has been read by now.
        note("offers the code's own way when near", app.buttons["I’m nearby"].exists)
        shot("N-none")
        guard otherWay.exists else { return report("passkeys") }
        tap(otherWay)
        note("the browser's dialog closed", eventually(timeout: 6) { !self.events("failed").isEmpty })
        note("card gone", eventually { !otherWay.exists })

        try click("make")
        try confirmPasskey("Save", shot: "N-save", cancelFirst: true)
        note("saved", eventually(timeout: 8) { !self.events("made").isEmpty }, "\(events("made").last?["ms"] ?? "")")
        shot("N-saved")

        for (button, name) in [("get", "N-sign-in"), ("getid", "N-second-step")] {
            began = Date()
            try click(button)
            try confirmPasskey("Sign in", shot: name)
            note("signed in", eventually(timeout: 8) { self.events("signed").last?["valid"] as? Bool == true },
                 "\(events("signed").last?["ms"] ?? "")")
        }
        Thread.sleep(forTimeInterval: 2)
        shot("N-done")
        note("nothing left on screen", !otherWay.exists && !confirmButton("Sign in").exists)
        report("passkeys")

        note("listed in Settings, then deleted", deletePasskey(shot: "N-settings"))
    }

    /// False if Settings lists none.
    @discardableResult
    private func deletePasskey(shot name: String? = nil) -> Bool {
        app.launchArguments = ["-demoMode", "NO", "-shedAddress", shed, "-shedPort", "\(port)"]
        app.launch()
        tap(app.buttons["Settings"].firstMatch)
        let row = app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS 'localhost' AND label CONTAINS 'alex@example.com'")).firstMatch
        for _ in 0..<3 where !row.exists || !row.isHittable { app.swipeUp() }
        if let name { shot(name) }
        guard row.exists, row.isHittable else { return false }
        row.swipeLeft()
        tap(app.buttons["Delete"].firstMatch)
        return eventually { !row.exists }
    }

    private func confirmPasskey(_ label: String, shot name: String, cancelFirst: Bool = false) throws {
        let confirm = confirmButton(label)
        note("sheet up", confirm.waitForExistence(timeout: 6))
        Thread.sleep(forTimeInterval: 0.6)
        shot(name)
        guard confirm.exists else { return }
        if cancelFirst {
            tap(app.buttons["Close"])
            let banner = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Save passkey for'")).firstMatch
            note("banner brings it back", banner.waitForExistence(timeout: 3))
            Thread.sleep(forTimeInterval: 0.5)
            shot("\(name)-banner")
            tap(banner)
            _ = confirm.waitForExistence(timeout: 3)
            Thread.sleep(forTimeInterval: 0.6)
        }
        tap(confirm)
        let allow = XCUIApplication(bundleIdentifier: "com.apple.springboard").alerts.buttons
            .matching(NSPredicate(format: "label IN {'OK', 'Allow', 'Erlauben'}")).firstMatch
        if allow.waitForExistence(timeout: 1.5) { allow.tap() }
        Thread.sleep(forTimeInterval: 1)
        for sensor in ["pearl", "fingerTouch"] { notify_post("com.apple.BiometricKit_Sim.\(sensor).match") }
    }

    /// "Save with Face ID", or Touch ID on an iPhone that has that.
    private func confirmButton(_ verb: String) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label IN %@", ["Face ID", "Touch ID"].map { "\(verb) with \($0)" })).firstMatch
    }

    // MARK: What a person does

    private func open(page: String, in application: String = "Google Chrome") throws {
        self.page = page
        let body = try JSONSerialization.data(withJSONObject: [
            "reason": "Real shed test", "app": application, "title": page, "agent": "test", "silent": true,
        ])
        let reply = try XCTUnwrap(http("POST", "\(api)/v1/requests", body: body))
        let json = try XCTUnwrap(JSONSerialization.jsonObject(with: reply) as? [String: Any])
        request = try XCTUnwrap(json["id"] as? String)
        app.launchArguments = ["-demoMode", "NO", "-shedAddress", shed, "-shedPort", "\(port)", "-openRequest", request]
            + (page == "Test Flash" ? ["-diagnostics", "YES"] : [])
        began = Date()
        app.launch()
        let launched = Date()
        XCTAssertTrue(app.otherElements["sessionCanvas"].waitForExistence(timeout: 10))
        let live = app.descendants(matching: .any).matching(NSPredicate(format: "label == 'Live'")).firstMatch
        note("live", live.waitForExistence(timeout: 15), "\(ms(launched)) ms after launch")
        Thread.sleep(forTimeInterval: 1.2)
        shot("open-\(page.split(separator: " ").last ?? "")")
        began = Date()
    }

    private func click(_ id: String) throws {
        let layout = try XCTUnwrap(events("layout").last { $0["page"] as? String == page && ($0["rects"] as? [String: Any])?[id] != nil }, "no layout for \(id)")
        let point = try XCTUnwrap((layout["rects"] as? [String: [Double]])?[id])
        let canvas = app.otherElements["sessionCanvas"].frame
        let aspect = CGFloat((layout["w"] as? Double ?? 1) / (layout["h"] as? Double ?? 1))
        let size = canvas.width / canvas.height > aspect
            ? CGSize(width: canvas.height * aspect, height: canvas.height) : CGSize(width: canvas.width, height: canvas.width / aspect)
        let target = CGPoint(x: canvas.midX - size.width / 2 + point[0] * size.width,
                             y: canvas.midY - size.height / 2 + point[1] * size.height)
        gestures += 1
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: target.x, dy: target.y)).tap()
        let tapped = serverTime()
        note("tapped \(id)", eventually { self.events("click").last?["on"] as? String == id }, "\(events("click").last?["on"] ?? "nothing")")
        if let at = events("click").last?["at"] as? Double { print("FLOW   click arrived \(Int(at - tapped)) ms after the tap returned") }
    }

    private var codeButton: XCUIElement {
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Enter code'")).firstMatch
    }

    /// The inline login fields, filled by hand (no password manager here).
    private func fillLogin() {
        let user = app.webViews.textFields["Username"]
        note("fields up", user.waitForExistence(timeout: 5))
        user.typeText("jo.test@example.com")
        let password = app.webViews.secureTextFields["Password"]
        tap(password)
        password.typeText("Hunter2-Zebra!9")
        tap(app.webViews.buttons["Fill"])
    }

    /// The shed's clock, which the pages' times use.
    private func serverTime() -> Double {
        http("GET", "http://127.0.0.1:\(port + 2)/now").flatMap { Double(String(decoding: $0, as: UTF8.self)) } ?? 0
    }

    private func tap(_ element: XCUIElement) {
        gestures += 1
        element.tap()
    }

    private func showKeyboard() {
        let up = app.buttons["Hide keyboard"].exists
        note("keyboard already up", up)
        if !up { tap(app.buttons["Show keyboard"]) }
        XCTAssertTrue(app.buttons["Hide keyboard"].waitForExistence(timeout: 3))
        Thread.sleep(forTimeInterval: 0.6)
    }

    private func type(_ text: String) {
        app.descendants(matching: .any)["shedKeyInput"].typeText(text)
        Thread.sleep(forTimeInterval: 0.5)
    }

    private func key(_ label: String) {
        gestures += 1
        let frame = app.buttons[label].frame
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: frame.midX, dy: frame.midY)).tap()
        Thread.sleep(forTimeInterval: 0.3)
    }

    private func pasteKey() {
        gestures += 1
        let button = app.buttons.matching(NSPredicate(format: "label CONTAINS[c] 'paste' OR label CONTAINS[c] 'einsetzen'")).firstMatch
        guard button.waitForExistence(timeout: 2) else { return note("paste button", false) }
        let frame = button.frame
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: frame.midX, dy: frame.midY)).tap()
    }

    /// Home, the other app, copy, and back. Copying itself is two more gestures in a real app.
    private func switchAppsAndCopy(_ text: String) {
        XCUIApplication(bundleIdentifier: "com.apple.mobilesafari").activate()
        Thread.sleep(forTimeInterval: 3)
        note("left the app", app.state != .runningForeground)
        UIPasteboard.general.string = text
        gestures += 4
        let back = Date()
        app.activate()
        // An open code field covers the header, so the field counts as well.
        let live = app.descendants(matching: .any).matching(NSPredicate(format: "label == 'Live'")).firstMatch
        let code = app.webViews.textFields["Code"]
        let ok = eventually(timeout: 15) { live.exists || code.exists }
        note("live after coming back", ok, "\(ms(back)) ms")
        shot("back")
        Thread.sleep(forTimeInterval: 0.8)
    }

    // MARK: What the page saw

    private func events(_ kind: String) -> [[String: Any]] {
        guard let data = http("GET", "http://127.0.0.1:\(port + 2)/events") else { return [] }
        return data.split(separator: 10)
            .compactMap { try? JSONSerialization.jsonObject(with: Data($0)) as? [String: Any] }
            .filter { $0["kind"] as? String == kind && (kind == "layout" || ($0["at"] as? Double ?? 0) > began.timeIntervalSince1970 * 1000 - 300) }
    }

    private func last(_ kind: String, id: String?) -> String? {
        events(kind).last { id == nil || $0["id"] as? String == id }?["value"] as? String
    }

    private func arrived(_ kind: String, where match: @escaping ([String: Any]) -> Bool = { _ in true }) -> Bool {
        eventually { self.events(kind).contains(where: match) }
    }

    private func eventually(timeout: TimeInterval = 4, _ condition: () -> Bool) -> Bool {
        let end = Date().addingTimeInterval(timeout)
        while Date() < end {
            if condition() { return true }
            Thread.sleep(forTimeInterval: 0.1)
        }
        return condition()
    }

    private func note(_ what: String, _ ok: Bool, _ detail: String? = nil) {
        print("FLOW   \(ok ? "ok  " : "FAIL") \(what)\(detail.map { " (\($0))" } ?? "")")
    }

    private func report(_ name: String) {
        print("FLOW == \(name): \(gestures) gestures, \(ms(began)) ms")
    }

    private func ms(_ from: Date, _ to: Date = Date()) -> Int { Int(to.timeIntervalSince(from) * 1000) }

    private func shot(_ name: String) {
        guard let directory = ProcessInfo.processInfo.environment["REAL_SHOTS"] else { return }
        try? XCUIScreen.main.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: directory).appendingPathComponent("\(name).png"))
    }

    private func http(_ method: String, _ url: String, body: Data? = nil) -> Data? {
        var request = URLRequest(url: URL(string: url)!, timeoutInterval: 5)
        request.httpMethod = method
        request.httpBody = body
        request.setValue("application/json", forHTTPHeaderField: "content-type")
        let done = DispatchSemaphore(value: 0)
        nonisolated(unsafe) var result: Data?
        URLSession.shared.dataTask(with: request) { data, _, _ in result = data; done.signal() }.resume()
        done.wait()
        return result
    }
}
