import Foundation
import OSLog

/// The video and input path of one connection attempt. `SessionController` owns the lifecycle and
/// the request; a transport only delivers frames into a `PlayoutBuffer` and carries input back.
@MainActor
protocol SessionTransport: AnyObject {
    /// Connects and starts delivering frames. `onEvent` may be called on any thread.
    /// Throws `ShedError`, `StreamSetupError` or `CancellationError`.
    func open(playout: PlayoutBuffer, onEvent: @escaping @Sendable (StreamEvent) -> Void) async throws
    /// One input message; cheap, called per touch event.
    func send(_ event: InputEvent)
    /// Ends the connection. Safe to call more than once, and while `open` is running.
    func close()
}

/// A real shed: WebRTC through the Rust receive core, set up via `POST /v1/requests/{id}/session`.
@MainActor
final class WebRTCTransport: SessionTransport {
    private let client: ShedClient
    private let requestID: String
    /// The area the video gets, in points, for the shed to shape the window to.
    private let viewport: Viewport?
    private var connection: StreamConnection?
    private var closed = false
    private let log = Logger(subsystem: "com.shedbell.app", category: "session")

    init(client: ShedClient, requestID: String, viewport: Viewport?) {
        self.client = client
        self.requestID = requestID
        self.viewport = viewport
    }

    /// Resolving the shed's name goes through Tailscale's DNS; when this iPhone's tunnel is stuck it
    /// never returns. Give up after this and say so, instead of "Connecting" forever.
    private static let resolveTimeout: Duration = .seconds(8)

    func open(playout: PlayoutBuffer, onEvent: @escaping @Sendable (StreamEvent) -> Void) async throws {
        let host = client.host
        let began = ContinuousClock.now
        // sb_client_new resolves the host, which can block.
        let opening = Task.detached(priority: .userInitiated) {
            try StreamConnection.open(host: host, playout: playout, onEvent: onEvent)
        }
        let opened = try await withThrowingTaskGroup(of: (StreamConnection, String)?.self) { group in
            group.addTask { try await opening.value }
            group.addTask {
                try await Task.sleep(for: Self.resolveTimeout)
                return nil
            }
            let first = try await group.next() ?? nil
            group.cancelAll()
            return first
        }
        guard let (connection, offer) = opened else {
            // The blocked call can't be interrupted; close what it opens if it ever returns.
            Task.detached { try? await opening.value.0.close() }
            throw ShedError.unreachable
        }
        guard !closed, !Task.isCancelled else {
            connection.close()
            throw CancellationError()
        }
        self.connection = connection
        let offered = ContinuousClock.now
        let answer = try await client.openSession(requestID: requestID, offer: offer, viewport: viewport)
        guard !closed, !Task.isCancelled else { throw CancellationError() }
        log.info("offer in \((offered - began).milliseconds) ms, answer in \((ContinuousClock.now - offered).milliseconds) ms")
        // On failure the core reports the reason through `onEvent`.
        connection.start(answer: answer)
    }

    func send(_ event: InputEvent) {
        guard let connection, let json = event.json else { return }
        connection.send(json)
    }

    func close() {
        closed = true
        connection?.close()
        connection = nil
    }
}

extension Duration {
    var milliseconds: Int { Int(self / .milliseconds(1)) }
}
