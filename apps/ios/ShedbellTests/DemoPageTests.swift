import XCTest
@testable import Shedbell

/// The simulated window's state machine, driven by the same input events a shed receives.
final class DemoPageTests: XCTestCase {
    func testSignInByClickingTypingAndAuthorizing() throws {
        var page = DemoPage(scenario: .signIn)
        try click(.emailField, on: &page)
        XCTAssertEqual(page.focus, .emailField)
        XCTAssertNil(page.handle(.text("alex@example.com")))
        XCTAssertNil(page.handle(.key(.tab)))
        XCTAssertEqual(page.focus, .passwordField)
        _ = page.handle(.paste("hunter22"))
        XCTAssertEqual(page.email, "alex@example.com")
        XCTAssertEqual(page.password, "hunter22")

        _ = page.handle(.key(.enter))
        XCTAssertEqual(page.step, .authorize)
        XCTAssertNil(page.focus)
        try click(.authorize, on: &page)
        XCTAssertEqual(page.step, .signedIn)
    }

    func testEmptySubmitAsksForTheMissingField() throws {
        var page = DemoPage(scenario: .signIn)
        try click(.signIn, on: &page)
        XCTAssertEqual(page.step, .signIn)
        XCTAssertEqual(page.error, "Enter your email address.")
        XCTAssertEqual(page.focus, .emailField)

        _ = page.handle(.text("a@b.c"))
        XCTAssertNil(page.error, "typing clears the error")
        try click(.signIn, on: &page)
        XCTAssertEqual(page.error, "Enter your password.")
        XCTAssertEqual(page.focus, .passwordField)
    }

    func testEditingKeys() throws {
        var page = DemoPage(scenario: .signIn)
        try click(.emailField, on: &page)
        _ = page.handle(.text("abd"))
        _ = page.handle(.key(.left))
        _ = page.handle(.text("c"))
        XCTAssertEqual(page.email, "abcd")
        XCTAssertEqual(page.caret, 3)
        _ = page.handle(.key(.backspace))
        XCTAssertEqual(page.email, "abd")

        _ = page.handle(.key(.selectAll))
        XCTAssertTrue(page.fieldSelected)
        XCTAssertEqual(page.handle(.key(.copy)), .copied("abd"))
        _ = page.handle(.text("x"))
        XCTAssertEqual(page.email, "x", "typing replaces a selection")
    }

    func testReloadStartsThePageOver() throws {
        var page = DemoPage(scenario: .deviceCode(code: "K7QM-4TXD"))
        try click(.deny, on: &page)
        XCTAssertEqual(page.step, .cancelled)
        XCTAssertNil(page.handle(.key(.reload)))
        XCTAssertEqual(page.step, .confirm)
        let sent = try JSONSerialization.jsonObject(with: Data(XCTUnwrap(InputEvent.key(.reload).json).utf8))
        XCTAssertEqual(sent as? NSDictionary, ["t": "key", "k": "r", "mods": ["cmd"]])
    }

    func testPasswordFieldDoesNotCopy() throws {
        var page = DemoPage(scenario: .signIn)
        try click(.passwordField, on: &page)
        _ = page.handle(.text("secret"))
        _ = page.handle(.key(.selectAll))
        XCTAssertNil(page.handle(.key(.copy)))
    }

    func testCopyButtonPutsTheCodeOnTheClipboard() throws {
        var page = DemoPage(scenario: .deviceCode(code: "K7QM-4TXD"))
        XCTAssertEqual(page.step, .confirm)
        try click(.allow, on: &page)
        XCTAssertEqual(page.step, .code)

        let point = try XCTUnwrap(page.point(of: .copyCode))
        _ = page.handle(.pointer(.down, point))
        XCTAssertEqual(page.handle(.pointer(.up, point)), .copied("K7QM-4TXD"))
        XCTAssertTrue(page.copied)
    }

