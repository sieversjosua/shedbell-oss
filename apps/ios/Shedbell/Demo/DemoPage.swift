import CoreGraphics
import Foundation

/// The simulated Mac window of a demo request: a browser popup with a sign-in page. A value type
/// driven by the same `InputEvent`s a real shed receives, so it can be tested without rendering.
///
/// Geometry is in window points (origin top-left): `chromeHeight` of browser chrome, then the
/// page, scrolled by `scrollY`. Element frames are in page coordinates and shared by drawing and
/// hit testing (`layout`).
struct DemoPage: Equatable, Sendable {
    enum Scenario: Equatable, Sendable {
        /// Email and password, then authorize the agent's app. No answer needed.
        case signIn
        /// Allow a CLI login, then copy the one-time code back to the agent.
        case deviceCode(code: String)
    }

    enum Step: Equatable, Sendable {
        case signIn, authorize, signedIn
        case confirm, code
        case cancelled
    }

    enum Element: Hashable, Sendable {
        case emailField, passwordField, forgotPassword, signIn, createAccount
        case cancel, authorize, startOver
        case deny, allow
        case code, copyCode
        case footerLink(Int)
    }

    /// Something the shed side has to hear about.
    enum Effect: Equatable, Sendable {
        case copied(String)
    }

    #if DEBUG
    /// Debug captures can widen the window (`DemoCapture.landscape`); the column stays centered.
    static var windowSize: CGSize {
        DemoCapture.landscape ? CGSize(width: 1120, height: 700) : CGSize(width: 480, height: 700)
    }
    #else
    static let windowSize = CGSize(width: 480, height: 700)
    #endif
    static let chromeHeight: CGFloat = 40
    static var viewportHeight: CGFloat { windowSize.height - chromeHeight }
    static let footerLinks = ["Terms", "Privacy", "Docs", "Contact"]

    let scenario: Scenario
    private(set) var step: Step
    private(set) var email = ""
    private(set) var password = ""
    /// Keyboard focus: a text field or (after Tab) a button.
    private(set) var focus: Element?
    /// Caret position in the focused field, in characters.
    private(set) var caret = 0
    /// ⌘A in a field: the next keystroke replaces its text.
    private(set) var fieldSelected = false
    private(set) var codeSelected = false
    private(set) var copied = false
    private(set) var error: String?
    /// Replaces the page's demo hint for a moment, e.g. after clicking a link that goes nowhere.
    private(set) var notice: String?
    private(set) var hover: Element?
    private(set) var pressed: Element?
    private(set) var scrollY: CGFloat = 0
    /// Last pointer position (normalized); kept out of equality so plain moves don't redraw.
    private var pointer = Untracked<CGPoint?>(nil)

    init(scenario: Scenario) {
        self.scenario = scenario
        switch scenario {
        case .signIn: step = .signIn
        case .deviceCode: step = .confirm
        }
        if DemoCapture.enabled, case .signIn = scenario {
            // Captures: the browser has the account filled in, so the story is two clicks.
            email = "alex@example.com"
            password = "hunter22"
        }
    }

    var code: String? {
        if case .deviceCode(let code) = scenario { return code }
        return nil
    }

    // MARK: - Input

    /// Applies one input message, like the shed would inject it into the window.
    mutating func handle(_ event: InputEvent) -> Effect? {
        var effect: Effect?
        switch event {
        case .pointer(let phase, let point, let button):
            pointer.value = point
            guard button == .left else { break }
            let target = element(at: point)
            switch phase {
            case .move: break
            case .down: pressed = target
            case .up:
                if let target, target == pressed {
                    effect = activate(target)
                } else if target == nil, pressed == nil {
                    // A click on the page background drops focus and selection, as in a browser.
                    focus = nil
                    codeSelected = false
                }
                pressed = nil
            }
        case .scroll(let point, _, let dy, _):
            pointer.value = point
            scroll(by: CGFloat(dy) * Self.windowSize.height)
        case .text(let text), .paste(let text), .fill(let text, _):
            if text == " ", let focus, !isField(focus) {
                effect = activate(focus)
            } else {
                insert(text)
            }
        case .key(let key):
            effect = press(key)
        case .login, .onePassword, .keyCombo, .passkeys, .passkey, .bye:
            break // The transport handles login requests.
        }
        hover = pointer.value.flatMap { element(at: $0) }
        return effect
    }

