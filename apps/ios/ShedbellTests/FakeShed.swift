import Foundation
@testable import Shedbell

/// A shed for tests: canned requests, or a failure, after an optional delay. Records outcomes.
final class FakeShed: ShedService, @unchecked Sendable {
    let id: String
    let displayName: String

    private let lock = NSLock()
    private var requests: [HelpRequest]
    private var failure: ShedError?
    private var refusal: ShedError?
    private var delay: Duration
    private var _resolved: [String] = []
    private var _declined: [String] = []
    private var _sudo: SudoRequest?
    private var _sudoAnswers: [PasskeyAnswer] = []
    private var _finishAttempts = 0
    private var _finishFailures: [ShedError] = []
    private var _remoteStarts = 0
    private var _lookups = 0
    private var _stream: [StreamEvent]?
    private var _opens = 0
    private var _copied: String?
    private var _sent: [String] = []
    private var _reports: [Data] = []
    private var _emit: (@Sendable (StreamEvent) -> Void)?
    private let onInbox: (@Sendable (UInt64?) async throws -> InboxSnapshot)?
    private let onLookup: (@Sendable () -> Void)?

    init(
        _ id: String, name: String? = nil, requests: [HelpRequest] = [], failure: ShedError? = nil,
        delay: Duration = .zero, onInbox: (@Sendable (UInt64?) async throws -> InboxSnapshot)? = nil,
        onLookup: (@Sendable () -> Void)? = nil
    ) {
        self.onInbox = onInbox
        self.onLookup = onLookup
        self.id = id
        displayName = name ?? id
        self.requests = requests
        self.failure = failure
        self.delay = delay
    }

    var resolved: [String] { lock.withLock { _resolved } }
    var declined: [String] { lock.withLock { _declined } }
    var sudoAnswers: [PasskeyAnswer] { lock.withLock { _sudoAnswers } }

    /// A command waits for root, or the setup of its key.
    func sudo(_ request: SudoRequest) {
        lock.withLock { _sudo = request }
    }

    /// How often Done / Can't fix was sent, failures included.
    var finishAttempts: Int { lock.withLock { _finishAttempts } }
    var lookups: Int { lock.withLock { _lookups } }
    var remoteStarts: Int { lock.withLock { _remoteStarts } }

    func fail(with error: ShedError?) {
        lock.withLock { failure = error }
    }

    /// The shed answers, but opens no session.
    func refuse(with error: ShedError?) {
        lock.withLock { refusal = error }
    }

    /// The shed knows these from now on.
    func set(_ requests: [HelpRequest]) {
        lock.withLock { self.requests = requests }
    }

    /// The next Done / Can't fix fail like this, one error each; after that they get through.
    func failFinishes(with errors: ShedError...) {
        lock.withLock { _finishFailures = errors }
    }

    /// Session connections open and then deliver `events`.
    func stream(_ events: [StreamEvent]) {
        lock.withLock { _stream = events }
    }

    /// Session connections opened so far.
    var opens: Int { lock.withLock { _opens } }

    /// How sessions ran, as sent.
    var reports: [SessionJournal.Report] {
        lock.withLock { _reports }.compactMap { try? JSONDecoder().decode(SessionJournal.Report.self, from: $0) }
    }

    /// Someone copied `text` on the shed.
    func copy(_ text: String) {
        lock.withLock { _copied = text }
        emit(.clipboard(length: text.count))
    }

    /// The open session delivers another event.
    func emit(_ event: StreamEvent) {
        lock.withLock { _emit }?(event)
    }

    /// Input messages the session sent, as JSON.
    var sent: [String] { lock.withLock { _sent } }

    fileprivate func received(_ event: InputEvent) {
        lock.withLock { _sent.append(event.json ?? "") }
    }

    fileprivate func opened(_ emit: @escaping @Sendable (StreamEvent) -> Void) -> [StreamEvent]? {
        lock.withLock {
            _emit = emit
            _opens += 1
            return refusal == nil ? _stream : nil
        }
    }

