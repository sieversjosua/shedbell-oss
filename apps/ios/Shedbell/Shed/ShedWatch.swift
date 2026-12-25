import Foundation

/// Asks a shed for a request while the session on it is still connecting. Starting a session may take
/// a healthy shed many seconds, so its silence says little; a shed that is there answers this at once.
/// So the human hears within seconds that a shed is gone, and the app notices when it is back.
struct ShedWatch: Sendable {
    struct Answer: Sendable {
        /// Nil: the shed answered with an error.
        let request: HelpRequest?
        /// It had missed at least one question before.
        let wasSilent: Bool
    }

    /// Silence the human isn't told about. A healthy shed answers in well under a second; a network that
    /// is only just waking up, or changing, gets a few more.
    static let patience: Duration = .seconds(5)
    /// A lost question isn't waited for longer: the next one goes out on a new connection.
    static let timeout: Duration = .seconds(3)
    /// From one question to the next, at least.
    static let interval: Duration = .seconds(1)

    /// Tests let time pass on their own.
    var now: @Sendable () -> ContinuousClock.Instant = { .now }
    var sleep: @Sendable (Duration) async throws -> Void = { try await Task.sleep(for: $0) }

    /// Asks until the shed answers; nil when cancelled. `onSilent` runs after each unanswered
    /// question once `patience` is over.
    func answer(
        about requestID: String, from shed: any ShedService, onSilent: @MainActor (ShedError) async -> Void
    ) async -> Answer? {
        let began = now()
        var wasSilent = false
        while true {
            let asked = now()
            let answer = await RequestLocator.ask(shed, for: requestID, timeout: Self.timeout)
            if Task.isCancelled { return nil }
            switch answer {
            case .found(let request):
                return Answer(request: request, wasSilent: wasSilent)
            case .failed(let error) where error == .unreachable || error == .hostNotFound:
                if now() - began >= Self.patience { await onSilent(error) }
                wasSilent = true
            case .unknown, .failed:
                return Answer(request: nil, wasSilent: wasSilent)
            }
            let pause = Self.interval - (now() - asked)
            if pause > .zero { try? await sleep(pause) }
            if Task.isCancelled { return nil }
        }
    }
}
