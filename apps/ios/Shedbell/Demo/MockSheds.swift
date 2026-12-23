#if DEBUG
import Foundation

/// Simulator screenshots of several sheds, debug builds only. `-mockSheds YES` pairs a Mac mini
/// and a MacBook Pro (in memory; the real list is untouched), each with a pending request and some
/// history; `-mockShedOffline YES` adds a Mac Studio that never answers; `-mockShedsQuiet YES`
/// leaves both with nothing pending or recent (the empty inbox). Combine with
/// `-openRequest <id>` (e.g. `r_gone`, which no shed knows) or `-openSettings YES`.
enum MockSheds {
    static let enabled = UserDefaults.standard.bool(forKey: "mockSheds")
    private static let offline = UserDefaults.standard.bool(forKey: "mockShedOffline")
    private static let quiet = UserDefaults.standard.bool(forKey: "mockShedsQuiet")

    static var paired: [PairedShed] {
        let base = Date(timeIntervalSinceNow: -86_400 * 30)
        var sheds = [
            PairedShed(host: "mac-mini.tail4c2e.ts.net", name: "Mac mini", owner: "alex@example.com", pairedAt: base),
            PairedShed(
                host: "macbook-pro.tail4c2e.ts.net", name: "MacBook Pro", owner: "alex@example.com",
                pairedAt: base.addingTimeInterval(86_400)),
        ]
        if offline {
            sheds.append(PairedShed(
                host: "mac-studio.tail4c2e.ts.net", name: "Mac Studio", owner: "alex@example.com",
                pairedAt: base.addingTimeInterval(2 * 86_400)))
        }
        return sheds
    }

    static func service(for shed: PairedShed) -> any ShedService {
        MockShed(shed: shed, requests: requests(for: shed.host))
    }

    private static func requests(for host: String) -> [HelpRequest]? {
        let now = Date()
        if quiet, host != "mac-studio.tail4c2e.ts.net" { return [] }
        switch host {
        case "mac-mini.tail4c2e.ts.net":
            return [
                HelpRequest(
                    id: "r_mini1", status: .pending, reason: "GitHub login needed in Chrome",
                    app: "Google Chrome", title: "Sign in to GitHub", agent: "Claude Code \u{00B7} checkout-service",
                    createdAt: now.addingTimeInterval(-40)),
                HelpRequest(
                    id: "r_mini0", status: .resolved, reason: "Two-factor prompt for the package release",
                    app: "Terminal", agent: "Claude Code \u{00B7} ui-kit",
                    createdAt: now.addingTimeInterval(-5_400), updatedAt: now.addingTimeInterval(-5_280)),
            ]
        case "macbook-pro.tail4c2e.ts.net":
            return [
                HelpRequest(
                    id: "r_mbp1", status: .pending, reason: "Approve the Nimbus CLI login and send me the code",
                    app: "Safari", title: "Device login \u{00B7} Nimbus", agent: "Codex \u{00B7} infra",
                    createdAt: now.addingTimeInterval(-260),
                    ask: "The one-time code shown after you allow the login"),
                HelpRequest(
                    id: "r_mbp0", status: .declined, reason: "Accept the Xcode license agreement",
                    app: "Xcode", agent: "Codex \u{00B7} ios-app",
                    createdAt: now.addingTimeInterval(-9_000), updatedAt: now.addingTimeInterval(-8_700),
                    note: "Needs an admin password"),
                HelpRequest(
                    id: "r_mbp_expired", status: .cancelled, reason: "Confirm the Nimbus CLI login",
                    app: "Safari", agent: "Codex \u{00B7} infra",
                    createdAt: now.addingTimeInterval(-10_800), updatedAt: now.addingTimeInterval(-9_900),
                    note: "Expired: nobody got to it in time", expired: true),
            ]
        default:
            return nil
        }
    }
}

/// A canned shed; nil requests: it never answers.
private final class MockShed: ShedService, @unchecked Sendable {
    let id: String
    let displayName: String
    private let requests: [HelpRequest]?

    init(shed: PairedShed, requests: [HelpRequest]?) {
        id = shed.host
        displayName = shed.displayName
        self.requests = requests
    }

    private func answer() async throws -> [HelpRequest] {
        guard let requests else {
            try await Task.sleep(for: .seconds(1))
            throw ShedError.unreachable
        }
        return requests
    }

    func inbox(after revision: UInt64?) async throws -> InboxSnapshot {
        InboxSnapshot(requests: try await answer())
    }

    func request(id: String) async throws -> HelpRequest {
        guard let request = try await answer().first(where: { $0.id == id }) else { throw ShedError.notFound }
        return request
    }

    func resolve(requestID: String, note: String?, answer: String?) async throws {}
    func decline(requestID: String, note: String?) async throws {}
    func clipboard(requestID: String) async throws -> String? { nil }
    func windows(requestID: String) async throws -> [ShedWindow] { [] }
    func setTarget(requestID: String, windowID: UInt32?) async throws {}

    func startRemote(device: String) async throws -> HelpRequest {
        _ = try await answer()
        return HelpRequest(id: "r_mock_remote", kind: .remote, status: .pending, reason: "Remote session", app: "Screen", agent: device)
    }

    @MainActor func makeTransport(requestID: String, viewport: Viewport?) -> SessionTransport { NoTransport() }
}

/// Mock sheds don't stream.
@MainActor
private final class NoTransport: SessionTransport {
    func open(playout: PlayoutBuffer, onEvent: @escaping @Sendable (StreamEvent) -> Void) async throws {
        throw ShedError.unreachable
    }

    func send(_ event: InputEvent) {}
    func close() {}
}
#endif