    func testCopyShortcutNeedsTheCodeSelected() throws {
        var page = DemoPage(scenario: .deviceCode(code: "K7QM-4TXD"))
        try click(.allow, on: &page)
        XCTAssertNil(page.handle(.key(.copy)))
        try click(.code, on: &page)
        XCTAssertTrue(page.codeSelected)
        XCTAssertEqual(page.handle(.key(.copy)), .copied("K7QM-4TXD"))
    }

    func testClickNeedsDownAndUpOnTheSameElement() throws {
        var page = DemoPage(scenario: .deviceCode(code: "X"))
        let allow = try XCTUnwrap(page.point(of: .allow))
        let deny = try XCTUnwrap(page.point(of: .deny))
        _ = page.handle(.pointer(.down, allow))
        _ = page.handle(.pointer(.up, deny))
        XCTAssertEqual(page.step, .confirm)
        XCTAssertNil(page.pressed)
    }

    func testRightClickDoesNothing() throws {
        var page = DemoPage(scenario: .deviceCode(code: "X"))
        let allow = try XCTUnwrap(page.point(of: .allow))
        _ = page.handle(.pointer(.down, allow, .right))
        _ = page.handle(.pointer(.up, allow, .right))
        XCTAssertEqual(page.step, .confirm)
    }

    func testDenyThenStartOver() throws {
        var page = DemoPage(scenario: .deviceCode(code: "X"))
        try click(.deny, on: &page)
        XCTAssertEqual(page.step, .cancelled)
        try click(.startOver, on: &page)
        XCTAssertEqual(page.step, .confirm)
    }

    func testKeyboardOnlyFlow() {
        var page = DemoPage(scenario: .deviceCode(code: "K7QM-4TXD"))
        _ = page.handle(.key(.tab))
        XCTAssertEqual(page.focus, .deny)
        _ = page.handle(.key(.tab))
        XCTAssertEqual(page.focus, .allow)
        _ = page.handle(.text(" "))
        XCTAssertEqual(page.step, .code)
        _ = page.handle(.key(.tab))
        XCTAssertEqual(page.handle(.key(.enter)), .copied("K7QM-4TXD"))
    }

    func testScrollingClampsAndMovesHitTesting() throws {
        var page = DemoPage(scenario: .signIn)
        XCTAssertNil(page.point(of: .footerLink(0)), "the footer starts below the fold")
        _ = page.handle(.scroll(at: CGPoint(x: 0.5, y: 0.5), dx: 0, dy: 1))
        XCTAssertEqual(page.scrollY, page.layout.contentHeight - DemoPage.viewportHeight)
        let footer = try XCTUnwrap(page.point(of: .footerLink(0)))
        XCTAssertEqual(page.element(at: footer), .footerLink(0))

        _ = page.handle(.scroll(at: CGPoint(x: 0.5, y: 0.5), dx: 0, dy: -5))
        XCTAssertEqual(page.scrollY, 0)
    }

    func testHoverFollowsThePointerButMovesAloneDoNotChangeState() throws {
        var page = DemoPage(scenario: .deviceCode(code: "X"))
        let allow = try XCTUnwrap(page.point(of: .allow))
        _ = page.handle(.pointer(.move, allow))
        XCTAssertEqual(page.hover, .allow)
        let before = page
        _ = page.handle(.pointer(.move, CGPoint(x: allow.x + 0.01, y: allow.y)))
        XCTAssertEqual(page, before, "moving within an element needs no new frame")
    }

    func testChromeIsNotClickable() {
        let page = DemoPage(scenario: .signIn)
        XCTAssertNil(page.element(at: CGPoint(x: 0.5, y: 0.02)))
    }

    func testRendererProducesRetinaFramesQuickly() throws {
        let renderer = DemoRenderer()
        var page = DemoPage(scenario: .signIn)
        _ = page.handle(.pointer(.down, try XCTUnwrap(page.point(of: .emailField))))
        _ = page.handle(.pointer(.up, try XCTUnwrap(page.point(of: .emailField))))
        _ = page.handle(.text("alex@example.com"))
        let frame = try XCTUnwrap(renderer.render(page, caretVisible: true))
        XCTAssertEqual(CVPixelBufferGetWidth(frame), 960)
        XCTAssertEqual(CVPixelBufferGetHeight(frame), 1400)
        XCTAssertEqual(CVPixelBufferGetPixelFormatType(frame), kCVPixelFormatType_32BGRA)

        let start = Date()
        for _ in 0..<30 { _ = renderer.render(page, caretVisible: true) }
        let perFrame = Date().timeIntervalSince(start) / 30
        print("demo frame render: \(String(format: "%.2f", perFrame * 1000)) ms")
        XCTAssertLessThan(perFrame, 0.05)
    }

