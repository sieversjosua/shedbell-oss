import Foundation

/// Address handling for a shed's tailnet address (IP or MagicDNS name).
enum ShedAddress {
    /// The single shed of earlier versions (migrated into `ShedStore`), and its display name and
    /// Tailscale owner from the pairing code. `-shedAddress <host>` still works as a launch argument.
    static let storageKey = "shedAddress"
    static let nameKey = "shedName"
    static let ownerKey = "shedOwner"
    #if DEBUG
    /// `-shedPort <port>` reaches a second daemon on a shed whose own one is in use.
    static let port: Int = {
        let port = UserDefaults.standard.integer(forKey: "shedPort")
        return port > 0 ? port : 8640
    }()
    #else
    static let port = 8640
    #endif

    /// Trims what people tend to paste: whitespace, a scheme, a path, the API port.
    static func normalize(_ raw: String) -> String {
        var host = raw.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        for scheme in ["http://", "https://"] where host.hasPrefix(scheme) {
            host.removeFirst(scheme.count)
        }
        if let slash = host.firstIndex(of: "/") { host = String(host[..<slash]) }
        if host.hasSuffix(":\(port)") { host.removeLast(":\(port)".count) }
        if host.hasSuffix(".") { host.removeLast() }
        return host
    }

    static func isValid(_ host: String) -> Bool {
        let allowed = CharacterSet(charactersIn: "abcdefghijklmnopqrstuvwxyz0123456789.-:[]")
        return !host.isEmpty && host.unicodeScalars.allSatisfy(allowed.contains)
    }

    /// The host as it appears in a URL (IPv6 literals need brackets).
    static func urlHost(_ host: String) -> String {
        host.contains(":") && !host.hasPrefix("[") ? "[\(host)]" : host
    }
}
