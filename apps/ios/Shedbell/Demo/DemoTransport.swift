import Foundation

/// Shows a demo request's simulated window through the real session path: input events drive a
/// `DemoPage` instead of crossing a data channel, and each change is drawn on a background queue
/// into a pixel buffer that goes into the session's `PlayoutBuffer`, like a decoded video frame.
/// Frames are only drawn when something changed, as with a real shed's encoder.
@MainActor
final class DemoTransport: SessionTransport {
    private let shed: DemoShed
    private let requestID: String
    private var page: DemoPage
    private var painter: DemoPainter?
    private var onEvent: (@Sendable (StreamEvent) -> Void)?
    private var blink: Timer?
    private var caretVisible = true
    private var closed = false
    private var reportedFocus: ShedFocus?

    /// A real shed takes a moment to start capturing; keep the "Connecting" beat.
    static let connectDelay: Duration = .milliseconds(450)
    private static let blinkInterval: TimeInterval = 0.53

    init(shed: DemoShed, requestID: String) {
        self.shed = shed
        self.requestID = requestID
        page = shed.page(for: requestID)
    }

    func open(playout: PlayoutBuffer, onEvent: @escaping @Sendable (StreamEvent) -> Void) async throws {
        // Like the shed: an unknown or closed request has no window.
        let request = try await shed.request(id: requestID)
        guard request.status == .pending else { throw ShedError.server(status: 409, message: "request is not pending") }
        try await Task.sleep(for: Self.connectDelay)
        guard !closed, !Task.isCancelled else { throw CancellationError() }
        self.onEvent = onEvent
        painter = DemoPainter(playout: playout)
        onEvent(.connected)
        onEvent(.inputReady)
        reportFocus()
        redraw()
        let timer = Timer(timeInterval: Self.blinkInterval, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.blinkCaret() }
        }
        RunLoop.main.add(timer, forMode: .common)
        blink = timer
    }

    func send(_ event: InputEvent) {
        guard !closed, painter != nil else { return }
        // Like the shed: a saved login is typed only into the kind of field it is for.
        if case .login(let user, let password, _) = event {
            // Like the shed: username, Tab, then the password if the next field takes one.
            switch focus.field {
            case .password: send(.fill(password, .password))
            case .text:
                send(.text(user))
                send(.key(.tab))
                if focus.field == .password { send(.text(password)) }
                onEvent?(.filled(password: focus.field == .password))
            case nil: onEvent?(.notice("Not typed: no username or password field has focus. Tap the field first."))
            }
            return
        }
        if case .fill(_, let field) = event, focus.field != field {
            onEvent?(.notice(field == .password
                ? "Not typed: the field with focus isn't a password field. Tap the password field first."
                : "Not typed: no text field has focus. Tap the username field first."))
            return
        }
        let before = page
        if case .copied(let text) = page.handle(event) {
            shed.copy(text, for: requestID)
            onEvent?(.clipboard(length: text.count))
        }
        guard page != before else { return }
        shed.store(page, for: requestID)
        reportFocus()
        // Typing and clicks show the caret right away, as in a browser.
        caretVisible = true
        redraw()
    }

    func close() {
        guard !closed else { return }
        closed = true
        blink?.invalidate()
        blink = nil
        painter = nil
        onEvent = nil
        shed.store(page, for: requestID)
    }

    private var focus: ShedFocus {
        #if DEBUG
        if UserDefaults.standard.bool(forKey: "mockOnePassword"), requestID == DemoShed.signInID {
            let target = AutofillTarget(site: "login.example.com", window: 42)
            let field: ShedFocus.Field? = page.focusedField == .emailField ? .text : nil
            return ShedFocus(field: field, site: field == nil ? nil : target.site, loginTarget: target, onePassword: target)
        }
        #endif
        return switch page.focusedField {
        case .passwordField: ShedFocus(field: .password, site: "example.com")
        case .emailField: ShedFocus(field: .text, site: "example.com")
        default: ShedFocus()
        }
    }

    private func reportFocus() {
        let now = focus
        guard now != reportedFocus else { return }
        reportedFocus = now
        onEvent?(.focus(now))
    }

    private func blinkCaret() {
        guard page.focusedField != nil else { return }
        caretVisible.toggle()
        redraw()
    }

    private func redraw() {
        painter?.draw(page, caretVisible: caretVisible)
    }
}

/// Renders off the main thread, newest state only: while a frame is being drawn, later changes
/// collapse into one follow-up frame, so a fast scroll never queues up work.
final class DemoPainter: @unchecked Sendable {
    private let queue = DispatchQueue(label: "com.shedbell.demo.render", qos: .userInteractive)
    private let lock = NSLock()
    private let playout: PlayoutBuffer
    /// Only touched on `queue`.
    private let renderer = DemoRenderer()
    private var pending: (page: DemoPage, caretVisible: Bool)?
    private var busy = false

    init(playout: PlayoutBuffer) {
        self.playout = playout
    }

    func draw(_ page: DemoPage, caretVisible: Bool) {
        let start = lock.withLock {
            pending = (page, caretVisible)
            guard !busy else { return false }
            busy = true
            return true
        }
        guard start else { return }
        queue.async { [self] in drain() }
    }

    private func drain() {
        while let job = next() {
            guard let pixelBuffer = renderer.render(job.page, caretVisible: job.caretVisible) else { continue }
            let now = WallClock.nowMs()
            // Marked as a keyframe so the playout buffer doesn't treat it as network transit:
            // local frames are due immediately.
            playout.push(DecodedFrame(
                pixelBuffer: pixelBuffer, rtpMs: now, receivedMs: now, keyframe: true, decodedMs: now))
        }
    }

    private func next() -> (page: DemoPage, caretVisible: Bool)? {
        lock.withLock {
            let job = pending
            pending = nil
            if job == nil { busy = false }
            return job
        }
    }
}
