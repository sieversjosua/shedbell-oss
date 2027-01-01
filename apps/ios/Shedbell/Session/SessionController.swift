import OSLog
import SwiftUI

/// What became of a copy on the shed. Never the text: it may be a password.
struct CopyNotice: Equatable, Identifiable {
    let id = UUID()
    let text: String
    let succeeded: Bool
}

/// One help session: connects a transport to the shed's window, tracks connection state, sends
/// input, and resolves or declines the request.
@MainActor
final class SessionController: ObservableObject {
    enum Phase: Equatable {
        case connecting
        case live
        /// Can reconnect.
        case disconnected(String)
        /// The shed answered but can't stream yet (permission missing, screen locked, window gone);
        /// someone has to fix that on the shed, then try again.
        case shedNeedsAttention(String)
        /// The request is no longer pending; nothing to reconnect to.
        case ended(String)
        /// The user left.
        case closed
    }

    @Published private(set) var phase: Phase = .connecting {
        didSet { if phase != .connecting { stopWatching() } }
    }
    /// Why the shed doesn't answer, in words, while `phase` is `.connecting`. The session opens by
    /// itself once it does.
    @Published private(set) var unreachable: String?
    @Published private(set) var request: HelpRequest?
    /// The shed's screen is locked. The session opens by itself once someone unlocks it.
    var waitsForUnlock: Bool {
        if case .shedNeedsAttention = phase { request?.screenLocked == true } else { false }
    }
    /// The iPhone doesn't lock itself meanwhile. An unlock may take hours, though, and while the app
    /// asks for it the agent hears that the human is looking.
    var keepsPhoneAwake: Bool { phase != .closed && !waitsForUnlock }
    /// A frame from the current connection is on screen.
    @Published private(set) var hasVideo = false
    /// Live, but nothing arrives from the shed right now: the picture is old.
    @Published private(set) var isQuiet = false
    /// The picture on screen isn't what the shed shows now.
    var isStale: Bool { hasVideo && (isQuiet || phase == .connecting) }
    @Published private(set) var playout: PlayoutBuffer?
    @Published private(set) var isFinishing = false
    /// Set once Done / Can't fix went through.
    @Published private(set) var isFinished = false
    @Published var actionError: String?
    /// Length of text the human just copied on the shed, until it's used. Never the text itself.
    @Published private(set) var copiedTextLength: Int?
    /// Briefly shown after the human copied on the shed: the text is on this iPhone now, or why not.
    @Published private(set) var copyNotice: CopyNotice?
    /// What the login button offers (a login field has focus on the shed), if anything.
    var loginOffer: LoginFill.Offer? { loginFill.offer }
    private(set) lazy var loginFill = LoginFill(shedName: shed.displayName) { [weak self] in self?.send($0) }
    /// The passkey prompt open in the browser on the shed.
    private(set) lazy var passkeys = PasskeyPrompt(
        store: .shared, send: { [weak self] in self?.send(.passkey($0)) },
        onSaved: { [weak self] in self?.show(CopyNotice(text: "Passkey for \($0) saved", succeeded: true)) })

    let requestID: String
    /// The shed the request is on: the session, its clipboard and windows, and the outcome go there.
    let shed: any ShedService
    /// Set when launched with `-diagnostics YES` (benchmarks).
    private(set) var diagnostics: Diagnostics?
    private var journal: SessionJournal?
    private var transport: SessionTransport?
    private var connectTask: Task<Void, Never>?
    /// Bumped per connection attempt; events from older attempts are ignored.
    private var generation = 0
    /// When the current attempt began, for the log: how long opening takes, step by step.
    private var openedAt = ContinuousClock.now
    private var started = false
    private var viewport: Viewport?
    /// Connecting with the last session's canvas; this one's isn't laid out yet.
    private var viewportIsGuess = false
    /// Drops reconnect on their own; the Reconnect card only shows once these have all failed.
    private var retries = RetryBudget()
    private var retryTask: Task<Void, Never>?
    /// Tests give it their own time.
    var watch = ShedWatch()
    /// Tests take their time to find out.
    var explain: @MainActor (ShedError, String) async -> String = { await ShedReachability.explain($0, shedName: $1) }
    private var watchTask: Task<Void, Never>?
    private var unlockTask: Task<Void, Never>?
    /// How often a locked shed is asked whether it still is.
    static let unlockInterval: Duration = .seconds(2)
    /// Another device opened a session on this shed: only the human reconnects, not a return to
    /// the foreground, or the two devices take the stream from each other.
    private var takenOver = false
    /// When the human last did something that may copy on the shed. Only then does its clipboard come
    /// here: an agent copying something must not replace what this iPhone has on its own.
    private var copyIntent: ContinuousClock.Instant?
    /// After the copy key: says so if nothing got copied.
    private var copyCheck: Task<Void, Never>?
    private var copyNoticeTask: Task<Void, Never>?
    private let log = Logger(subsystem: "com.shedbell.app", category: "session")

