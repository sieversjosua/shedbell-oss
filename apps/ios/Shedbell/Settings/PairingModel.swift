import Darwin
import Foundation
import Network

/// Why pairing didn't work, in words for the human.
struct PairingFailure: Equatable, Sendable {
    let title: String
    let message: String
    /// The Tailscale account to sign in with, shown on its own line.
    var account: String?

    static func invalid(_ error: PairingLink.ParseError) -> PairingFailure {
        switch error {
        case .unsupportedVersion:
            PairingFailure(
                title: "Update Shedbell",
                message: "This code comes from a newer Shedbell. Update the app on this iPhone, then scan again.")
        case .notPairing, .missingAddress:
            PairingFailure(
                title: "Not a Shedbell code",
                message: "Scan the code that Shedbell shows on your Mac under Pair iPhone.")
        }
    }
}

/// Connects to the shed from a pairing code: tries the MagicDNS name and the IP at once, prefers the
/// name, and explains failures (Tailscale off, wrong account, shed offline).
@MainActor
final class PairingModel: ObservableObject {
    enum State: Equatable {
        case idle
        case connecting(PairingLink)
        case paired(PairingLink, host: String)
        case failed(PairingLink?, PairingFailure)
    }

    @Published private(set) var state: State = .idle
    private var task: Task<Void, Never>?

    var isIdle: Bool { state == .idle }

    var link: PairingLink? {
        switch state {
        case .idle: nil
        case .connecting(let link), .paired(let link, _): link
        case .failed(let link, _): link
        }
    }

    func pair(_ link: PairingLink) {
        task?.cancel()
        state = .connecting(link)
        task = Task { [weak self] in
            // Long enough to read, so a fast success doesn't flash past.
            async let minimum: Void? = try? Task.sleep(for: .milliseconds(450))
            let result = await Self.connect(link)
            _ = await minimum
            guard !Task.isCancelled else { return }
            self?.state = result
        }
    }

    func show(_ failure: PairingFailure) {
        task?.cancel()
        state = .failed(nil, failure)
    }

    func retry() {
        if let link { pair(link) }
    }

    func reset() {
        task?.cancel()
        task = nil
        state = .idle
    }

    // MARK: - Connecting

    private enum Probe: Sendable {
        case ok
        case failed(ShedError)
    }

    private nonisolated static func connect(_ link: PairingLink) async -> State {
        let candidates = link.candidates
        var failures: [String: ShedError] = [:]
        let chosen: String? = await withTaskGroup(of: (String, Probe).self) { group in
            for address in candidates {
                group.addTask {
                    do {
                        _ = try await ShedClient(host: address).serverTime()
                        return (address, .ok)
                    } catch let error as ShedError {
                        return (address, .failed(error))
                    } catch {
                        return (address, .failed(.unreachable))
                    }
                }
            }
            var outcomes: [String: Probe] = [:]
            for await (address, probe) in group {
                outcomes[address] = probe
                if case .failed(let error) = probe { failures[address] = error }
                // Take the best candidate that worked once every better one has failed.
                for candidate in candidates {
                    guard let outcome = outcomes[candidate] else { break }
                    if case .ok = outcome {
                        group.cancelAll()
                        return candidate
                    }
                }
            }
            return nil
        }
        if let chosen { return .paired(link, host: chosen) }
        let tunnelAnswers = await TailnetInterface.isPassingTraffic()
        return .failed(link, explain(link, failures: failures, tunnelAnswers: tunnelAnswers))
    }

    private nonisolated static func explain(
        _ link: PairingLink, failures: [String: ShedError], tunnelAnswers: Bool?
    ) -> PairingFailure {
        let name = link.name
        let owner = link.owner
        let errors = Array(failures.values)
        if errors.contains(.forbidden) {
            return PairingFailure(
                title: "Signed in to another account",
                message: "\(name) only accepts its owner. Sign in to Tailscale on this iPhone with that account, then try again.",
                account: owner)
        }
        if !TailnetInterface.isUp() {
            return PairingFailure(
                title: "Tailscale is off",
                message: "Shedbell reaches your shed through Tailscale. Turn it on in the Tailscale app, then try again.")
        }
        if errors.allSatisfy({ $0 == .unreachable || $0 == .hostNotFound }) {
            if tunnelAnswers == false {
                return PairingFailure(
                    title: "Tailscale on this iPhone is stuck",
                    message: "It says Connected, but nothing gets through. Turn it off and on in the Tailscale app, then try again.")
            }
            if let host = link.host, failures[host] == .hostNotFound {
                return PairingFailure(
                    title: "Can't find \(name)",
                    message: "It isn't on this iPhone's tailnet. Check that Tailscale here uses the same account as the shed.",
                    account: owner)
            }
            return PairingFailure(
                title: "\(name) isn't answering",
                message: "Make sure the shed is awake and Shedbell is running there, and that Tailscale on this iPhone uses the same account.",
                account: owner)
        }
        return PairingFailure(
            title: "\(name) answered unexpectedly",
            message: "Update Shedbell on the shed and on this iPhone, then try again.")
    }
}
