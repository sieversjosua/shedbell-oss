import Foundation
@testable import Shedbell

/// A shed for tests: canned requests, or a failure, after an optional delay. Records outcomes.
final class FakeShed: ShedService, @unchecked Sendable {
    let id: String
    let displayName: String

    private let lock = NSLock()
    private var requests: [HelpRequest]
    private var failure: ShedError?
    private var delay: Duration
    private var _resolved: [String] = []
    private var _lookups = 0
    private let onInbox: (@Sendable (UInt64?) async throws -> InboxSnapshot)?

    init(
        _ id: String, name: String? = nil, requests: [HelpRequest] = [], failure: ShedError? = nil,
        delay: Duration = .zero, onInbox: (@Sendable (UInt64?) async throws -> InboxSnapshot)? = nil
    ) {
        self.onInbox = onInbox
        self.id = id
        displayName = name ?? id
        self.requests = requests
        self.failure = failure
        self.delay = delay
    }

    var resolved: [String] { lock.withLock { _resolved } }
    var lookups: Int { lock.withLock { _lookups } }

    func fail(with error: ShedError?) {
        lock.withLock { failure = error }
    }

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
        guard let request = try await answer().first(where: { $0.id == id }) else { throw ShedError.notFound }
        return request
    }

    func resolve(requestID: String, note: String?, answer: String?) async throws {
        _ = try await self.answer()
        lock.withLock { _resolved.append(requestID) }
    }

    func decline(requestID: String, note: String?) async throws {}
    func clipboard(requestID: String) async throws -> String? { nil }
    func windows(requestID: String) async throws -> [ShedWindow] { [] }
    func setTarget(requestID: String, windowID: UInt32?) async throws {}

    @MainActor func makeTransport(requestID: String) -> SessionTransport { NoTransport() }
}

@MainActor
private final class NoTransport: SessionTransport {
    func open(playout: PlayoutBuffer, onEvent: @escaping @Sendable (StreamEvent) -> Void) async throws {
        throw ShedError.unreachable
    }

    func send(_ event: InputEvent) {}
    func close() {}
}

func pending(_ id: String, at seconds: TimeInterval) -> HelpRequest {
    HelpRequest(id: id, status: .pending, reason: id, createdAt: Date(timeIntervalSince1970: seconds))
}

func closed(_ id: String, at seconds: TimeInterval) -> HelpRequest {
    HelpRequest(
        id: id, status: .resolved, reason: id, createdAt: Date(timeIntervalSince1970: seconds - 60),
        updatedAt: Date(timeIntervalSince1970: seconds))
}