    init(route: SessionRoute, shed: any ShedService) {
        requestID = route.id
        request = route.request
        self.shed = shed
    }

    deinit {
        watchTask?.cancel()
        unlockTask?.cancel()
    }

    var key: RequestKey { RequestKey(shed: shed.id, request: requestID) }

    /// Opened from the Machines list rather than by an agent: nothing to answer, only to leave.
    var isRemote: Bool { request?.isRemote == true }

    // MARK: - Lifecycle

    /// Connects before the session's screen is there, if this display has shown one before: its
    /// canvas is then the same size. `start` follows once the canvas is laid out.
    func startEarly() {
        guard !started, let viewport = CanvasMemory.viewport else { return }
        self.viewport = viewport
        viewportIsGuess = true
        begin()
    }

    func start(viewport: CGSize = .zero, displayScale: CGFloat = 3) {
        let guess = self.viewport
        // Keep the latest canvas size for reconnects without interrupting live input. A short
        // screen needs room for browser chrome and the actions below the password field.
        // The login fields and their keyboard cover part of it only for a moment.
        if viewport.width > 0, viewport.height > 0, !started || loginFill.picker == nil {
            let scale = max(1, 640 / viewport.height)
            self.viewport = Viewport(
                size: CGSize(width: (viewport.width * scale).rounded(), height: (viewport.height * scale).rounded()),
                density: displayScale / scale)
            CanvasMemory.viewport = self.viewport
        }
        let wrongGuess = viewportIsGuess && self.viewport != guess
        viewportIsGuess = false
        guard !started else {
            // The shed shaped its window to another canvas: again, while nobody uses it yet.
            if wrongGuess { connect() }
            return
        }
        begin()
    }

    private func begin() {
        started = true
        #if DEBUG
        if startMock() { return }
        #endif
        if Diagnostics.isEnabled, let client = shed as? ShedClient {
            let diagnostics = Diagnostics(client: client, requestID: requestID)
            diagnostics.start()
            self.diagnostics = diagnostics
        }
        connect()
    }

    /// A fresh connection, asked for by the human: retries start over.
    func connect() {
        retries.reset()
        takenOver = false
        open(keepingVideo: false)
    }

    /// `keepingVideo`: an automatic reconnect leaves the last frame up instead of a spinner.
    private func open(keepingVideo: Bool) {
        if case .ended = phase { return }
        teardown(reconnecting: keepingVideo)
        generation += 1
        let attempt = generation
        if journal == nil { journal = SessionJournal(shed: shed, requestID: requestID) }
        openedAt = .now
        log.info("opening \(ProcessInfo.processInfo.sinceLaunch.milliseconds) ms after the app started")
        phase = .connecting
        if !keepingVideo { hasVideo = false }
        let playout = PlayoutBuffer()
        self.playout = playout
        let transport = shed.makeTransport(requestID: requestID, viewport: viewport)
        self.transport = transport
        let onEvent: @Sendable (StreamEvent) -> Void = { [weak self] event in
            // Called on the receive thread: hop to main, in order.
            DispatchQueue.main.async {
                MainActor.assumeIsolated { self?.handle(event, attempt: attempt) }
            }
        }
        transport.prepare(playout: playout, onEvent: onEvent)
        connectTask = Task { [weak self] in
            await self?.runConnect(attempt: attempt) { try await transport.open(playout: playout, onEvent: onEvent) }
        }
        watchShed()
    }

    /// Next to the attempts, until the shed answers. Also loads the request's details.
    private func watchShed() {
        guard watchTask == nil else { return }
        watchTask = Task { [weak self, watch, explain, shed, requestID] in
            let answer = await watch.answer(about: requestID, from: shed) { error in
                let reason = await explain(error, shed.displayName)
                // Only while someone is there to take it back: no attempt starts until then.
                guard !Task.isCancelled, let self, self.watchTask != nil, self.unreachable != reason else { return }
                self.log.info("the shed doesn't answer: \(String(describing: error), privacy: .public)")
                self.unreachable = reason
            }
            guard !Task.isCancelled, let self, let answer else { return }
            self.shedAnswered(answer)
        }
    }

