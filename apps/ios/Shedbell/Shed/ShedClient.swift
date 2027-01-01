import Foundation

enum ShedError: LocalizedError, Equatable {
    case invalidAddress
    case unreachable
    /// The name didn't resolve: MagicDNS off, or the phone is on another tailnet.
    case hostNotFound
    case forbidden
    case notFound
    /// `message`: the shed's plain-text reason, when it sent one.
    case server(status: Int, message: String?)
    case badResponse
    /// The shed's Shedbell predates remote sessions.
    case remoteUnsupported

    /// An answer other than success, in the shed's words.
    static func refused(status: Int, text: String) -> ShedError {
        switch status {
        case 403: return .forbidden
        case 404: return .notFound
        default:
            let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
            return .server(status: status, message: text.isEmpty ? nil : text)
        }
    }

    var errorDescription: String? {
        switch self {
        case .invalidAddress:
            "That doesn't look like a tailnet address."
        case .unreachable:
            "Can't reach the shed. Check that Tailscale is on and Shedbell is running."
        case .hostNotFound:
            "Can't find the shed on your tailnet. Check that Tailscale is on and signed in to the shed's account."
        case .forbidden:
            "The shed only accepts its owner. Sign in to Tailscale with the same account."
        case .notFound:
            "The shed doesn't know this request."
        case .server(_, let message?):
            "The shed couldn't do it: \(message)"
        case .server(let status, nil):
            "The shed reported an error (HTTP \(status))."
        case .badResponse:
            "The shed sent an unexpected response."
        case .remoteUnsupported:
            "This shed's Shedbell is too old for remote sessions. Update it, then connect again."
        }
    }
}

/// HTTP client for the shed's tailnet API (docs/protocol.md). Throws `ShedError` or `CancellationError`.
struct ShedClient: Sendable {
    let host: String
    /// The paired shed's name, or the host.
    let displayName: String

    init(host: String, displayName: String? = nil) {
        self.host = host
        self.displayName = displayName ?? host
    }

    init(_ shed: PairedShed) {
        self.init(host: shed.host, displayName: shed.displayName)
    }

    private static let session: URLSession = {
        let config = URLSessionConfiguration.default
        config.timeoutIntervalForRequest = 6
        config.requestCachePolicy = .reloadIgnoringLocalCacheData
        config.urlCache = nil
        config.waitsForConnectivity = false
        return URLSession(configuration: config)
    }()

    private static let idAllowed = CharacterSet.alphanumerics.union(CharacterSet(charactersIn: "-_.~"))

    // MARK: - Endpoints

    /// `GET /v1/time`: the shed's clock in epoch ms. Doubles as a reachability check.
    func serverTime() async throws -> Double {
        let data = try await perform("GET", "/v1/time")
        let text = String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
        guard let ms = Double(text) else { throw ShedError.badResponse }
        return ms
    }

    /// Pending and recently closed requests, newest first.
    func inbox(after revision: UInt64?) async throws -> InboxSnapshot {
        let query = revision.map { "&since=\($0)" } ?? ""
        // The daemon holds an unchanged list for up to 15 seconds.
        let (data, response) = try await performWithResponse(
            "GET", "/v1/requests?all=1" + query, timeout: revision == nil ? nil : 21)
        let requests = try decode([Lossy<HelpRequest>].self, from: data).compactMap(\.value)
        let next = response.value(forHTTPHeaderField: "X-Shedbell-Revision").flatMap(UInt64.init)
        return InboxSnapshot(requests: requests, revision: next)
    }

    func request(id: String) async throws -> HelpRequest {
        try decode(HelpRequest.self, from: try await perform("GET", "/v1/requests/\(escape(id))"))
    }

    #if os(iOS)
    func approval(id: String) async throws -> LoginApproval {
        try decode(LoginApproval.self, from: try await perform("GET", "/v1/requests/\(escape(id))/1password"))
    }

    func confirmApproval(id: String, accessRequestId: String) async throws {
        _ = try await perform(
            "POST", "/v1/requests/\(escape(id))/1password", body: try encode(["accessRequestId": accessRequestId]))
    }

    func sudo(requestID: String) async throws -> SudoRequest {
        try decode(SudoRequest.self, from: try await perform("GET", "/v1/requests/\(escape(requestID))/sudo"))
    }

    func answerSudo(requestID: String, _ answer: PasskeyAnswer) async throws {
        _ = try await perform("POST", "/v1/requests/\(escape(requestID))/sudo", body: try encode(answer))
    }

    #endif

    /// Posts the SDP offer and returns the answer JSON verbatim. Starting capture can take a moment.
    /// `instead`: the key of an express opening that got no answer.
    func openSession(requestID: String, offer: String, viewport: Viewport?, instead: String? = nil) async throws -> String {
        var query: [String] = []
        if let viewport {
            query = ["w=\(Int(viewport.size.width))", "h=\(Int(viewport.size.height))", "density=\(viewport.roundedDensity)"]
        }
        if let instead { query.append("instead=\(escape(instead))") }
        let path = "/v1/requests/\(escape(requestID))/session" + (query.isEmpty ? "" : "?" + query.joined(separator: "&"))
        let data = try await perform("POST", path, body: Data(offer.utf8), timeout: 15)
        let answer = String(decoding: data, as: UTF8.self)
        guard !answer.isEmpty else { throw ShedError.badResponse }
        return answer
    }

