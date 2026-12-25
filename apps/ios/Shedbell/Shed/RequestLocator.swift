import Foundation

/// Finds which shed a request is on. A push carries only `request_id`, and every paired shed may
/// ring this iPhone, so all of them are asked at once (`GET /v1/requests/{id}`) and the first one
/// that has it wins.
enum RequestLocator {
    enum Outcome {
        case found(any ShedService, HelpRequest)
        /// No shed has it. `unanswered`: sheds that didn't say (unreachable, too slow, an error);
        /// it may be on one of them.
        case missing(unanswered: [any ShedService], errors: [ShedError])
    }

    private enum Answer: Sendable {
        case found(HelpRequest)
        case unknown
        case failed(ShedError)
    }

    /// The waits before asking again while no shed can be reached.
    private static let retryDelays: [Duration] = [.milliseconds(300), .seconds(1), .seconds(2)]
    /// How long after the first round another one may still start.
    private static let retryWindow: Duration = .seconds(6)

    /// Asks all sheds, and again if none could be reached: this iPhone's Tailscale is often still
    /// waking up after a push tap. One answer of any kind shows that it works, so then nobody is
    /// asked twice: a sleeping shed mustn't hold up "Request not found".
    static func locate<C: Clock>(
        _ requestID: String, on sheds: [any ShedService], timeout: Duration = .seconds(3), clock: C = ContinuousClock()
    ) async -> Outcome where C.Duration == Duration {
        let start = clock.now
        var delays = retryDelays.makeIterator()
        while true {
            let outcome = await askAll(sheds, for: requestID, timeout: timeout)
            guard case .missing(_, let errors) = outcome, !errors.isEmpty, errors.count == sheds.count,
                  errors.allSatisfy({ $0 == .unreachable || $0 == .hostNotFound }),
                  let delay = delays.next(), start.duration(to: clock.now) + delay <= retryWindow
            else { return outcome }
            try? await clock.sleep(for: delay)
            if Task.isCancelled { return outcome }
        }
    }

    /// Each shed gets `timeout` to answer; the round ends as soon as one has the request.
    private static func askAll(_ sheds: [any ShedService], for requestID: String, timeout: Duration) async -> Outcome {
        await withTaskGroup(of: (Int, Answer).self) { group in
            for (index, shed) in sheds.enumerated() {
                group.addTask { (index, await ask(shed, for: requestID, timeout: timeout)) }
            }
            var unanswered: [(Int, ShedError)] = []
            for await (index, answer) in group {
                switch answer {
                case .found(let request):
                    group.cancelAll()
                    return .found(sheds[index], request)
                case .unknown:
                    break
                case .failed(let error):
                    unanswered.append((index, error))
                }
            }
            unanswered.sort { $0.0 < $1.0 }
            return .missing(unanswered: unanswered.map { sheds[$0.0] }, errors: unanswered.map(\.1))
        }
    }

    private static func ask(_ shed: any ShedService, for requestID: String, timeout: Duration) async -> Answer {
        await withTaskGroup(of: Answer.self) { race in
            race.addTask {
                do {
                    return .found(try await shed.request(id: requestID))
                } catch ShedError.notFound {
                    return .unknown
                } catch let error as ShedError {
                    return .failed(error)
                } catch {
                    return .failed(.unreachable)
                }
            }
            race.addTask {
                try? await Task.sleep(for: timeout)
                return .failed(.unreachable)
            }
            let first = await race.next() ?? .failed(.unreachable)
            race.cancelAll()
            return first
        }
    }
}