    private func stopWatching() {
        watchTask?.cancel()
        watchTask = nil
        if unreachable != nil { unreachable = nil }
    }

    private func shedAnswered(_ answer: ShedWatch.Answer) {
        if unreachable != nil { retries.reset() }
        stopWatching()
        if let request = answer.request { update(request) }
        // Back again: now, not after the rest of the backoff. An attempt under way may still get
        // through, and a second one would end its session.
        if answer.wasSilent, phase == .connecting, transport == nil { open(keepingVideo: true) }
    }

    /// Leaving the session. Frees the receive core (off the main thread).
    func stop() {
        diagnostics?.stop()
        generation += 1
        transport?.send(.bye)
        teardown()
        finishJournal()
        if case .ended = phase { return }
        phase = .closed
    }

    func scenePhaseChanged(_ scenePhase: ScenePhase) {
        switch scenePhase {
        case .background:
            guard phase == .live || phase == .connecting || waitsForUnlock else { return }
            // iOS suspends us shortly anyway; release the shed's stream cleanly.
            loginFill.leave()
            generation += 1
            teardown(reconnecting: true)
            finishJournal()
            phase = .disconnected("Paused while Shedbell was in the background.")
        case .active:
            guard case .disconnected = phase, !takenOver else { return }
            // The last picture stays up meanwhile: back from Messages, not starting over.
            retries.reset()
            open(keepingVideo: true)
        default:
            break
        }
    }

    func didShowFirstFrame() {
        logOpening("picture")
        hasVideo = true
        retries.streamUp()
        if phase == .connecting { phase = .live }
        if request == nil { loadRequest() }
    }

    /// From a push only the request's ID is known, and the picture can be here before the rest.
    private func loadRequest() {
        Task { [weak self, watch] in
            while let self, self.request == nil, self.phase == .live {
                await self.refreshRequest()
                if self.request == nil { try? await watch.sleep(ShedWatch.interval) }
            }
        }
    }

    /// The canvas of the last session on this display (an iPhone Duo has two, and either can be
    /// sideways), to connect before the next one is laid out.
    private enum CanvasMemory {
        private static var key: String {
            let screen = UIScreen.main.bounds.size
            return "canvas-\(Int(screen.width))x\(Int(screen.height))"
        }

        static func forget() { UserDefaults.standard.removeObject(forKey: key) }

        static var viewport: Viewport? {
            get {
                guard let saved = UserDefaults.standard.array(forKey: key) as? [Double], saved.count == 3 else { return nil }
                return Viewport(size: CGSize(width: saved[0], height: saved[1]), density: saved[2])
            }
            set {
                guard let newValue, newValue != viewport else { return }
                UserDefaults.standard.set([newValue.size.width, newValue.size.height, newValue.density].map(Double.init), forKey: key)
            }
        }
    }

    #if DEBUG
    static func forgetCanvas() { CanvasMemory.forget() }
    #endif

    private func logOpening(_ step: String) {
        let ms = (ContinuousClock.now - openedAt).milliseconds
        log.info("\(step, privacy: .public) after \(ms) ms")
        journal?.step(step, after: ms)
    }

    private func finishJournal() {
        journal?.finish()
        journal = nil
    }

    /// The connection dropped or couldn't be set up: try again quietly, a few times, before
    /// asking the human.
    private func connectionLost(_ message: String) {
        journal?.lost(message)
        teardown(reconnecting: true)
        if case .ended = phase { return }
        // `watchShed` opens the next one, once there is a shed to open it on.
        if unreachable != nil { return }
        guard let delay = retries.nextDelay() else {
            loginFill.cancelPicker()
            phase = .disconnected(message)
            return
        }
        phase = .connecting
        let attempt = generation
        retryTask = Task { [weak self] in
            try? await Task.sleep(for: delay)
            guard !Task.isCancelled, let self, attempt == self.generation, self.phase == .connecting,
                  self.unreachable == nil else { return }
            self.open(keepingVideo: true)
        }
    }

    // MARK: - Input

    func send(_ event: InputEvent) {
        switch event {
        case .pointer(.move, _, _), .scroll: playout?.steer()
        default: playout?.hurry()
        }
        transport?.send(event)
        if event.mayCopy { expectCopy(certain: event.isCopyKey) }
    }

    // MARK: - Resolve / decline

    /// What the user decided; the app model sends it after the undo window.
    @Published private(set) var outcome: PendingFinish.Outcome?

