import Foundation

/// A shed simulated on this iPhone, for App Review and a first look without a Mac or a tailnet:
/// two believable requests (the second arrives shortly after the demo starts), one closed one for
/// the history, a clipboard, and each request's window as a `DemoPage`. Nothing leaves the device.
final class DemoShed: ShedService, @unchecked Sendable {
    static let signInID = "r_demo_signin"
    static let codeID = "r_demo_code"
    static let historyID = "r_demo_history"
    /// The one-time code the device-login page shows.
    static let oneTimeCode = "K7QM-4TXD"
    /// When the second request "rings", after entering the demo.
    static let arrivalDelay: TimeInterval = 5

    /// Something the demo doesn't simulate; shown as is.
    struct Limitation: LocalizedError {
        let errorDescription: String?
    }

    let id = "demo"
    let displayName = "Demo shed"

    private let lock = NSLock()
    private let now: @Sendable () -> Date
    private var requests: [HelpRequest]
    /// Requests not visible before this time.
    private var arrivals: [String: Date]
    private var clipboards: [String: String] = [:]
    /// Windows keep their state across reconnects, like real ones.
    private var pages: [String: DemoPage] = [:]

    init(now: @escaping @Sendable () -> Date = { Date() }) {
        self.now = now
        let start = now()
        requests = [
            HelpRequest(
                id: Self.codeID, status: .pending,
                reason: "Approve the Nimbus CLI login and send me the code",
                app: "Google Chrome", title: "Device login \u{00B7} Nimbus", agent: "Codex \u{00B7} infra",
                createdAt: start.addingTimeInterval(Self.arrivalDelay),
                ask: "The one-time code shown after you allow the login (leave empty if no code appears)"),
            HelpRequest(
                id: Self.signInID, status: .pending,
                reason: "Quarry sign-in needs you to push the fix",
                app: "Google Chrome", title: "Sign in \u{00B7} Quarry", agent: "Claude Code \u{00B7} checkout-service",
                createdAt: start.addingTimeInterval(-40)),
            HelpRequest(
                id: Self.historyID, status: .resolved,
                reason: "Two-factor prompt for the package release",
                app: "Terminal", agent: "Claude Code \u{00B7} ui-kit",
                createdAt: start.addingTimeInterval(-5_400), updatedAt: start.addingTimeInterval(-5_280)),
        ]
        #if DEBUG
        if UserDefaults.standard.bool(forKey: "demoApproval") {
            requests = [HelpRequest(id: "r_opdemo", status: .pending, reason: "Sign in to example.com",
                                    app: "1Password", agent: "Demo", createdAt: start)]
        }
        // `-demoSudo YES -openRequest r_sudemo` (a command) or `r_susetup` (saving the key).
        if UserDefaults.standard.bool(forKey: "demoSudo") {
            requests = [
                HelpRequest(id: "r_sudemo", status: .pending, reason: "Review a sudo command", agent: "Demo", createdAt: start),
                HelpRequest(id: "r_susetup", status: .pending, reason: "Set up sudo on this iPhone", agent: "Demo",
                            createdAt: start.addingTimeInterval(1)),
            ]
        }
        #endif
        arrivals = [Self.codeID: start.addingTimeInterval(Self.arrivalDelay)]
        if DemoCapture.enabled, !DemoCapture.keepsAllRequests { requests.removeAll { $0.id == Self.codeID } }
    }

    // MARK: - ShedService

    func inbox(after revision: UInt64?) async throws -> InboxSnapshot {
        InboxSnapshot(requests: lock.withLock { visible() })
    }

    func request(id: String) async throws -> HelpRequest {
        guard let request = lock.withLock({ visible().first { $0.id == id } }) else { throw ShedError.notFound }
        return request
    }

    func resolve(requestID: String, note: String?, answer: String?) async throws {
        try close(requestID, status: .resolved, note: note, answer: answer)
    }

    func decline(requestID: String, note: String?) async throws {
        try close(requestID, status: .declined, note: note, answer: nil)
    }

    func clipboard(requestID: String) async throws -> String? {
        lock.withLock { clipboards[requestID] }
    }

