import Foundation

/// A Mac this iPhone is paired with. The host (MagicDNS name or tailnet IP) is its identity, and
/// the `ShedService.id` of its client.
struct PairedShed: Codable, Identifiable, Hashable, Sendable {
    var host: String
    /// The Mac's name from the pairing code; nil after typing the address.
    var name: String?
    /// Tailscale login the shed accepts, from the pairing code.
    var owner: String?
    var pairedAt: Date

    var id: String { host }

    /// "Mac mini", or the host's first label (or the IP) after typing the address.
    var displayName: String {
        if let name, !name.isEmpty { return name }
        if PairingLink.isIPv4(host) || host.contains(":") { return host }
        return String(host.prefix { $0 != "." })
    }

    init(host: String, name: String? = nil, owner: String? = nil, pairedAt: Date = .now) {
        self.host = host
        self.name = name
        self.owner = owner
        self.pairedAt = pairedAt
    }

    private enum CodingKeys: String, CodingKey {
        case host, name, owner, pairedAt
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        host = ShedAddress.normalize(try c.decode(String.self, forKey: .host))
        guard ShedAddress.isValid(host) else {
            throw DecodingError.dataCorruptedError(forKey: .host, in: c, debugDescription: "invalid host")
        }
        name = try c.decodeIfPresent(String.self, forKey: .name).flatMap { $0.isEmpty ? nil : $0 }
        owner = try c.decodeIfPresent(String.self, forKey: .owner).flatMap { $0.isEmpty ? nil : $0 }
        pairedAt = (try? c.decodeIfPresent(Date.self, forKey: .pairedAt)) ?? .distantPast
    }
}

/// The paired sheds, in pairing order, kept in UserDefaults (JSON under `pairedSheds`). Pairing
/// adds a shed or updates the one it matches; it never replaces the others.
@MainActor
final class ShedStore: ObservableObject {
    static let storageKey = "pairedSheds"

    @Published private(set) var sheds: [PairedShed] {
        didSet { save() }
    }

    /// Nil: in memory only (launch-argument overrides, screenshots).
    private let defaults: UserDefaults?

    /// Loads the list, migrating the single shed of earlier versions on first launch. A
    /// `-shedAddress <host>` launch argument (UI tests, screenshots; empty for none) stands in for
    /// the list without touching it.
    init(defaults: UserDefaults = .standard, now: Date = .now) {
        if let host = defaults.volatileDomain(forName: UserDefaults.argumentDomain)[ShedAddress.storageKey] as? String {
            let host = ShedAddress.normalize(host)
            self.defaults = nil
            sheds = ShedAddress.isValid(host) ? [PairedShed(host: host, pairedAt: now)] : []
            return
        }
        self.defaults = defaults
        if let stored = Self.load(from: defaults) {
            sheds = stored
        } else {
            sheds = Self.migrate(defaults, now: now)
            save()
        }
    }

    /// A list that is never saved.
    init(inMemory sheds: [PairedShed]) {
        defaults = nil
        self.sheds = sheds
    }

    var hosts: [String] { sheds.map(\.host) }

    /// Adds the shed, or updates the one it matches. Returns the saved entry.
    @discardableResult
    func pair(host: String, link: PairingLink?, at date: Date = .now) -> PairedShed {
        let (list, shed) = Self.pairing(host: host, link: link, at: date, into: sheds)
        sheds = list
        return shed
    }

    func remove(host: String) {
        sheds.removeAll { $0.host == host }
    }

    // MARK: - Rules

    /// The pairing rule: a shed matches when its host is one of the code's addresses (or the typed
    /// one), or when it has the same name and isn't owned by a different Tailscale account. A match
    /// is updated in place (keeping what the new pairing doesn't say, e.g. the name after typing the
    /// address); further matches are duplicates of the same Mac and go. Otherwise the shed is added.
    nonisolated static func pairing(
        host: String, link: PairingLink?, at date: Date, into list: [PairedShed]
    ) -> (list: [PairedShed], shed: PairedShed) {
        let addresses = Set([host] + (link?.candidates ?? []))
        let name = link?.name
        let owner = link?.owner
        func matches(_ shed: PairedShed) -> Bool {
            if addresses.contains(shed.host) { return true }
            guard let name, shed.name == name else { return false }
            return owner == nil || shed.owner == nil || shed.owner == owner
        }
        guard let index = list.firstIndex(where: matches) else {
            let shed = PairedShed(host: host, name: name, owner: owner, pairedAt: date)
            return (list + [shed], shed)
        }
        let existing = list[index]
        let shed = PairedShed(
            host: host, name: name ?? existing.name, owner: owner ?? existing.owner, pairedAt: date)
        var result = list
        result[index] = shed
        result = result.enumerated().filter { $0.offset == index || !matches($0.element) }.map(\.element)
        return (result, shed)
    }

    // MARK: - Storage

    /// Nil when nothing was stored yet (or it can't be read).
    private static func load(from defaults: UserDefaults) -> [PairedShed]? {
        guard let data = defaults.data(forKey: storageKey),
              let list = try? JSONDecoder().decode([Lossy<PairedShed>].self, from: data)
        else { return nil }
        return list.compactMap(\.value)
    }

    /// The single shed of earlier versions (address, name and owner keys), if there was one.
    private static func migrate(_ defaults: UserDefaults, now: Date) -> [PairedShed] {
        defer {
            for key in [ShedAddress.storageKey, ShedAddress.nameKey, ShedAddress.ownerKey] {
                defaults.removeObject(forKey: key)
            }
        }
        let host = ShedAddress.normalize(defaults.string(forKey: ShedAddress.storageKey) ?? "")
        guard ShedAddress.isValid(host) else { return [] }
        let text = { (key: String) in defaults.string(forKey: key).flatMap { $0.isEmpty ? nil : $0 } }
        return [PairedShed(host: host, name: text(ShedAddress.nameKey), owner: text(ShedAddress.ownerKey), pairedAt: now)]
    }

    private func save() {
        guard let defaults, let data = try? JSONEncoder().encode(sheds) else { return }
        defaults.set(data, forKey: Self.storageKey)
    }
}