    func resolve(note: String = "", answer: String = "") {
        let clean = { (s: String) -> String? in
            let t = s.trimmingCharacters(in: .whitespacesAndNewlines)
            return t.isEmpty ? nil : t
        }
        conclude(.resolve(note: clean(note), answer: clean(answer)))
    }

    #if DEBUG
    /// Simulator screenshots: `-mockSession YES` shows a live session that asks for a code, with
    /// text "copied on the shed". No connection is made.
    private func startMock() -> Bool {
        guard UserDefaults.standard.bool(forKey: "mockSession") else { return false }
        let json = #"{"id":"r_mock","status":"pending","reason":"Claude Code needs you to sign in","app":"Safari","agent":"Claude Code","ask":"Paste the code shown after you approve (leave empty if no code appears)"}"#
        request = try? JSONDecoder().decode(HelpRequest.self, from: Data(json.utf8))
        phase = .live
        hasVideo = true
        copiedTextLength = 46
        return true
    }
    #endif

    // MARK: - Shed clipboard

    /// The text the human copied on the shed, or nil when nothing usable is copied.
    func copiedText() async throws -> String? {
        let text = try await shed.clipboard(requestID: requestID)
        copiedTextLength = nil
        return text
    }

    /// A page's Copy button may do some work before it copies.
    private static let copyWindow: Duration = .milliseconds(2500)
    /// The shed reports a copy within about half a second.
    private static let copyCheckAfter: Duration = .milliseconds(1800)

    private func expectCopy(certain: Bool) {
        guard phase == .live else { return }
        copyIntent = .now
        copyCheck?.cancel()
        copyCheck = nil
        guard certain else { return }
        copyCheck = Task { [weak self] in
            try? await Task.sleep(for: Self.copyCheckAfter)
            guard !Task.isCancelled else { return }
            self?.show(CopyNotice(text: "Nothing copied. Select text first.", succeeded: false))
        }
    }

    /// Copying on the shed copies here too, if the human did it.
    private func shedCopied(tooLong: Bool) {
        guard let intent = copyIntent, .now - intent < Self.copyWindow else { return }
        copyCheck?.cancel()
        copyCheck = nil
        guard !tooLong else {
            return show(CopyNotice(text: "Too long to copy to this iPhone.", succeeded: false))
        }
        Task {
            do {
                // Gone again or marked private meanwhile: nothing to say.
                guard let text = try await shed.clipboard(requestID: requestID), !text.isEmpty else { return }
                UIPasteboard.general.string = text
                show(CopyNotice(text: "Copied to this iPhone", succeeded: true))
            } catch {
                log.error("couldn't fetch the copied text: \(error.localizedDescription, privacy: .public)")
                show(CopyNotice(text: "Copied on \(shed.displayName), but not to this iPhone.", succeeded: false))
            }
        }
    }

