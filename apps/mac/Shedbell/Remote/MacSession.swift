import AppKit
import OSLog

/// One session window's connection to a request on another machine: streams its screen, carries
/// mouse and keyboard back, and resolves or declines the request.
@MainActor
final class MacSession: ObservableObject {
    enum Phase: Equatable {
        case connecting
        case live
        /// Can reconnect.
        case disconnected(String)
        /// The machine answered but can't stream (permission missing, screen locked, window gone).
        case needsAttention(String)
        /// The request is no longer pending; nothing to reconnect to.
        case ended(String)
        case closed
    }

    @Published private(set) var phase: Phase = .connecting
    @Published private(set) var request: HelpRequest
    @Published private(set) var playout: PlayoutBuffer?
    /// A frame is on screen (it stays up while a dropped connection comes back).
    @Published private(set) var hasVideo = false
    /// Live, but nothing arrives from the other machine right now: the picture is old.
    @Published private(set) var isQuiet = false
    @Published private(set) var isFinishing = false
    @Published var actionError: String?
    /// Text copied on the other machine and put on this Mac's clipboard, briefly shown.
    @Published private(set) var copiedNotice: String?

    let shed: ShedClient
    var key: RequestKey { RequestKey(shed: shed.id, request: request.id) }
    var isRemote: Bool { request.isRemote }
    /// Asked to close the window (after Done, Can't fix or Disconnect).
    var onFinished: () -> Void = {}
    /// The video's area in this window, in points. The shed shapes the request's window to it, so
    /// a page lays out for this window instead of for a phone.
    var viewport: CGSize?
    /// Pixels per point of the display it is on.
    var density: CGFloat = 2
    /// The viewport the current connection gave the shed, which its window is shaped to.
    private var shapedViewport: CGSize?

    private var transport: SessionTransport?
    private var connectTask: Task<Void, Never>?
    private var generation = 0
    private var started = false
    private var finished = false
    /// Drops reconnect on their own; the Reconnect card only shows once these have all failed.
    private var retries = RetryBudget()
    private var retryTask: Task<Void, Never>?
    /// Another device opened a session on that machine; only the human reconnects.
    private var takenOver = false
    private let log = Logger(subsystem: "com.shedbell.mac", category: "session")

    init(shed: ShedClient, request: HelpRequest) {
        self.shed = shed
        self.request = request
    }

    // MARK: - Lifecycle

    func start() {
        guard !started else { return }
        started = true
        connect()
        Task { await refreshRequest() }
    }

    /// A fresh connection, asked for by the human: retries start over.
    func connect() {
        retries.reset()
        takenOver = false
        open(keepingVideo: false)
    }

    /// The window settled at a new size. It shapes the next connection; a big change from what
    /// the shed last got reconnects now so the page lays out again.
    func resize(to area: CGSize) {
        viewport = area
        reshapeIfNeeded()
    }

    /// Connects again so the shed fits its window to `viewport`, keeping the last frame up
    /// meanwhile. While connecting this waits: it runs again once the session is live. Remote
    /// sessions show the whole screen, which has no shape.
    private func reshapeIfNeeded() {
        guard !isRemote, phase == .live, let viewport else { return }
        let shaped = shapedViewport ?? .zero
        guard abs(viewport.width - shaped.width) > 80 || abs(viewport.height - shaped.height) > 80 else { return }
        retries.reset()
        open(keepingVideo: true)
    }

    private func open(keepingVideo: Bool) {
        if case .ended = phase { return }
        teardown()
        generation += 1
        let attempt = generation
        phase = .connecting
        if !keepingVideo { hasVideo = false }
        let playout = PlayoutBuffer()
        self.playout = playout
        let transport = WebRTCTransport(
            client: shed, requestID: request.id,
            viewport: viewport.map { Viewport(size: $0, density: density) })
        shapedViewport = viewport
        self.transport = transport
        connectTask = Task { [weak self] in
            await self?.run(attempt: attempt, transport: transport, playout: playout)
        }
    }

    /// The window closed. A remote session ends with it; an agent's request stays pending.
    func windowClosed() {
        generation += 1
        transport?.send(.bye)
        teardown()
        if isRemote, !finished, phase != .closed, !isEnded {
            let shed = shed, id = request.id
            Task { try? await shed.resolve(requestID: id, note: nil, answer: nil) }
        }
        phase = .closed
    }

    func didShowFirstFrame() {
        hasVideo = true
        retries.streamUp()
        if phase == .connecting {
            phase = .live
            reshapeIfNeeded()
        }
    }

    /// The connection dropped or couldn't be set up: try again quietly, a few times, before
    /// asking the human.
    private func connectionLost(_ message: String) {
        teardown()
        if isEnded || phase == .closed || finished { return }
        guard let delay = retries.nextDelay() else {
            phase = .disconnected(message)
            return
        }
        phase = .connecting
        let attempt = generation
        retryTask = Task { [weak self] in
            try? await Task.sleep(for: delay)
            guard !Task.isCancelled, let self, attempt == self.generation, self.phase == .connecting else { return }
            self.open(keepingVideo: true)
        }
    }

