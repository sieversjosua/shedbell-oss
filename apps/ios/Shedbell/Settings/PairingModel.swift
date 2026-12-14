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
                message: "Shedbell reaches your Mac through Tailscale. Turn it on in the Tailscale app, then try again.")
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
                    message: "It isn't on this iPhone's tailnet. Check that Tailscale here uses the same account as the Mac.",
                    account: owner)
            }
            return PairingFailure(
                title: "\(name) isn't answering",
                message: "Make sure the Mac is awake and Shedbell is running there, and that Tailscale on this iPhone uses the same account.",
                account: owner)
        }
        return PairingFailure(
            title: "\(name) answered unexpectedly",
            message: "Update Shedbell on the Mac and on this iPhone, then try again.")
    }
}

/// Whether Tailscale's VPN is up on this iPhone: a tunnel interface with a tailnet (CGNAT) address.
enum TailnetInterface {
    /// Whether Tailscale on this iPhone still handles traffic: its own resolver at 100.100.100.100
    /// answers a DNS query. Seen in the field: the app says Connected while the tunnel passes
    /// nothing, and every Mac looks unreachable. `nil` when the check itself couldn't run.
    static func isPassingTraffic(timeout: TimeInterval = 1.5) async -> Bool? {
        guard isUp() else { return false }
        return await withCheckedContinuation { continuation in
            let connection = NWConnection(host: "100.100.100.100", port: 53, using: .udp)
            let queue = DispatchQueue(label: "shedbell.tailnet-probe")
            var finished = false
            let finish: (Bool?) -> Void = { answer in
                queue.async {
                    guard !finished else { return }
                    finished = true
                    connection.cancel()
                    continuation.resume(returning: answer)
                }
            }
            connection.stateUpdateHandler = { state in
                switch state {
                case .ready:
                    connection.send(content: dnsQuery, completion: .contentProcessed { error in
                        if error != nil { finish(nil) }
                    })
                    connection.receiveMessage { data, _, _, _ in finish(data?.isEmpty == false) }
                case .failed: finish(nil)
                default: break
                }
            }
            connection.start(queue: queue)
            queue.asyncAfter(deadline: .now() + timeout) {
                finish(false)
            }
        }
    }

    /// A DNS query for `ts.net` (type A). Any reply, even NXDOMAIN, proves the resolver is alive.
    private static let dnsQuery: Data = {
        var bytes: [UInt8] = [0x5B, 0xE1, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]
        for label in ["ts", "net"] {
            bytes.append(UInt8(label.utf8.count))
            bytes.append(contentsOf: label.utf8)
        }
        bytes += [0x00, 0x00, 0x01, 0x00, 0x01]
        return Data(bytes)
    }()

    static func isUp() -> Bool {
        var list: UnsafeMutablePointer<ifaddrs>?
        // Unknown counts as up: never blame Tailscale without evidence.
        guard getifaddrs(&list) == 0, let first = list else { return true }
        defer { freeifaddrs(list) }
        for entry in sequence(first: first, next: { $0.pointee.ifa_next }) {
            guard let address = entry.pointee.ifa_addr, address.pointee.sa_family == UInt8(AF_INET),
                  let rawName = entry.pointee.ifa_name, String(cString: rawName).hasPrefix("utun")
            else { continue }
            let ip = address.withMemoryRebound(to: sockaddr_in.self, capacity: 1) {
                UInt32(bigEndian: $0.pointee.sin_addr.s_addr)
            }
            if ip & 0xFFC0_0000 == 0x6440_0000 { return true } // 100.64.0.0/10
        }
        return false
    }
}
