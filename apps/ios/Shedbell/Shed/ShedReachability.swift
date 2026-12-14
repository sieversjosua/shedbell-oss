import Foundation

/// "Can't reach the shed" is often this iPhone's Tailscale, not the Mac: says which, per shed.
@MainActor
enum ShedReachability {
    /// This iPhone's Tailscale, as far as a failed request can tell.
    enum Tunnel: Equatable, Sendable {
        case working, off, stuck
    }

    /// When the tunnel last passed traffic: polling several sheds shouldn't probe on every
    /// failure. Only good news is cached, so fixing Tailscale shows up right away.
    private static var lastPassing: Date?
    private static let probeLifetime: TimeInterval = 20

    /// Words for a shed that failed with `error`, probing Tailscale on this iPhone if it may be
    /// to blame.
    static func explain(_ error: ShedError, shedName: String) async -> String {
        message(for: error, shedName: shedName, tunnel: await tunnel(for: error))
    }

    /// Checks the tunnel when `error` could be its fault; `.working` otherwise.
    static func tunnel(for error: ShedError) async -> Tunnel {
        guard error == .unreachable || error == .hostNotFound else { return .working }
        if !TailnetInterface.isUp() { return .off }
        if let lastPassing, Date.now.timeIntervalSince(lastPassing) < probeLifetime { return .working }
        let passing = await TailnetInterface.isPassingTraffic()
        if passing == true { lastPassing = .now }
        return passing == false ? .stuck : .working
    }

    nonisolated static func message(for error: ShedError, shedName: String, tunnel: Tunnel) -> String {
        switch error {
        case .unreachable, .hostNotFound:
            switch tunnel {
            case .off:
                return "Tailscale is off on this iPhone. Turn it on in the Tailscale app."
            case .stuck:
                return "Tailscale on this iPhone is stuck: it says Connected, but nothing gets through. Turn it off and on in the Tailscale app."
            case .working:
                if error == .hostNotFound {
                    return "Can't find \(shedName) on your tailnet. Check that Tailscale here uses the same account as the Mac."
                }
                return "Can't reach \(shedName). Check that the Mac is awake and Shedbell is running."
            }
        case .forbidden:
            return "\(shedName) only accepts its owner. Sign in to Tailscale with the same account."
        default:
            return error.localizedDescription
        }
    }
}