    private mutating func activate(_ element: Element) -> Effect? {
        notice = nil
        switch element {
        case .emailField, .passwordField:
            if focus != element {
                focus = element
                caret = text(of: element).count
            }
            fieldSelected = false
        case .signIn:
            submit()
        case .forgotPassword, .createAccount, .footerLink:
            notice = "Links don't go anywhere in the demo."
        case .authorize:
            go(to: .signedIn)
        case .cancel, .deny:
            go(to: .cancelled)
        case .startOver:
            email = ""
            password = ""
            error = nil
            copied = false
            codeSelected = false
            switch scenario {
            case .signIn: go(to: .signIn)
            case .deviceCode: go(to: .confirm)
            }
        case .allow:
            go(to: .code)
        case .code:
            focus = nil
            codeSelected = true
        case .copyCode:
            guard let code else { return nil }
            codeSelected = true
            copied = true
            return .copied(code)
        }
        return nil
    }

    private mutating func submit() {
        guard step == .signIn else { return }
        if email.trimmingCharacters(in: .whitespaces).isEmpty {
            error = "Enter your email address."
            focusField(.emailField)
        } else if password.isEmpty {
            error = "Enter your password."
            focusField(.passwordField)
        } else {
            error = nil
            go(to: .authorize)
        }
    }

    private mutating func go(to step: Step) {
        self.step = step
        focus = nil
        fieldSelected = false
        pressed = nil
        scrollY = 0
    }

    private mutating func focusField(_ field: Element) {
        focus = field
        caret = text(of: field).count
        fieldSelected = false
    }

    // MARK: - Keyboard

    private mutating func press(_ key: InputEvent.Key) -> Effect? {
        switch key {
        case .tab:
            let order = focusOrder
            guard !order.isEmpty else { return nil }
            let next = focus.flatMap { order.firstIndex(of: $0) }.map { ($0 + 1) % order.count } ?? 0
            if isField(order[next]) {
                focusField(order[next])
            } else {
                focus = order[next]
            }
        case .enter:
            guard let focus else { return nil }
            if isField(focus) { submit() } else { return activate(focus) }
        case .backspace:
            guard let field = focusedField else { return nil }
            var value = text(of: field)
            if fieldSelected {
                value = ""
                caret = 0
                fieldSelected = false
            } else if caret > 0 {
                value.remove(at: value.index(value.startIndex, offsetBy: caret - 1))
                caret -= 1
            }
            setText(value, of: field)
        case .left, .right:
            guard let field = focusedField else { return nil }
            let count = text(of: field).count
            if fieldSelected {
                caret = key == .left ? 0 : count
                fieldSelected = false
            } else {
                caret = min(max(caret + (key == .left ? -1 : 1), 0), count)
            }
        case .up, .down:
            guard focusedField == nil else { return nil }
            scroll(by: key == .up ? -40 : 40)
        case .escape:
            focus = nil
        case .reload:
            return activate(.startOver)
        case .selectAll:
            if focusedField != nil {
                fieldSelected = true
            } else if step == .code {
                codeSelected = true
            }
        case .copy:
            if codeSelected, step == .code, let code {
                copied = true
                return .copied(code)
            }
            // Browsers don't copy out of password fields.
            if focus == .emailField, fieldSelected, !email.isEmpty { return .copied(email) }
        case .home, .pageUp:
            if focusedField == nil { scroll(by: -400) }
        case .end, .pageDown:
            if focusedField == nil { scroll(by: 400) }
        case .forwardDelete, .switchApp, .spotlight:
            // The demo is one browser window: nothing to switch to or search.
            break
        }
        return nil
    }

    private mutating func insert(_ typing: String) {
        guard let field = focusedField else { return }
        var value = text(of: field)
        if fieldSelected {
            value = ""
            caret = 0
            fieldSelected = false
        }
        let room = 64 - value.count
        guard room > 0 else { return }
        let typed = String(typing.filter { !$0.isNewline }.prefix(room))
        value.insert(contentsOf: typed, at: value.index(value.startIndex, offsetBy: caret))
        caret += typed.count
        error = nil
        setText(value, of: field)
    }

    private var focusOrder: [Element] {
        switch step {
        case .signIn: [.emailField, .passwordField, .signIn]
        case .authorize: [.cancel, .authorize]
        case .confirm: [.deny, .allow]
        case .code: [.copyCode]
        case .cancelled: [.startOver]
        case .signedIn: []
        }
    }

    var focusedField: Element? {
        guard let focus, isField(focus) else { return nil }
        return focus
    }

