import Network
import UIKit

/// Asks a shed for a request while the session on it is still connecting. Starting a session may take
/// a healthy shed many seconds, so its silence says little; a shed that is there answers this at once.
/// So the human hears within seconds that a shed is gone, and the app notices when it is back.
struct ShedWatch: Sendable {
    struct Answer: Sendable {
        /// Nil: the shed answered with an error.
        let request: HelpRequest?
        /// A question before this one failed, or this answer took long.
        let wasSilent: Bool
    }

    /// Silence the human isn't told about. A healthy shed answers in well under a second. This leaves
    /// room for round trips of up to 3 s, or for a tunnel whose first handshake got lost (WireGuard
    /// repeats it after 5 s).
    static let patience: Duration = .seconds(7)
    /// A question stays open this long: on a slow network its answer still comes.
    static let timeout: Duration = .seconds(6)
    /// Meanwhile the next one goes out on a new connection, in case packets of the first got lost.
    static let overlap: Duration = .seconds(3)
    /// The next question after one that failed at once.
    static let interval: Duration = .seconds(1)
    /// After a minute the human has probably turned to the shed, or put the iPhone down.
    static let eagerFor: Duration = .seconds(60)
    static let slowInterval: Duration = .seconds(10)

    /// Tests let time pass on their own.
    var now: @Sendable () -> ContinuousClock.Instant = { .now }
    var sleep: @Sendable (Duration) async throws -> Void = { try await Task.sleep(for: $0) }
    /// The shed may be within reach now: asks at once, and often again.
    var chances: @Sendable () -> AsyncStream<Void> = Self.networkChangesAndReturns

    private enum Event: Sendable {
        case answered(HelpRequest?)
        case failed(ShedError, question: Int)
        case chance
        case tick
    }

    /// Asks until the shed answers; nil when cancelled. `onSilent` runs once `patience` is over, and
    /// again with each question after that; it is cancelled when the shed answers.
    func answer(
        about requestID: String, from shed: any ShedService, onSilent: @escaping @MainActor (ShedError) async -> Void
    ) async -> Answer? {
        let (events, happened) = AsyncStream<Event>.makeStream()
        var questions: [Task<Void, Never>] = []
        var tellings: [Task<Void, Never>] = []
        let ticks = Task { [sleep] in
            while !Task.isCancelled {
                try? await sleep(Self.interval)
                happened.yield(.tick)
            }
        }
        let chances = Task { [chances] in
            for await _ in chances() { happened.yield(.chance) }
        }
        defer {
            ticks.cancel()
            chances.cancel()
            (questions + tellings).forEach { $0.cancel() }
        }

        let began = now()
        var eagerSince = began
        var error: ShedError?
        var asked = began
        var count = 0
        var told = 0
        var next = began

        func ask() {
            asked = now()
            count += 1
            next = asked + (asked - eagerSince < Self.eagerFor ? Self.overlap : Self.slowInterval)
            // Two at a time: iOS opens few connections to one host, and the session needs one too.
            if questions.count == 2 { questions.removeFirst().cancel() }
            questions.append(Task { [question = count] in
                switch await RequestLocator.ask(shed, for: requestID, timeout: Self.timeout) {
                case .found(let request): happened.yield(.answered(request))
                case .failed(let error) where error == .unreachable || error == .hostNotFound:
                    happened.yield(.failed(error, question: question))
                case .unknown, .failed: happened.yield(.answered(nil))
                }
            })
        }

        ask()
        for await event in events {
            switch event {
            case .answered(let request):
                return Answer(request: request, wasSilent: error != nil || now() - began >= Self.overlap)
            case .failed(let failure, let question):
                error = failure
                if question == count, asked - eagerSince < Self.eagerFor { next = min(next, asked + Self.interval) }
            // Right at the start it is only the network as it was already.
            case .chance where now() - began < Self.interval:
                break
            case .chance:
                eagerSince = now()
                next = min(next, asked + Self.interval)
            case .tick:
                break
            }
            if now() >= next { ask() }
            if now() - began >= Self.patience, told != count {
                told = count
                // Finding out why may take longer than until the next one.
                if tellings.count == 2 { tellings.removeFirst().cancel() }
                tellings.append(Task { [error] in await onSilent(error ?? .unreachable) })
            }
        }
        return nil
    }

    /// Loads what a screen shows of a request. Right after a push the network is often still waking up:
    /// while the shed is out of reach this waits, and loads again as soon as it answers. `onSilent` runs
    /// as with `answer`; any other error is thrown at once.
    @MainActor func load<Value: Sendable>(
        _ requestID: String, from shed: any ShedService, onSilent: @escaping @MainActor (ShedError) -> Void,
        _ load: () async throws -> Value
    ) async throws -> Value {
        let began = now()
        var failures = 0
        while true {
            do {
                return try await load()
            } catch let error as ShedError where error == .unreachable || error == .hostNotFound {
                failures += 1
                if failures > 1 {
                    // It answered and was gone again.
                    if now() - began >= Self.patience { onSilent(error) }
                    try await sleep(Self.interval)
                }
            }
            let answer = await self.answer(about: requestID, from: shed) { if !Task.isCancelled { onSilent($0) } }
            guard answer != nil else { throw CancellationError() }
        }
    }

    /// Another network, Tailscale switched on or off, or the human back in the app.
    @Sendable private static func networkChangesAndReturns() -> AsyncStream<Void> {
        AsyncStream { chance in
            let path = NWPathMonitor()
            path.pathUpdateHandler = { _ in chance.yield() }
            path.start(queue: .global(qos: .utility))
            let returns = NotificationCenter.default.addObserver(
                forName: UIApplication.didBecomeActiveNotification, object: nil, queue: nil) { _ in chance.yield() }
            chance.onTermination = { _ in
                path.cancel()
                NotificationCenter.default.removeObserver(returns)
            }
        }
    }
}