    func windows(requestID: String) async throws -> [ShedWindow] {
        let request = try await request(id: requestID)
        return [ShedWindow(id: 1, app: request.app ?? "Google Chrome", title: request.title ?? "")]
    }

    func setTarget(requestID: String, windowID: UInt32?) async throws {
        guard windowID != 1 else { return }
        throw Limitation(errorDescription:
            "The demo has just this one window. With your Mac, you can switch to any window or the whole screen.")
    }

    func startRemote(device: String) async throws -> HelpRequest {
        throw Limitation(errorDescription: "Remote sessions need a real shed. Pair your Mac to connect to its screen.")
    }

    @MainActor func makeTransport(requestID: String, viewport: Viewport?) -> SessionTransport {
        DemoTransport(shed: self, requestID: requestID)
    }

    #if DEBUG
    func sudo(requestID: String) async throws -> SudoRequest {
        guard try await request(id: requestID).status == .pending else { throw ShedError.notFound }
        if requestID == "r_susetup" {
            return .setup(PasskeyQuestion(
                id: 1, kind: .make, site: "sudo://shed", hash: Data(count: 32),
                user: .init(id: Data([2]), name: "alex", displayName: "alex")))
        }
        let script = UserDefaults.standard.string(forKey: "demoScript")
        let statement: [String: Any] = [
            "v": 1, "host": "shed", "user": "alex", "runas": "root", "cwd": "/home/alex/checkout-service",
            "command": script == nil ? "/usr/bin/pacman" : "/usr/bin/sh",
            "argv": script.map { ["sh", "-c", $0] } ?? ["pacman", "-Syu"],
            "env": UserDefaults.standard.stringArray(forKey: "demoEnv") ?? ["PATH=/usr/local/sbin:/usr/local/bin:/usr/bin"],
            "nonce": "demo", "at": 0,
        ]
        let credential = UserDefaults.standard.data(forKey: "demoSudoCredential")
        return .command(try SudoStatement(
            String(decoding: JSONSerialization.data(withJSONObject: statement), as: UTF8.self)),
            credentials: credential.map { [$0] } ?? [])
    }

    func answerSudo(requestID: String, _ answer: PasskeyAnswer) async throws {
        if requestID == "r_susetup" {
            UserDefaults.standard.set(answer.credential, forKey: "demoSudoCredential")
        }
        try close(requestID, status: .resolved, note: nil, answer: nil)
    }
    #endif

    // MARK: - Windows and clipboard (used by `DemoTransport`)

    /// The request's window as last left, or a fresh one.
    func page(for requestID: String) -> DemoPage {
        lock.withLock {
            if let page = pages[requestID] { return page }
            let scenario: DemoPage.Scenario = requestID == Self.codeID ? .deviceCode(code: Self.oneTimeCode) : .signIn
            return DemoPage(scenario: scenario)
        }
    }

    func store(_ page: DemoPage, for requestID: String) {
        lock.withLock { pages[requestID] = page }
    }

    func copy(_ text: String, for requestID: String) {
        lock.withLock { clipboards[requestID] = text }
    }

    // MARK: - Plumbing

    /// Newest first, like the shed; requests that haven't "arrived" yet are left out.
    private func visible() -> [HelpRequest] {
        let current = now()
        return requests
            .filter { arrivals[$0.id].map { $0 <= current } ?? true }
            .sorted { ($0.createdAt ?? .distantPast) > ($1.createdAt ?? .distantPast) }
    }

    private func close(_ requestID: String, status: HelpRequest.Status, note: String?, answer: String?) throws {
        try lock.withLock {
            guard let index = requests.firstIndex(where: { $0.id == requestID }),
                  arrivals[requestID].map({ $0 <= now() }) ?? true
            else { throw ShedError.notFound }
            let request = requests[index]
            guard request.status == .pending else {
                throw ShedError.server(status: 409, message: "request is not pending")
            }
            requests[index] = HelpRequest(
                id: request.id, status: status, reason: request.reason, app: request.app, title: request.title,
                agent: request.agent, createdAt: request.createdAt, updatedAt: now(), note: note,
                ask: request.ask, answer: answer)
            clipboards[requestID] = nil
        }
    }
}