    private func click(_ element: DemoPage.Element, on page: inout DemoPage) throws {
        let point = try XCTUnwrap(page.point(of: element), "\(element) not on screen")
        XCTAssertEqual(page.element(at: point), element)
        _ = page.handle(.pointer(.down, point))
        _ = page.handle(.pointer(.up, point))
    }
}

/// Filling a saved login: the wire format and the site label on the keyboard's login button.
final class LoginFillTests: XCTestCase {
    func testFillMessageNamesTheFieldKind() throws {
        let json = try XCTUnwrap(InputEvent.fill("hunter22", .password).json)
        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: String])
        XCTAssertEqual(object, ["t": "fill", "s": "hunter22", "field": "password"])
    }

    @MainActor
    func testSiteLabelIsTheNameALoginIsSavedUnder() {
        XCTAssertEqual(KeyboardAccessoryBar.shortSite("mediamarktsaturn.mirakl.net"), "mirakl.net")
        XCTAssertEqual(KeyboardAccessoryBar.shortSite("ccp.netcup.net"), "netcup.net")
        XCTAssertEqual(KeyboardAccessoryBar.shortSite("login.example.co.uk"), "example.co.uk")
        XCTAssertEqual(KeyboardAccessoryBar.shortSite("github.com"), "github.com")
    }
}

/// The keyboard's key row must fit the narrowest iPhone without keys overlapping, with and without
/// the login button for a focused field.
@MainActor
final class KeyboardAccessoryBarLayoutTests: XCTestCase {
    func testRowFitsA375PointWideiPhone() throws {
        let keyInput = KeyInputView()
        let bar = try XCTUnwrap(keyInput.inputAccessoryView)
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 375, height: 48))
        window.overrideUserInterfaceStyle = .dark
        window.backgroundColor = .systemGray5
        window.addSubview(bar)
        window.isHidden = false
        let cases: [LoginFill.Offer?] = [
            nil,
            .pickLogin(site: "mediamarktsaturn.mirakl.net", field: .text),
            .pickLogin(site: "a-very-long-subdomain.example-company.com", field: .password),
            .typePassword(site: "mirakl.net"),
            .enterCode(site: "mirakl.net"),
        ]
        for (index, focus) in cases.enumerated() {
            keyInput.loginOffer = focus
            bar.frame = window.bounds
            bar.setNeedsLayout()
            bar.layoutIfNeeded()
            let row = try XCTUnwrap(bar.subviews.compactMap { $0 as? UIStackView }.first)
            let frames = row.arrangedSubviews.filter { !$0.isHidden }.map { $0.convert($0.bounds, to: bar) }
            for (i, frame) in frames.enumerated() {
                XCTAssertGreaterThanOrEqual(frame.minX, 0, "key \(i) starts off screen (\(String(describing: focus)))")
                XCTAssertLessThanOrEqual(frame.maxX, 375.5, "key \(i) ends off screen (\(String(describing: focus)))")
                for other in frames[(i + 1)...] {
                    XCTAssertFalse(frame.insetBy(dx: 0.5, dy: 0).intersects(other.insetBy(dx: 0.5, dy: 0)), "keys overlap (\(String(describing: focus)))")
                }
            }
            if let dir = ProcessInfo.processInfo.environment["BAR_SNAPSHOT_DIR"] {
                let image = UIGraphicsImageRenderer(bounds: window.bounds).image { context in window.layer.render(in: context.cgContext) }
                try image.pngData()?.write(to: URL(fileURLWithPath: dir).appending(path: "bar-\(index).png"))
            }
        }
    }
}