    private func isField(_ element: Element) -> Bool {
        element == .emailField || element == .passwordField
    }

    func text(of field: Element) -> String {
        field == .passwordField ? password : email
    }

    private mutating func setText(_ value: String, of field: Element) {
        if field == .passwordField { password = value } else { email = value }
    }

    private mutating func scroll(by points: CGFloat) {
        let limit = max(0, layout.contentHeight - Self.viewportHeight)
        scrollY = min(max(scrollY + points, 0), limit)
    }

    // MARK: - Hit testing

    /// The element under a point normalized to the window (the video frame), if any.
    func element(at point: CGPoint) -> Element? {
        let window = CGPoint(x: point.x * Self.windowSize.width, y: point.y * Self.windowSize.height)
        guard window.y >= Self.chromeHeight else { return nil }
        let page = CGPoint(x: window.x, y: window.y - Self.chromeHeight + scrollY)
        return layout.frames.first { $0.value.insetBy(dx: -2, dy: -2).contains(page) }?.key
    }

    /// Where an element's center is, normalized to the window; nil when it isn't on this step or is
    /// scrolled out of view. Tests and the UI test aim with it.
    func point(of element: Element) -> CGPoint? {
        guard let frame = layout.frames[element] else { return nil }
        let y = frame.midY - scrollY + Self.chromeHeight
        guard y >= Self.chromeHeight, y <= Self.windowSize.height else { return nil }
        return CGPoint(x: frame.midX / Self.windowSize.width, y: y / Self.windowSize.height)
    }

    // MARK: - Layout

    struct Layout {
        var frames: [Element: CGRect]
        var contentHeight: CGFloat
    }

    /// Content column: 360 pt, centered.
    #if DEBUG
    static var columnX: CGFloat { (windowSize.width - 360) / 2 }
    #else
    static let columnX: CGFloat = (windowSize.width - 360) / 2
    #endif
    static let columnWidth: CGFloat = 360
    /// Inside the card's padding.
    #if DEBUG
    static var innerX: CGFloat { columnX + 24 }
    #else
    static let innerX: CGFloat = columnX + 24
    #endif
    static let innerWidth: CGFloat = columnWidth - 48
    static let footerY: CGFloat = 700

    var layout: Layout {
        let x = Self.columnX, width = Self.columnWidth
        let half = (width - 16) / 2
        var frames: [Element: CGRect] = [:]
        switch step {
        case .signIn:
            frames[.emailField] = CGRect(x: Self.innerX, y: 226, width: Self.innerWidth, height: 38)
            frames[.forgotPassword] = CGRect(x: Self.innerX + Self.innerWidth - 112, y: 280, width: 112, height: 18)
            frames[.passwordField] = CGRect(x: Self.innerX, y: 302, width: Self.innerWidth, height: 38)
            frames[.signIn] = CGRect(x: Self.innerX, y: 370, width: Self.innerWidth, height: 38)
            frames[.createAccount] = CGRect(x: x + 180, y: 452, width: 132, height: 20)
        case .authorize:
            frames[.cancel] = CGRect(x: x, y: 368, width: half, height: 38)
            frames[.authorize] = CGRect(x: x + half + 16, y: 368, width: half, height: 38)
        case .signedIn:
            break
        case .confirm:
            frames[.deny] = CGRect(x: x, y: 352, width: half, height: 38)
            frames[.allow] = CGRect(x: x + half + 16, y: 352, width: half, height: 38)
        case .code:
            frames[.code] = CGRect(x: x, y: 180, width: width, height: 76)
            frames[.copyCode] = CGRect(x: x, y: 272, width: width, height: 38)
        case .cancelled:
            frames[.startOver] = CGRect(x: (Self.windowSize.width - 160) / 2, y: 260, width: 160, height: 38)
        }
        let slot: CGFloat = 72
        let linksX = (Self.windowSize.width - slot * CGFloat(Self.footerLinks.count)) / 2
        for index in Self.footerLinks.indices {
            frames[.footerLink(index)] = CGRect(
                x: linksX + CGFloat(index) * slot, y: Self.footerY + 22, width: slot, height: 18)
        }
        return Layout(frames: frames, contentHeight: Self.footerY + 84)
    }
}

/// Wraps a value that equality ignores.
struct Untracked<Value: Sendable>: Equatable, Sendable {
    var value: Value

    init(_ value: Value) { self.value = value }

    static func == (lhs: Untracked, rhs: Untracked) -> Bool { true }
}
