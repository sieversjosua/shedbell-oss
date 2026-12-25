import Foundation

/// The quiet reconnects a session gets after a drop before it asks the human (the Reconnect card).
///
/// The budget only refills once a stream stayed up for `stableAfter`: a shed whose capture fails
/// right after every connect would otherwise get a fresh budget each time and loop forever.
struct RetryBudget {
    static let delays: [Duration] = [
        .milliseconds(300), .seconds(1), .seconds(2), .seconds(3), .seconds(5), .seconds(8), .seconds(10),
    ]
    static let stableAfter: Duration = .seconds(25)

    private let delays: [Duration]
    private var used = 0
    private var upSince: ContinuousClock.Instant?

    init(delays: [Duration] = Self.delays) {
        self.delays = delays
    }

    /// The human asked for a fresh connection.
    mutating func reset() {
        used = 0
        upSince = nil
    }

    /// The stream is up (connected, or a frame arrived); the first call of a connection counts.
    mutating func streamUp(at now: ContinuousClock.Instant = .now) {
        if upSince == nil { upSince = now }
    }

    /// The connection dropped: the wait before the next quiet retry, or nil when the budget is spent
    /// (it then starts over, for the human's Reconnect).
    mutating func nextDelay(at now: ContinuousClock.Instant = .now) -> Duration? {
        if let upSince, now - upSince >= Self.stableAfter { used = 0 }
        upSince = nil
        guard used < delays.count else {
            used = 0
            return nil
        }
        defer { used += 1 }
        return delays[used]
    }
}
