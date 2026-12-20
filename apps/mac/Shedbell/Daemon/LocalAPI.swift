import Foundation

/// The daemon's local API (127.0.0.1:8641). Contract: docs/protocol.md, "Shed status".
struct ShedStatus: Decodable, Equatable {
    struct Tailscale: Decodable, Equatable {
        var ok: Bool
        var ip: String?
        var host: String?
        var owner: String?
        var error: String?
    }

    struct Permissions: Decodable, Equatable {
        var screenRecording: Bool
        var accessibility: Bool
    }

    struct Push: Decodable, Equatable {
        var mode: String
        var devices: Int
    }

    var version: String
    var tailscale: Tailscale
    var permissions: Permissions
    var push: Push
    var pending: Int
    var sessionActive: Bool
    var stayAwake: StayAwake?

    struct StayAwake: Decodable, Equatable {
        var whileAgents: Bool
        var agentsWorking: Bool
    }
}

struct LocalRequest: Decodable, Equatable, Identifiable {
    var id: String
    var status: String
    var reason: String
    var app: String?
    var title: String?
    var agent: String?
    var createdAt: UInt64
    var updatedAt: UInt64
    var ask: String?

    var created: Date { Date(timeIntervalSince1970: TimeInterval(createdAt) / 1000) }
}

struct Pairing: Decodable, Equatable {
    var url: String
}

enum LocalAPIError: Error, LocalizedError {
    case unreachable
    case status(Int, String)

    var errorDescription: String? {
        switch self {
        case .unreachable: return "Shedbell's daemon is not responding."
        case let .status(code, body): return body.isEmpty ? "HTTP \(code)" : body
        }
    }
}

struct LocalAPI {
    static let base = URL(string: "http://127.0.0.1:8641")!

    private let session: URLSession = {
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 3
        config.timeoutIntervalForResource = 5
        return URLSession(configuration: config)
    }()

    private let decoder: JSONDecoder = {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return decoder
    }()

    func status() async throws -> ShedStatus {
        try await get("/v1/status")
    }

    func pairing() async throws -> Pairing {
        try await get("/v1/pairing")
    }

    func pendingRequests() async throws -> [LocalRequest] {
        try await get("/v1/requests")
    }

    func cancel(_ id: String) async throws {
        var request = URLRequest(url: Self.base.appending(path: "/v1/requests/\(id)/cancel"))
        request.httpMethod = "POST"
        _ = try await perform(request)
    }

    private func get<T: Decodable>(_ path: String) async throws -> T {
        let data = try await perform(URLRequest(url: Self.base.appending(path: path)))
        return try decoder.decode(T.self, from: data)
    }

    private func perform(_ request: URLRequest) async throws -> Data {
        let (data, response): (Data, URLResponse)
        do {
            (data, response) = try await session.data(for: request)
        } catch {
            throw LocalAPIError.unreachable
        }
        guard let http = response as? HTTPURLResponse else { throw LocalAPIError.unreachable }
        guard (200..<300).contains(http.statusCode) else {
            throw LocalAPIError.status(http.statusCode, String(decoding: data, as: UTF8.self))
        }
        return data
    }
}
