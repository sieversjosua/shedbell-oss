import Foundation

/// A help request from an agent on the shed, or a remote session the human started
/// (`Request` in docs/protocol.md).
struct HelpRequest: Decodable, Identifiable, Hashable, Sendable {
    enum Kind: String, Decodable, Sendable {
        case agent, remote
    }

    enum Status: String, Decodable, Sendable {
        case pending, resolved, declined, cancelled, unknown

        init(from decoder: Decoder) throws {
            let raw = try decoder.singleValueContainer().decode(String.self)
            self = Status(rawValue: raw) ?? .unknown
        }
    }

    let id: String
    /// `agent` when the shed doesn't say (sheds from before remote sessions).
    let kind: Kind
    let status: Status
    let reason: String
    let app: String?
    let title: String?
    let agent: String?
    let createdAt: Date?
    let updatedAt: Date?
    let note: String?
    /// The agent wants a short answer, e.g. "the code shown after signing in".
    let ask: String?
    let answer: String?
    /// Cancelled because its time ran out, not because the agent withdrew it.
    let expired: Bool
    /// The shed's screen was locked when it answered, so no session can open. Older sheds don't say.
    let screenLocked: Bool

    var isRemote: Bool { kind == .remote }

    /// Secondary line: who is asking and which window it is about.
    var context: String? {
        let parts = [agent, app, title].compactMap { $0 }.filter { !$0.isEmpty }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    private enum CodingKeys: String, CodingKey {
        case id, kind, status, reason, app, title, agent, note, ask, answer, expired
        case createdAt = "created_at"
        case updatedAt = "updated_at"
        case screenLocked = "screen_locked"
    }

    init(
        id: String, kind: Kind = .agent, status: Status, reason: String, app: String? = nil, title: String? = nil,
        agent: String? = nil, createdAt: Date? = nil, updatedAt: Date? = nil, note: String? = nil,
        ask: String? = nil, answer: String? = nil, expired: Bool = false, screenLocked: Bool = false
    ) {
        self.id = id
        self.kind = kind
        self.status = status
        self.reason = reason
        self.app = app
        self.title = title
        self.agent = agent
        self.createdAt = createdAt
        self.updatedAt = updatedAt
        self.note = note
        self.ask = ask
        self.answer = answer
        self.expired = expired
        self.screenLocked = screenLocked
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        kind = (try? c.decodeIfPresent(Kind.self, forKey: .kind)) ?? .agent
        status = try c.decodeIfPresent(Status.self, forKey: .status) ?? .unknown
        reason = try c.decodeIfPresent(String.self, forKey: .reason) ?? "An agent needs you"
        app = try c.decodeIfPresent(String.self, forKey: .app)
        title = try c.decodeIfPresent(String.self, forKey: .title)
        agent = try c.decodeIfPresent(String.self, forKey: .agent)
        note = try c.decodeIfPresent(String.self, forKey: .note)
        ask = try c.decodeIfPresent(String.self, forKey: .ask)
        answer = try c.decodeIfPresent(String.self, forKey: .answer)
        expired = (try? c.decodeIfPresent(Bool.self, forKey: .expired)) ?? false
        screenLocked = (try? c.decodeIfPresent(Bool.self, forKey: .screenLocked)) ?? false
        createdAt = try c.decodeIfPresent(Double.self, forKey: .createdAt)
            .map { Date(timeIntervalSince1970: $0 / 1000) }
        updatedAt = try c.decodeIfPresent(Double.self, forKey: .updatedAt)
            .map { Date(timeIntervalSince1970: $0 / 1000) }
    }
}

/// A request on a particular shed. Request ids are only unique per shed.
struct RequestKey: Hashable, Sendable {
    let shed: String
    let request: String
}

/// A request together with the shed it is on, as the inbox lists it.
struct ShedRequest: Identifiable, Hashable, Sendable {
    /// `ShedService.id` of the shed.
    let shedID: String
    let shedName: String
    let request: HelpRequest

    var id: RequestKey { RequestKey(shed: shedID, request: request.id) }
}

/// Decodes an array element as nil instead of failing the whole list.
struct Lossy<Value: Decodable>: Decodable {
    let value: Value?

    init(from decoder: Decoder) throws {
        value = try? Value(from: decoder)
    }
}
