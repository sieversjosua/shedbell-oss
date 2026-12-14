import Foundation

/// Line-based edits of `~/.codex/config.toml`, so comments and unrelated tables stay untouched.
enum CodexConfig {
    static let table = "mcp_servers.shedbell"

    /// The block Codex needs. `tool_timeout_sec` must exceed the MCP server's longest wait (600 s).
    static func block(command: String) -> String {
        """
        [\(table)]
        command = \(tomlString(command))
        args = ["mcp"]
        tool_timeout_sec = 660

        [\(table).env]
        SHEDBELL_AGENT = "Codex"
        """
    }

    /// The `command` of an existing `[mcp_servers.shedbell]` table, if any.
    static func command(in text: String) -> String? {
        var inTable = false
        for line in text.split(separator: "\n", omittingEmptySubsequences: false) {
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            if let header = tableHeader(trimmed) {
                inTable = header == table
                continue
            }
            guard inTable, trimmed.hasPrefix("command") else { continue }
            let rest = trimmed.dropFirst("command".count).trimmingCharacters(in: .whitespaces)
            guard rest.hasPrefix("=") else { continue }
            return parseTomlString(rest.dropFirst().trimmingCharacters(in: .whitespaces))
        }
        return nil
    }

    /// Replaces (or appends) the shedbell table and its sub-tables; everything else is kept verbatim.
    static func upsert(in text: String, command: String) -> String {
        var kept: [Substring] = []
        var skipping = false
        for line in text.split(separator: "\n", omittingEmptySubsequences: false) {
            if let header = tableHeader(line.trimmingCharacters(in: .whitespaces)) {
                skipping = header == table || header.hasPrefix(table + ".")
            }
            if !skipping { kept.append(line) }
        }
        var body = kept.joined(separator: "\n")
        while body.hasSuffix("\n\n") { body.removeLast() }
        if !body.isEmpty, !body.hasSuffix("\n") { body += "\n" }
        if !body.isEmpty { body += "\n" }
        return body + block(command: command) + "\n"
    }

    private static func tableHeader(_ line: String) -> String? {
        guard line.hasPrefix("["), let close = line.firstIndex(of: "]") else { return nil }
        var name = line[line.index(after: line.startIndex)..<close]
        if name.hasPrefix("[") { name = name.dropFirst() } // array of tables
        return name.trimmingCharacters(in: .whitespaces)
    }

    private static func tomlString(_ s: String) -> String {
        "\"" + s.replacingOccurrences(of: "\\", with: "\\\\").replacingOccurrences(of: "\"", with: "\\\"") + "\""
    }

    private static func parseTomlString(_ s: String) -> String? {
        guard s.count >= 2 else { return nil }
        let quote = s.first
        guard quote == "\"" || quote == "'" else { return nil }
        var value = ""
        var escaped = false
        for ch in s.dropFirst() {
            if escaped { value.append(ch); escaped = false; continue }
            if ch == "\\", quote == "\"" { escaped = true; continue }
            if ch == quote { return value }
            value.append(ch)
        }
        return nil
    }
}