    /// Session connections that don't open fail like everything else.
    fileprivate var failing: ShedError? { lock.withLock { failure ?? refusal } }

    private func answer() async throws -> [HelpRequest] {
        let (delay, failure, requests) = lock.withLock { (self.delay, self.failure, self.requests) }
        if delay > .zero { try await Task.sleep(for: delay) }
        if let failure { throw failure }
        return requests
    }

    func inbox(after revision: UInt64?) async throws -> InboxSnapshot {
        if let onInbox { return try await onInbox(revision) }
        return InboxSnapshot(requests: try await answer())
    }

    func request(id: String) async throws -> HelpRequest {
        lock.withLock { _lookups += 1 }
        onLookup?()
        guard let request = try await answer().first(where: { $0.id == id }) else { throw ShedError.notFound }
        return request
    }

    func resolve(requestID: String, note: String?, answer: String?) async throws {
        try await attemptFinish()
        lock.withLock { _resolved.append(requestID) }
    }

    func decline(requestID: String, note: String?) async throws {
        try await attemptFinish()
        lock.withLock { _declined.append(requestID) }
    }

    private func attemptFinish() async throws {
        let failure = lock.withLock {
            _finishAttempts += 1
            return _finishFailures.isEmpty ? nil : _finishFailures.removeFirst()
        }
        if let failure { throw failure }
        _ = try await answer()
    }

    func sudo(requestID: String) async throws -> SudoRequest {
        try lock.withLock {
            guard let _sudo else { throw failure ?? .notFound }
            return _sudo
        }
    }

    func answerSudo(requestID: String, _ answer: PasskeyAnswer) async throws {
        try lock.withLock {
            if let failure { throw failure }
            _sudoAnswers.append(answer)
        }
    }

    func clipboard(requestID: String) async throws -> String? {
        let (copied, failure) = lock.withLock { (_copied, self.failure) }
        if let failure { throw failure }
        return copied
    }
    func windows(requestID: String) async throws -> [ShedWindow] { [] }
    func setTarget(requestID: String, windowID: UInt32?) async throws {}

    func report(requestID: String, json: Data) async throws {
        try lock.withLock {
            if let failure { throw failure }
            _reports.append(json)
        }
    }

    /// A remote request (`r_remote_<n>`), which `request(id:)` then knows.
    func startRemote(device: String) async throws -> HelpRequest {
        _ = try await answer()
        return lock.withLock {
            _remoteStarts += 1
            let request = HelpRequest(
                id: "r_remote_\(_remoteStarts)", kind: .remote, status: .pending, reason: "Remote session",
                app: "Screen", agent: device)
            requests.append(request)
            return request
        }
    }

    @MainActor private(set) var viewports: [Viewport] = []

    @MainActor func makeTransport(requestID: String, viewport: Viewport?) -> SessionTransport {
        if let viewport { viewports.append(viewport) }
        return FakeTransport(shed: self)
    }
}

@MainActor
private final class FakeTransport: SessionTransport {
    let shed: FakeShed

    init(shed: FakeShed) {
        self.shed = shed
    }

    func open(playout: PlayoutBuffer, onEvent: @escaping @Sendable (StreamEvent) -> Void) async throws {
        guard let events = shed.opened(onEvent) else { throw shed.failing ?? ShedError.unreachable }
        events.forEach(onEvent)
    }

    func send(_ event: InputEvent) { shed.received(event) }
    func close() {}
}

func pending(_ id: String, at seconds: TimeInterval, screenLocked: Bool = false) -> HelpRequest {
    HelpRequest(
        id: id, status: .pending, reason: id, createdAt: Date(timeIntervalSince1970: seconds), screenLocked: screenLocked)
}

func closed(
    _ id: String, at seconds: TimeInterval, status: HelpRequest.Status = .resolved, expired: Bool = false
) -> HelpRequest {
    HelpRequest(
        id: id, status: status, reason: id, createdAt: Date(timeIntervalSince1970: seconds - 60),
        updatedAt: Date(timeIntervalSince1970: seconds), expired: expired)
}
