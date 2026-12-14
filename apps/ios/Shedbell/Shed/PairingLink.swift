import Foundation

/// `shedbell://pair?v=1&host=…&ip=…&name=…&owner=…`, shown as a QR code by the Mac app
/// ("Pairing (QR)" in docs/protocol.md). Carries no secret: the shed only accepts its Tailscale owner.
struct PairingLink: Equatable, Hashable, Sendable {
    enum ParseError: Error, Equatable {
        /// Not a Shedbell pairing link at all (another QR code, a web link, …).
        case notPairing
        /// Made by a newer Shedbell than this app understands.
        case unsupportedVersion
        /// A pairing link without a usable address.
        case missingAddress
    }

    static let scheme = "shedbell"
    static let supportedVersion = 1

    /// MagicDNS name, normalized.
    let host: String?
    /// Tailnet IPv4 address.
    let ip: String?
    /// The shed's display name, e.g. "Mac mini".
    let name: String
    /// Tailscale login the shed accepts, e.g. "alex@example.com".
    let owner: String?

    /// Addresses to try, best first: the name survives IP changes, the IP works without MagicDNS.
    var candidates: [String] {
        var seen = Set<String>()
        return [host, ip].compactMap { $0 }.filter { seen.insert($0).inserted }
    }

    init(host: String?, ip: String?, name: String, owner: String?) {
        self.host = host
        self.ip = ip
        self.name = name
        self.owner = owner
    }

    init(string: String) throws {
        guard let url = URL(string: string.trimmingCharacters(in: .whitespacesAndNewlines)) else {
            throw ParseError.notPairing
        }
        try self.init(url: url)
    }

    init(url: URL) throws {
        guard let components = URLComponents(url: url, resolvingAgainstBaseURL: false),
              components.scheme?.lowercased() == Self.scheme,
              Self.action(of: components) == "pair"
        else { throw ParseError.notPairing }

        // First occurrence wins; unknown parameters are ignored so later versions can add fields.
        var query: [String: String] = [:]
        for item in components.queryItems ?? [] where query[item.name.lowercased()] == nil {
            query[item.name.lowercased()] = item.value?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        }

        if let raw = query["v"], !raw.isEmpty {
            guard let version = Int(raw), version >= 1 else { throw ParseError.notPairing }
            guard version <= Self.supportedVersion else { throw ParseError.unsupportedVersion }
        }

        let host = query["host"].map(ShedAddress.normalize).flatMap { value -> String? in
            ShedAddress.isValid(value) && !Self.isIPv4(value) ? value : nil
        }
        let ip = query["ip"].map(ShedAddress.normalize).flatMap { Self.isIPv4($0) ? $0 : nil }
        guard host != nil || ip != nil else { throw ParseError.missingAddress }

        let owner = query["owner"].flatMap { $0.isEmpty ? nil : String($0.prefix(128)) }
        let fallbackName = host.map { String($0.prefix { $0 != "." }) } ?? ip ?? "your shed"
        let name = query["name"].flatMap { $0.isEmpty ? nil : String($0.prefix(64)) } ?? fallbackName

        self.init(host: host, ip: ip, name: name, owner: owner)
    }

    /// `shedbell://pair?…` puts "pair" in the host; `shedbell:pair?…` and `shedbell:///pair?…` in the path.
    private static func action(of components: URLComponents) -> String {
        if let host = components.host, !host.isEmpty { return host.lowercased() }
        return components.path.trimmingCharacters(in: CharacterSet(charactersIn: "/")).lowercased()
    }

    static func isIPv4(_ value: String) -> Bool {
        let parts = value.split(separator: ".", omittingEmptySubsequences: false)
        return parts.count == 4 && parts.allSatisfy { part in
            !part.isEmpty && part.count <= 3 && part.allSatisfy(\.isASCII) && part.allSatisfy(\.isNumber)
                && (Int(part) ?? 256) <= 255
        }
    }
}
