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

    /// Each shed gets `timeout` to answer; the search ends as soon as one has the request.
    static func locate(
        _ requestID: String, on sheds: [any ShedService], timeout: Duration = .seconds(3)
    ) async -> Outcome {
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
