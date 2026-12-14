import OSLog
import SwiftUI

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
        /// someone has to fix that on the Mac, then try again.
        case shedNeedsAttention(String)
        /// The request is no longer pending; nothing to reconnect to.
        case ended(String)
        /// The user left.
        case closed
    }

    @Published private(set) var phase: Phase = .connecting
    @Published private(set) var request: HelpRequest?
    /// A frame from the current connection is on screen.
    @Published private(set) var hasVideo = false
    @Published private(set) var playout: PlayoutBuffer?
    @Published private(set) var isFinishing = false
    /// Set once Done / Can't fix went through.
    @Published private(set) var isFinished = false
    @Published var actionError: String?
    /// Length of text the human just copied on the shed, until it's used. Never the text itself.
    @Published private(set) var copiedTextLength: Int?
    /// What the login button offers (a login field has focus on the shed), if anything.
    var loginOffer: LoginFill.Offer? { loginFill.offer }
    private(set) lazy var loginFill = LoginFill { [weak self] in self?.send($0) }

    let requestID: String
    /// The shed the request is on: the session, its clipboard and windows, and the outcome go there.
    let shed: any ShedService
    /// Set when launched with `-diagnostics YES` (benchmarks).
    private(set) var diagnostics: Diagnostics?
    private var transport: SessionTransport?
    private var connectTask: Task<Void, Never>?
    /// Bumped per connection attempt; events from older attempts are ignored.
    private var generation = 0
    private var started = false
    private let log = Logger(subsystem: "com.shedbell.app", category: "session")

    init(route: SessionRoute, shed: any ShedService) {
        requestID = route.id
        request = route.request
        self.shed = shed
    }

    var key: RequestKey { RequestKey(shed: shed.id, request: requestID) }

    // MARK: - Lifecycle

    func start() {
        guard !started else { return }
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
        Task { await refreshRequest() }
    }

    func connect() {
        if case .ended = phase { return }
        teardown()
        generation += 1
        let attempt = generation
        phase = .connecting
        hasVideo = false
        let playout = PlayoutBuffer()
        self.playout = playout
        let transport = shed.makeTransport(requestID: requestID)
        self.transport = transport
        connectTask = Task { [weak self] in
            await self?.runConnect(attempt: attempt, transport: transport, playout: playout)
        }
    }

    /// Leaving the session. Frees the receive core (off the main thread).
    func stop() {
        diagnostics?.stop()
        generation += 1
        teardown()
        if case .ended = phase { return }
        phase = .closed
    }

    func scenePhaseChanged(_ scenePhase: ScenePhase) {
        switch scenePhase {
        case .background:
            guard phase == .live || phase == .connecting else { return }
            // iOS suspends us shortly anyway; release the shed's stream cleanly.
            generation += 1
            teardown()
            phase = .disconnected("Paused while Shedbell was in the background.")
        case .active:
            guard case .disconnected = phase else { return }
            connect()
        default:
            break
        }
    }

    func didShowFirstFrame() {
        hasVideo = true
        if phase == .connecting { phase = .live }
    }

    // MARK: - Input

    func send(_ event: InputEvent) {
        transport?.send(event)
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

    private func runConnect(attempt: Int, transport: SessionTransport, playout: PlayoutBuffer) async {
        let onEvent: @Sendable (StreamEvent) -> Void = { [weak self] event in
            // Called on the receive thread: hop to main, in order.
            DispatchQueue.main.async {
                MainActor.assumeIsolated { self?.handle(event, attempt: attempt) }
            }
        }
        do {
            try await transport.open(playout: playout, onEvent: onEvent)
        } catch is CancellationError {
        } catch ShedError.notFound {
            guard attempt == generation else { return }
            teardown()
            phase = .ended("This request no longer exists.")
        } catch ShedError.unreachable {
            guard attempt == generation else { return }
            teardown()
            // Often this iPhone's Tailscale, not the Mac: say which.
            phase = .disconnected(await ShedReachability.explain(.unreachable, shedName: shed.displayName))
            await refreshRequest()
        } catch ShedError.server(422, let message?) {
            guard attempt == generation else { return }
            log.error("shed can't stream: \(message, privacy: .public)")
            teardown()
            phase = .shedNeedsAttention(message)
            await refreshRequest()
        } catch {
            guard attempt == generation else { return }
            let detail = (error as? StreamSetupError)?.detail ?? error.localizedDescription
            log.error("connect failed: \(detail, privacy: .public)")
            teardown()
            phase = .disconnected(error.localizedDescription)
            await refreshRequest()
        }
    }

    private func handle(_ event: StreamEvent, attempt: Int) {
        guard attempt == generation else { return }
        switch event {
        case .connected:
            phase = .live
        case .inputReady:
            break
        case .clipboard(let length):
            copiedTextLength = length
        case .focus(let focus):
            loginFill.shedFocusChanged(focus)
        case .filled(let password):
            loginFill.shedFilled(password: password)
        case .notice(let text):
            actionError = text
        case .disconnected(let detail):
            log.info("disconnected: \(detail, privacy: .public)")
            teardown()
            if case .ended = phase { return }
            phase = .disconnected(Self.describeDisconnect(detail))
            Task { await refreshRequest() }
        }
    }

    private func teardown() {
        loginFill.reset()
        connectTask?.cancel()
        connectTask = nil
        transport?.close()
        transport = nil
    }

    /// Loads the request details; ends the session if the request was handled elsewhere.
    private func refreshRequest() async {
        guard let latest = try? await shed.request(id: requestID) else { return }
        request = latest
        let message: String? = switch latest.status {
        case .pending, .unknown: nil
        case .resolved: "This request was already marked as done."
        case .declined: "This request was already declined."
        case .cancelled: "The agent no longer needs help with this."
        }
        guard let message, !isFinished else { return }
        generation += 1
        teardown()
        phase = .ended(message)
    }

    private static func describeDisconnect(_ detail: String) -> String {
        if detail == "closed" { return "The session ended." }
        if detail.hasPrefix("setup failed") { return "Couldn't set up the connection." }
        if detail.hasPrefix("bad answer") || detail.hasPrefix("answer rejected") {
            return "The shed's answer didn't match this app."
        }
        return "Connection lost."
    }
}