    func startRemote(device: String) async throws -> HelpRequest {
        let body = try encode(RemoteStart(device: device))
        do {
            return try decode(HelpRequest.self, from: try await perform("POST", "/v1/remote", body: body, timeout: 10))
        } catch ShedError.notFound, ShedError.server(405, _) {
            throw ShedError.remoteUnsupported
        }
    }

    func resolve(requestID: String, note: String? = nil, answer: String? = nil) async throws {
        _ = try await perform(
            "POST", "/v1/requests/\(escape(requestID))/resolve", body: try encode(Note(note: note, answer: answer)))
    }

    /// How a session ran, or a benchmark's numbers (JSON); logged by the shed.
    func report(requestID: String, json: Data) async throws {
        _ = try await perform("POST", "/v1/requests/\(escape(requestID))/report", body: json)
    }

    /// Windows on the shed that a running session can switch to.
    /// Text the human copied on the shed (≤ 256 KB), or nil when nothing usable is copied.
    func clipboard(requestID: String) async throws -> String? {
        do {
            let data = try await perform("GET", "/v1/requests/\(escape(requestID))/clipboard")
            let text = try decode(Clipboard.self, from: data).text
            return text.isEmpty ? nil : text
        } catch ShedError.notFound {
            return nil
        }
    }

    func windows(requestID: String) async throws -> [ShedWindow] {
        let data = try await perform("GET", "/v1/requests/\(escape(requestID))/windows")
        return try decode([ShedWindow].self, from: data)
    }

    /// Points the running session at a window, or the whole screen when `windowID` is nil.
    func setTarget(requestID: String, windowID: UInt32?) async throws {
        let body = Target(window: windowID, screen: windowID == nil)
        _ = try await perform("POST", "/v1/requests/\(escape(requestID))/target", body: try encode(body), timeout: 10)
    }

    func decline(requestID: String, note: String? = nil) async throws {
        _ = try await perform(
            "POST", "/v1/requests/\(escape(requestID))/decline", body: try encode(Note(note: note, answer: nil)))
    }

    /// Registers this phone for pushes. The shed uses `pushHandle` via the push relay, or
    /// `apnsToken` when it pushes directly (developer mode); a nil handle is simply left out.
    func registerDevice(pushHandle: String?, apnsToken: String, environment: String, name: String) async throws {
        let body = Device(pushHandle: pushHandle, apnsToken: apnsToken, environment: environment, name: name)
        _ = try await perform("POST", "/v1/devices", body: try encode(body))
    }

    // MARK: - Plumbing

    private struct Note: Encodable {
        let note: String?
        let answer: String?
    }

    private struct RemoteStart: Encodable {
        let device: String
    }

    private struct Clipboard: Decodable {
        let text: String
    }

    private struct Target: Encodable {
        let window: UInt32?
        let screen: Bool
    }

    private struct Device: Encodable {
        let pushHandle: String?
        let apnsToken: String
        let environment: String
        let name: String

        enum CodingKeys: String, CodingKey {
            case pushHandle = "push_handle", apnsToken = "apns_token", environment, name
        }
    }

    private func escape(_ id: String) -> String {
        id.addingPercentEncoding(withAllowedCharacters: Self.idAllowed) ?? id
    }

    private func perform(
        _ method: String, _ path: String, body: Data? = nil, timeout: TimeInterval? = nil
    ) async throws -> Data {
        try await performWithResponse(method, path, body: body, timeout: timeout).0
    }

    private func performWithResponse(
        _ method: String, _ path: String, body: Data? = nil, timeout: TimeInterval? = nil
    ) async throws -> (Data, HTTPURLResponse) {
        guard ShedAddress.isValid(host),
              let url = URL(string: "http://\(ShedAddress.urlHost(host)):\(ShedAddress.port)\(path)")
        else { throw ShedError.invalidAddress }
        var request = URLRequest(url: url)
        request.httpMethod = method
        if let timeout { request.timeoutInterval = timeout }
        if let body {
            request.httpBody = body
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }

        let data: Data
        let response: URLResponse
        do {
            (data, response) = try await Self.session.data(for: request)
        } catch let error as URLError where error.code == .cancelled {
            throw CancellationError()
        } catch let error as URLError where error.code == .cannotFindHost || error.code == .dnsLookupFailed {
            throw ShedError.hostNotFound
        } catch {
            if Task.isCancelled { throw CancellationError() }
            throw ShedError.unreachable
        }
        guard let http = response as? HTTPURLResponse else { throw ShedError.badResponse }
        switch http.statusCode {
        case 200..<300:
            Express.shared.heard(http, from: host)
            return (data, http)
        default: throw ShedError.refused(status: http.statusCode, text: String(decoding: data.prefix(300), as: UTF8.self))
        }
    }

    private func decode<T: Decodable>(_ type: T.Type, from data: Data) throws -> T {
        do { return try JSONDecoder().decode(type, from: data) } catch { throw ShedError.badResponse }
    }

    private func encode<T: Encodable>(_ value: T) throws -> Data {
        do { return try JSONEncoder().encode(value) } catch { throw ShedError.badResponse }
    }
}

/// A window on the shed (`GET /v1/requests/{id}/windows`).
struct ShedWindow: Decodable, Identifiable, Hashable, Sendable {
    let id: UInt32
    let app: String
    let title: String
}
