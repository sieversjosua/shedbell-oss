import Foundation

/// Validates a shed address by calling `GET /v1/time` on it.
@MainActor
final class AddressCheck: ObservableObject {
    enum State: Equatable {
        case idle, checking, failed(String)
    }

    @Published private(set) var state: State = .idle

    var isChecking: Bool { state == .checking }

    var failure: String? {
        if case .failed(let message) = state { return message }
        return nil
    }

    /// Returns the normalized host if the shed answered.
    func verify(_ raw: String) async -> String? {
        let host = ShedAddress.normalize(raw)
        guard ShedAddress.isValid(host) else {
            state = .failed(ShedError.invalidAddress.localizedDescription)
            return nil
        }
        state = .checking
        do {
            _ = try await ShedClient(host: host).serverTime()
            state = .idle
            return host
        } catch is CancellationError {
            state = .idle
            return nil
        } catch {
            state = .failed(error.localizedDescription)
            return nil
        }
    }

    func reset() {
        if state != .checking { state = .idle }
    }
}