    private func show(_ notice: CopyNotice) {
        copyNotice = notice
        UIAccessibility.post(notification: .announcement, argument: notice.text)
        copyNoticeTask?.cancel()
        copyNoticeTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(3))
            guard !Task.isCancelled else { return }
            self?.copyNotice = nil
        }
    }

    // MARK: - Window switching

    func windows() async throws -> [ShedWindow] {
        try await shed.windows(requestID: requestID)
    }

    /// Shows another window (nil: the whole screen) in the running session.
    func show(windowID: UInt32?) async {
        do {
            try await shed.setTarget(requestID: requestID, windowID: windowID)
        } catch {
            actionError = error.localizedDescription
        }
    }

    func decline(note: String) {
        let trimmed = note.trimmingCharacters(in: .whitespacesAndNewlines)
        conclude(.decline(note: trimmed.isEmpty ? nil : trimmed))
    }

    private func conclude(_ outcome: PendingFinish.Outcome) {
        guard !isFinished else { return }
        self.outcome = outcome
        stop()
        isFinished = true
    }

    // MARK: - Connection

    private func runConnect(attempt: Int, open: @MainActor () async throws -> Void) async {
        do {
            try await open()
        } catch is CancellationError {
        } catch ShedError.notFound {
            guard attempt == generation else { return }
            teardown()
            phase = .ended(isRemote ? "This remote session has ended." : "This request no longer exists.")
        } catch ShedError.unreachable {
            guard attempt == generation else { return }
            // Often this iPhone's Tailscale, not the shed: say which, if retrying doesn't help.
            let reason = await explain(.unreachable, shed.displayName)
            // Left meanwhile: trying again would never end.
            guard attempt == generation else { return }
            connectionLost(reason)
            await refreshRequest()
        } catch ShedError.server(422, let message?) {
            guard attempt == generation else { return }
            log.error("shed can't stream: \(message, privacy: .public)")
            teardown()
            phase = .shedNeedsAttention(message)
            await refreshRequest()
            if waitsForUnlock { openOnceUnlocked() }
        } catch {
            guard attempt == generation else { return }
            let detail = (error as? StreamSetupError)?.detail ?? error.localizedDescription
            log.error("connect failed: \(detail, privacy: .public)")
            connectionLost(error.localizedDescription)
            await refreshRequest()
        }
    }

    /// Until the shed is unlocked, the request is closed, or the human leaves (`teardown`).
    private func openOnceUnlocked() {
        unlockTask = Task { [weak self, watch] in
            while self?.waitsForUnlock == true {
                try? await watch.sleep(Self.unlockInterval)
                guard !Task.isCancelled else { return }
                await self?.refreshRequest()
            }
            guard !Task.isCancelled, let self, case .shedNeedsAttention = self.phase else { return }
            self.log.info("unlocked")
            self.connect()
        }
    }

    private func handle(_ event: StreamEvent, attempt: Int) {
        guard attempt == generation else { return }
        switch event {
        case .connected:
            logOpening("connected")
            retries.streamUp()
            phase = .live
        case .quiet(let quiet):
            isQuiet = quiet
            journal?.quiet(quiet)
        case .inputReady:
            transport?.send(.passkeys)
        case .passkey(let question):
            passkeys.shedAsks(question)
        case .clipboard(let length):
            copiedTextLength = length
            shedCopied(tooLong: false)
        case .clipboardTooLong:
            shedCopied(tooLong: true)
        case .focus(let focus):
            loginFill.shedFocusChanged(focus)
        case .filled(let password):
            loginFill.shedFilled(password: password)
        case .notice(let text):
            actionError = text
        case .ended(let reason):
            log.info("shed ended the session: \(reason, privacy: .public)")
            takenOver = reason == "replaced"
            sessionEnded()
        case .disconnected("closed"):
            // The connection was closed on purpose, not lost: nothing to retry.
            sessionEnded()
        case .disconnected(let detail):
            log.info("disconnected: \(detail, privacy: .public)")
            connectionLost(Self.describeDisconnect(detail))
            Task { await refreshRequest() }
        }
    }

    /// The shed ended the session on purpose: no quiet retries. The request may be closed too.
    private func sessionEnded() {
        generation += 1
        teardown()
        if case .ended = phase { return }
        phase = .disconnected(takenOver ? "Opened on another device." : "The session ended.")
        Task { await refreshRequest() }
    }

    /// `reconnecting`: by itself, soon; the human's choice of a login outlives it.
    private func teardown(reconnecting: Bool = false) {
        isQuiet = false
        if let playout { journal?.answered(playout.takeAnswers()) }
        copyIntent = nil
        copyCheck?.cancel()
        copyCheck = nil
        loginFill.reset(keepingPicker: reconnecting)
        passkeys.reset()
        retryTask?.cancel()
        retryTask = nil
        unlockTask?.cancel()
        unlockTask = nil
        connectTask?.cancel()
        connectTask = nil
        transport?.close()
        transport = nil
    }

    /// Loads the request details; ends the session if the request was handled elsewhere.
    private func refreshRequest() async {
        guard let latest = try? await shed.request(id: requestID) else { return }
        update(latest)
    }

    private func update(_ latest: HelpRequest) {
        request = latest
        let message: String? = switch latest.status {
        case .pending, .unknown: nil
        // Remote sessions close when the phone leaves, or after two idle minutes on the shed.
        case _ where latest.isRemote: takenOver ? "Opened on another device." : "This remote session has ended."
        case .resolved: "This request was already marked as done."
        case .declined: "This request was already declined."
        case .cancelled where latest.expired: "This request has expired. The agent asks again if it still needs you."
        case .cancelled: "The agent no longer needs help with this."
        }
        guard let message, !isFinished else { return }
        generation += 1
        teardown()
        phase = .ended(message)
    }

    private static func describeDisconnect(_ detail: String) -> String {
        if detail.hasPrefix("setup failed") { return "Couldn't set up the connection." }
        if detail == "connect timeout" { return "The shed answered, but its video stream never arrived." }
        if detail.hasPrefix("bad answer") || detail.hasPrefix("answer rejected") {
            return "The shed's answer didn't match this app."
        }
        return "Connection lost."
    }
}