    private var isEnded: Bool {
        if case .ended = phase { return true }
        return false
    }

    // MARK: - Input

    func send(_ event: InputEvent) {
        switch event {
        case .pointer(.move, _, _), .scroll: break
        default: playout?.hurry()
        }
        transport?.send(event)
    }

    /// ⌘V: this Mac's clipboard is pasted on the other machine.
    func pasteLocalClipboard() {
        guard let text = NSPasteboard.general.string(forType: .string), !text.isEmpty else { return }
        send(.paste(text))
    }

    // MARK: - Windows on the other machine

    func windows() async -> [ShedWindow] {
        (try? await shed.windows(requestID: request.id)) ?? []
    }

    func show(windowID: UInt32?) {
        Task {
            do {
                try await shed.setTarget(requestID: request.id, windowID: windowID)
            } catch {
                actionError = error.localizedDescription
            }
        }
    }

    // MARK: - Resolve / decline

    func resolve(answer: String = "") {
        let trimmed = answer.trimmingCharacters(in: .whitespacesAndNewlines)
        finish { [shed, request] in
            try await shed.resolve(requestID: request.id, note: nil, answer: trimmed.isEmpty ? nil : trimmed)
        }
    }

    func decline() {
        finish { [shed, request] in try await shed.decline(requestID: request.id, note: nil) }
    }

    private func finish(_ action: @escaping @Sendable () async throws -> Void) {
        guard !isFinishing, !finished else { return }
        isFinishing = true
        Task {
            defer { isFinishing = false }
            do {
                try await action()
                finished = true
                generation += 1
                teardown()
                onFinished()
            } catch {
                actionError = error.localizedDescription
            }
        }
    }

    // MARK: - Connection

    private func run(attempt: Int, transport: SessionTransport, playout: PlayoutBuffer) async {
        let onEvent: @Sendable (StreamEvent) -> Void = { [weak self] event in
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
            phase = .ended(isRemote ? "This remote session has ended." : "This request no longer exists.")
        } catch ShedError.server(422, let message?) {
            guard attempt == generation else { return }
            teardown()
            phase = .needsAttention(message)
            await refreshRequest()
        } catch {
            guard attempt == generation else { return }
            let detail = (error as? StreamSetupError)?.detail ?? error.localizedDescription
            log.error("connect failed: \(detail, privacy: .public)")
            connectionLost(error.localizedDescription)
            await refreshRequest()
        }
    }

    private func handle(_ event: StreamEvent, attempt: Int) {
        guard attempt == generation else { return }
        switch event {
        case .connected:
            retries.streamUp()
            phase = .live
            reshapeIfNeeded()
        case .quiet(let quiet):
            isQuiet = quiet
        case .inputReady, .focus, .filled, .clipboardTooLong:
            break
        case .passkey:
            break // Sheds only ask apps that sent `.passkeys`; only the iPhone answers them.
        case .clipboard:
            Task { await takeCopiedText() }
        case .notice(let text):
            actionError = text
        case .ended(let reason):
            log.info("machine ended the session: \(reason, privacy: .public)")
            takenOver = reason == "replaced"
            sessionEnded()
        case .disconnected("closed"):
            // The connection was closed on purpose, not lost: nothing to retry.
            sessionEnded()
        case .disconnected(let detail):
            log.info("disconnected: \(detail, privacy: .public)")
            connectionLost("Connection lost.")
            Task { await refreshRequest() }
        }
    }

    /// The other machine ended the session on purpose: no quiet retries. The request may be
    /// closed too.
    private func sessionEnded() {
        generation += 1
        teardown()
        if isEnded || phase == .closed || finished { return }
        phase = .disconnected(takenOver ? "Opened on another device." : "The session ended.")
        Task { await refreshRequest() }
    }

    /// Copying on the other machine copies here too.
    private func takeCopiedText() async {
        guard let text = try? await shed.clipboard(requestID: request.id), !text.isEmpty else { return }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        copiedNotice = "Copied from \(shed.displayName)"
        try? await Task.sleep(for: .seconds(2))
        copiedNotice = nil
    }

    private func teardown() {
        isQuiet = false
        retryTask?.cancel()
        retryTask = nil
        connectTask?.cancel()
        connectTask = nil
        transport?.close()
        transport = nil
    }

    /// Loads the request; ends the session if it was handled elsewhere.
    private func refreshRequest() async {
        guard let latest = try? await shed.request(id: request.id) else { return }
        request = latest
        let message: String? = switch latest.status {
        case .pending, .unknown: nil
        case _ where latest.isRemote: takenOver ? "Opened on another device." : "This remote session has ended."
        case .resolved: "This request was marked as done."
        case .declined: "This request was declined."
        case .cancelled where latest.expired: "This request has expired. The agent asks again if it still needs you."
        case .cancelled: "The agent no longer needs help with this."
        }
        guard let message, !finished else { return }
        generation += 1
        teardown()
        phase = .ended(message)
    }
}
