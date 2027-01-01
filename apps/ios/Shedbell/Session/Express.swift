import Foundation

/// Which sheds open a session with a single packet (docs/protocol.md, "Express opening"). Kept across
/// launches: a push often starts the app, and then this is the first thing it asks the shed.
struct Express: @unchecked Sendable {
    static let shared = Express(defaults: .standard)

    /// A path that lets the shed's HTTP through this quickly would have let the packet through too.
    static let promptAnswer: Duration = .seconds(2)
    /// How long a shed that gets no packets (a firewall) is left alone, the first time and at most.
    private static let pause: TimeInterval = 600
    private static let longestPause: TimeInterval = 86400
    private static let header = "Shedbell-Express"
    private static let sheds = "expressSheds"
    private static let blocked = "expressBlocked"

    let defaults: UserDefaults

    /// Every answer of a shed says whether it can.
    func heard(_ response: HTTPURLResponse, from host: String) {
        let offers = response.value(forHTTPHeaderField: Self.header) == "1"
        var known = defaults.stringArray(forKey: Self.sheds) ?? []
        guard offers != known.contains(host) else { return }
        if offers { known.append(host) } else { known.removeAll { $0 == host } }
        defaults.set(known, forKey: Self.sheds)
        unblock(host)
    }

    func isOpen(to host: String, now: Date = .now) -> Bool {
        guard defaults.stringArray(forKey: Self.sheds)?.contains(host) == true else { return false }
        guard let until = blocks[host]?.first else { return true }
        // Not for longer than it should be, if the clock was set back.
        return until <= now.timeIntervalSince1970 || until > now.timeIntervalSince1970 + Self.longestPause
    }

    func worked(with host: String) {
        if blocks[host] != nil { unblock(host) }
    }

    /// The shed didn't answer the packet, but HTTP after `time`. Slow means that the path was still coming up.
    func wasSilent(_ host: String, thenAnsweredIn time: Duration, now: Date = .now) {
        guard time <= Self.promptAnswer else { return }
        // Each time in a row six times as long: asking in vain costs a second and a half.
        let times = (blocks[host]?.last ?? 0) + 1
        let pause = min(Self.pause * pow(6, times - 1), Self.longestPause)
        defaults.set(blocks.merging([host: [now.timeIntervalSince1970 + pause, times]]) { $1 }, forKey: Self.blocked)
    }

    private func unblock(_ host: String) {
        defaults.set(blocks.filter { $0.key != host }, forKey: Self.blocked)
    }

    /// Until when, and how often in a row it was silent.
    private var blocks: [String: [Double]] { defaults.dictionary(forKey: Self.blocked) as? [String: [Double]] ?? [:] }
}

/// What came of asking with a single packet (`SB_STATE_ANSWERED`).
struct ExpressAnswer: Decodable, Equatable {
    let status: Int
    let text: String

    /// Nobody answered; `/session` needs this key, or a late packet would end the session opened there.
    var unansweredKey: String? { status == 0 ? text : nil }
    /// The same errors as over HTTP.
    var refusal: ShedError? { status == 0 || status == 200 ? nil : .refused(status: status, text: text) }
}
