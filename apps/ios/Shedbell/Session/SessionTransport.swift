import Foundation
import OSLog

/// The video and input path of one connection attempt. `SessionController` owns the lifecycle and
/// the request; a transport only delivers frames into a `PlayoutBuffer` and carries input back.
@MainActor
protocol SessionTransport: AnyObject {
    /// Begins to connect without waiting for the main thread, which is busy while the app starts.
    /// Optional: `open` does it otherwise. Same arguments for both.
    func prepare(playout: PlayoutBuffer, onEvent: @escaping @Sendable (StreamEvent) -> Void)
    /// Connects and starts delivering frames. `onEvent` may be called on any thread.
    /// Throws `ShedError`, `StreamSetupError` or `CancellationError`.
    func open(playout: PlayoutBuffer, onEvent: @escaping @Sendable (StreamEvent) -> Void) async throws
    /// One input message; cheap, called per touch event.
    func send(_ event: InputEvent)
    /// Ends the connection. Safe to call more than once, and while `open` is running.
    func close()
}

extension SessionTransport {
    func prepare(playout: PlayoutBuffer, onEvent: @escaping @Sendable (StreamEvent) -> Void) {}
}

/// A real shed: WebRTC through the Rust receive core, set up via `POST /v1/requests/{id}/session`.
@MainActor
final class WebRTCTransport: SessionTransport {
    private let client: ShedClient
    private let requestID: String
    /// The area the video gets, in points, for the shed to shape the window to.
    private let viewport: Viewport?
    private var setup: Task<Void, any Error>?
    private let line = Line()
    private let log = Logger(subsystem: "com.shedbell.app", category: "session")

    init(client: ShedClient, requestID: String, viewport: Viewport?) {
        self.client = client
        self.requestID = requestID
        self.viewport = viewport
    }

    /// Resolving the shed's name goes through Tailscale's DNS; when this iPhone's tunnel is stuck it
    /// never returns. Give up after this and say so, instead of "Connecting" forever.
    private nonisolated static let resolveTimeout: Duration = .seconds(8)

    func open(playout: PlayoutBuffer, onEvent: @escaping @Sendable (StreamEvent) -> Void) async throws {
        prepare(playout: playout, onEvent: onEvent)
        try await setup?.value
    }

    func prepare(playout: PlayoutBuffer, onEvent: @escaping @Sendable (StreamEvent) -> Void) {
        guard setup == nil else { return }
        let (client, requestID, viewport, line, log) = (client, requestID, viewport, line, log)
        setup = Task.detached(priority: .userInitiated) {
            let began = ContinuousClock.now
            let (connection, offer) = try await Self.offer(to: client.host, playout: playout, onEvent: onEvent)
            guard line.take(connection) else { throw CancellationError() }
            let offered = ContinuousClock.now
            let answer = try await client.openSession(requestID: requestID, offer: offer, viewport: viewport)
            try Task.checkCancellation()
            log.info("offer in \((offered - began).milliseconds) ms, answer in \((ContinuousClock.now - offered).milliseconds) ms")
            // On failure the core reports the reason through `onEvent`.
            connection.start(answer: answer)
        }
    }

    private nonisolated static func offer(
        to host: String, playout: PlayoutBuffer, onEvent: @escaping @Sendable (StreamEvent) -> Void
    ) async throws -> (StreamConnection, String) {
        // sb_client_new resolves the host, which can block.
        let opening = Task.detached(priority: .userInitiated) {
            try StreamConnection.open(host: host, playout: playout, onEvent: onEvent)
        }
        let opened = try await withThrowingTaskGroup(of: (StreamConnection, String)?.self) { group in
            group.addTask { try await opening.value }
            group.addTask {
                try await Task.sleep(for: resolveTimeout)
                return nil
            }
            let first = try await group.next() ?? nil
            group.cancelAll()
            return first
        }
        guard let opened else {
            // The blocked call can't be interrupted; close what it opens if it ever returns.
            Task.detached { try? await opening.value.0.close() }
            throw ShedError.unreachable
        }
        return opened
    }

    func send(_ event: InputEvent) {
        guard let connection = line.connection, let json = event.json else { return }
        connection.send(json)
    }

    func close() {
        setup?.cancel()
        line.close()
    }

    /// The connection, set up on one thread and used and closed on another.
    private final class Line: @unchecked Sendable {
        private let lock = NSLock()
        private var current: StreamConnection?
        private var closed = false

        var connection: StreamConnection? { lock.withLock { current } }

        /// False, and `connection` closed, if the session was closed meanwhile.
        func take(_ connection: StreamConnection) -> Bool {
            let taken = lock.withLock {
                if !closed { current = connection }
                return !closed
            }
            if !taken { connection.close() }
            return taken
        }

        func close() {
            let connection = lock.withLock {
                closed = true
                defer { current = nil }
                return current
            }
            connection?.close()
        }
    }
}

extension Duration {
    var milliseconds: Int { Int(self / .milliseconds(1)) }
}

extension ProcessInfo {
    /// Time since the system started this process, before any of its code ran.
    var sinceLaunch: Duration {
        var info = kinfo_proc()
        var size = MemoryLayout<kinfo_proc>.stride
        var name = [CTL_KERN, KERN_PROC, KERN_PROC_PID, processIdentifier]
        guard sysctl(&name, 4, &info, &size, nil, 0) == 0 else { return .zero }
        let started = info.kp_proc.p_starttime
        return .milliseconds(Int(Date().timeIntervalSince1970 * 1000) - Int(started.tv_sec) * 1000 - Int(started.tv_usec) / 1000)
    }
}
