import Foundation

struct InboxSnapshot: Sendable {
    let requests: [HelpRequest]
    /// Absent on older hosts and in the local demo.
    var revision: UInt64?
}

/// The room this iPhone has for the shed's window.
struct Viewport: Equatable, Sendable {
    /// In points; the window on the shed gets this size.
    let size: CGSize
    /// Pixels of this screen per such point: how sharp the picture can get.
    let density: CGFloat

    /// As the shed gets it.
    var roundedDensity: Double { (Double(density) * 1000).rounded() / 1000 }
}

/// The shed as the app uses it: requests, a request's clipboard and windows, and live sessions.
/// `ShedClient` talks to a real shed over the tailnet; `DemoShed` simulates one on this iPhone.
protocol ShedService: Sendable {
    /// Stable identity: the host for a real shed. Request ids are only unique per shed.
    var id: String { get }
    /// What the human calls it, e.g. "Mac mini".
    var displayName: String { get }

    /// Pending and recently closed requests, newest first.
    func inbox(after revision: UInt64?) async throws -> InboxSnapshot
    func request(id: String) async throws -> HelpRequest
    func resolve(requestID: String, note: String?, answer: String?) async throws
    func decline(requestID: String, note: String?) async throws
    /// Text the human copied on the shed, or nil when nothing usable is copied.
    func clipboard(requestID: String) async throws -> String?
    func windows(requestID: String) async throws -> [ShedWindow]
    /// Points the running session at a window, or the whole screen when `windowID` is nil.
    func setTarget(requestID: String, windowID: UInt32?) async throws
    /// Starts a remote session on the whole screen (`POST /v1/remote`): a request the human opened
    /// themselves, which the app opens like any other and resolves when they leave.
    func startRemote(device: String) async throws -> HelpRequest
    /// How a session ran, for the shed's log (`POST /v1/requests/{id}/report`).
    func report(requestID: String, json: Data) async throws

    #if os(iOS)
    /// The command waiting for root, or the setup of the key that approves it (`GET /v1/requests/{id}/sudo`).
    func sudo(requestID: String) async throws -> SudoRequest
    func answerSudo(requestID: String, _ answer: PasskeyAnswer) async throws
    #endif

    /// A fresh transport for one connection attempt to the request's window.
    @MainActor func makeTransport(requestID: String, viewport: Viewport?) -> SessionTransport
}

extension ShedService {
    /// Only a real shed keeps a log.
    func report(requestID: String, json: Data) async throws {}

    #if os(iOS)
    func sudo(requestID: String) async throws -> SudoRequest { throw ShedError.notFound }
    func answerSudo(requestID: String, _ answer: PasskeyAnswer) async throws { throw ShedError.notFound }
    #endif
}

extension ShedClient: ShedService {
    var id: String { host }

    @MainActor func makeTransport(requestID: String, viewport: Viewport?) -> SessionTransport {
        WebRTCTransport(client: self, requestID: requestID, viewport: viewport)
    }
}
