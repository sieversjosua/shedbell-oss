import Foundation

/// Status of one agent's MCP wiring to Shedbell.
enum AgentStatus: Equatable {
    case notInstalled
    case notConnected
    case outdated(String)
    /// MCP is wired, but the rule (or Claude Code's hooks) is missing; says what.
    case incomplete(String)
    case connected
    case inherited(from: [String])

    var isConnected: Bool {
        switch self {
        case .connected, .inherited: return true
        default: return false
        }
    }
}

enum AgentKind: String, CaseIterable, Identifiable {
    case claudeCode = "Claude Code"
    case codex = "Codex"
    case t3 = "T3 Code"

    var id: String { rawValue }
}

enum AgentError: Error, LocalizedError {
    case cliNotFound(String)
    case commandFailed(String)
    case io(String)
    case notInApplications

    var errorDescription: String? {
        switch self {
        case let .cliNotFound(name): return "\(name) was not found on this Mac."
        case let .commandFailed(output): return output
        case let .io(message): return message
        case .notInApplications: return "Move Shedbell to the Applications folder first: agents keep the path they connect to."
        }
    }
}

/// Wires agents to the MCP server. `home` is injectable so tests never touch the real configs.
struct AgentConnector {
    var home: URL = FileManager.default.homeDirectoryForCurrentUser
    /// The command agents run: `<Shedbell.app>/Contents/Helpers/shedbell mcp`.
    var mcpExecutable: String = DaemonSupervisor.executable.path

    static let installedPath = "/Applications/Shedbell.app/Contents/Helpers/shedbell"
    var isInstalledInApplications: Bool { mcpExecutable == Self.installedPath }

    // MARK: Status

    func status(of kind: AgentKind) -> AgentStatus {
        switch kind {
        case .claudeCode: return claudeStatus()
        case .codex: return codexStatus()
        case .t3:
            let sources = [AgentKind.claudeCode, .codex].filter { status(of: $0).isConnected }
            return sources.isEmpty ? .notConnected : .inherited(from: sources.map(\.rawValue))
        }
    }

    private func claudeStatus() -> AgentStatus {
        guard claudeExecutable() != nil else { return .notInstalled }
        guard let command = claudeCommand() else { return .notConnected }
        guard command == mcpExecutable else { return .outdated(command) }
        var missing: [String] = []
        if !ClaudeHooks.isPresent(in: readJSON(claudeSettings) ?? [:], executable: mcpExecutable) { missing.append("hooks") }
        if !AgentRule.isPresent(in: readText(claudeRules)) { missing.append("the rule in CLAUDE.md") }
        return missing.isEmpty ? .connected : .incomplete(missing.joined(separator: " and "))
    }

    private static let parsedLock = NSLock()
    nonisolated(unsafe) private static var parsed: [String: (modified: Date, size: Int, command: String?)] = [:]

    /// The Shedbell command in ~/.claude.json, nil if there is none. Claude Code keeps its history in
    /// that file and it grows to many megabytes, so it is only parsed again once it changed.
    private func claudeCommand() -> String? {
        let path = home.appending(path: ".claude.json").resolvingSymlinksInPath().path
        guard let attributes = try? FileManager.default.attributesOfItem(atPath: path),
              let modified = attributes[.modificationDate] as? Date, let size = attributes[.size] as? Int else { return nil }
        Self.parsedLock.lock()
        defer { Self.parsedLock.unlock() }
        if let last = Self.parsed[path], last.modified == modified, last.size == size { return last.command }
        guard let data = FileManager.default.contents(atPath: path) else { return nil }
        let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        let shedbell = (json?["mcpServers"] as? [String: Any])?["shedbell"] as? [String: Any]
        let command = shedbell.map { $0["command"] as? String ?? "" }
        Self.parsed[path] = (modified, size, command)
        return command
    }

    private func codexStatus() -> AgentStatus {
        let dir = home.appending(path: ".codex")
        guard FileManager.default.fileExists(atPath: dir.path) || codexExecutable() != nil else { return .notInstalled }
        let text = (try? String(contentsOf: dir.appending(path: "config.toml"), encoding: .utf8)) ?? ""
        guard let command = CodexConfig.command(in: text) else { return .notConnected }
        guard command == mcpExecutable else { return .outdated(command) }
        return AgentRule.isPresent(in: readText(codexRules)) ? .connected : .incomplete("the rule in AGENTS.md")
    }

    // MARK: Connect

    func connect(_ kind: AgentKind) async throws {
        // A copy on the disk image or in Downloads would leave agents with a path that goes away.
        guard isInstalledInApplications else { throw AgentError.notInApplications }
        switch kind {
        case .claudeCode: try await connectClaude()
        case .codex: try connectCodex()
        case .t3: break
        }
    }

    /// `claude mcp add --scope user shedbell` via the CLI, so its own config rules apply; then the
    /// hooks in ~/.claude/settings.json and the rule in ~/.claude/CLAUDE.md.
    private func connectClaude() async throws {
        guard let claude = claudeExecutable() else { throw AgentError.cliNotFound("Claude Code") }
        let status = claudeStatus()
        if case .outdated = status {
            _ = try? await Shell.run(claude, ["mcp", "remove", "--scope", "user", "shedbell"], home: home)
        }
        if case .incomplete = status {} else {
            // Name first: `--env` is variadic and would swallow it.
            let args = ["mcp", "add", "shedbell", "--scope", "user", "--env", "SHEDBELL_AGENT=Claude Code", "--", mcpExecutable, "mcp"]
            let result = try await Shell.run(claude, args, home: home)
            guard result.exitCode == 0 else { throw AgentError.commandFailed(result.output) }
        }
        try installClaudeExtras()
    }

    func installClaudeExtras() throws {
        guard let current = readJSON(claudeSettings) else {
            throw AgentError.io("~/.claude/settings.json is not valid JSON, so it was left unchanged. Fix it, then press Update.")
        }
        let settings = ClaudeHooks.upsert(in: current, executable: mcpExecutable)
        guard let data = try? JSONSerialization.data(withJSONObject: settings, options: [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]) else {
            throw AgentError.io("Could not encode ~/.claude/settings.json")
        }
        try write(String(decoding: data, as: UTF8.self) + "\n", to: claudeSettings)
        try write(AgentRule.upsert(in: readText(claudeRules)), to: claudeRules)
    }

    private var claudeSettings: URL { home.appending(path: ".claude/settings.json") }
    private var claudeRules: URL { home.appending(path: ".claude/CLAUDE.md") }
    private var codexRules: URL { home.appending(path: ".codex/AGENTS.md") }

    private func readText(_ file: URL) -> String {
        (try? String(contentsOf: file, encoding: .utf8)) ?? ""
    }

    /// The file's JSON object, empty if there is no file; nil if it holds anything else.
    private func readJSON(_ file: URL) -> [String: Any]? {
        guard let data = try? Data(contentsOf: file), !data.isEmpty else { return [:] }
        return (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
    }

    /// Writes `text` unless the file already says exactly that; keeps a timestamped backup first,
    /// with the original's permissions (configs can hold tokens). Writes through symlinks, as
    /// dotfile setups use them, and leaves a file alone that it couldn't read as text.
    private func write(_ text: String, to file: URL) throws {
        let target = file.resolvingSymlinksInPath()
        let existing = readText(target)
        guard text != existing else { return }
        do {
            try FileManager.default.createDirectory(at: target.deletingLastPathComponent(), withIntermediateDirectories: true)
            let size = (try? target.resourceValues(forKeys: [.fileSizeKey]))?.fileSize ?? 0
            if existing.isEmpty, size > 0 {
                throw AgentError.io("\(file.path) is not UTF-8 text, so it was left unchanged.")
            }
            if size > 0 {
                let stamp = ISO8601DateFormatter().string(from: Date()).replacingOccurrences(of: ":", with: "")
                let backup = file.deletingLastPathComponent().appending(path: "\(file.lastPathComponent).bak-shedbell-\(stamp)")
                try FileManager.default.copyItem(at: target, to: backup)
            }
            try text.write(to: target, atomically: true, encoding: .utf8)
        } catch let error as AgentError {
            throw error
        } catch {
            throw AgentError.io(error.localizedDescription)
        }
    }

    /// Edits `~/.codex/config.toml` and `~/.codex/AGENTS.md`, with backups (see `write`).
    func connectCodex() throws {
        let file = home.appending(path: ".codex/config.toml")
        try write(CodexConfig.upsert(in: readText(file), command: mcpExecutable), to: file)
        try write(AgentRule.upsert(in: readText(codexRules)), to: codexRules)
    }

    // MARK: Executables

    func claudeExecutable() -> String? {
        Shell.find("claude", home: home, extra: [home.appending(path: ".claude/local/claude").path])
    }

    func codexExecutable() -> String? {
        Shell.find("codex", home: home)
    }

    static func t3Installed() -> Bool {
        let apps = (try? FileManager.default.contentsOfDirectory(atPath: "/Applications")) ?? []
        return apps.contains { $0.hasPrefix("T3 Code") && $0.hasSuffix(".app") }
    }
}

enum Shell {
    struct Result {
        var exitCode: Int32
        var output: String
    }

    private static let cache = NSLock()
    nonisolated(unsafe) private static var found: [String: (Date, String?)] = [:]
    private static let cacheTTL: TimeInterval = 30

    /// Looks in the usual install locations first, then asks a login shell (slower, PATH-aware).
    /// Results are cached briefly: status polls must not spawn shells.
    static func find(_ name: String, home: URL, extra: [String] = []) -> String? {
        let key = "\(home.path)|\(name)"
        cache.lock()
        if let (at, path) = found[key], Date().timeIntervalSince(at) < cacheTTL {
            cache.unlock()
            return path
        }
        cache.unlock()
        let path = locate(name, home: home, extra: extra)
        cache.lock()
        found[key] = (Date(), path)
        cache.unlock()
        return path
    }

    private static func locate(_ name: String, home: URL, extra: [String]) -> String? {
        // Version managers and the like usually join PATH in .zshrc, which a login shell doesn't read.
        let nvm = home.appending(path: ".nvm/versions/node")
        let nodes = ((try? FileManager.default.contentsOfDirectory(atPath: nvm.path)) ?? [])
            .sorted { $0.compare($1, options: .numeric) == .orderedDescending }
        let candidates = extra + [
            home.appending(path: ".local/bin/\(name)").path,
            "/opt/homebrew/bin/\(name)",
            "/usr/local/bin/\(name)",
            home.appending(path: ".npm-global/bin/\(name)").path,
            home.appending(path: ".bun/bin/\(name)").path,
            home.appending(path: ".volta/bin/\(name)").path,
            home.appending(path: "Library/pnpm/\(name)").path,
            home.appending(path: ".asdf/shims/\(name)").path,
            home.appending(path: ".local/share/mise/shims/\(name)").path,
        ] + nodes.map { nvm.appending(path: "\($0)/bin/\(name)").path }
        if let hit = candidates.first(where: { FileManager.default.isExecutableFile(atPath: $0) }) { return hit }
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/zsh")
        process.arguments = ["-lc", "command -v \(name)"]
        let pipe = Pipe()
        process.standardOutput = pipe
        process.standardError = FileHandle.nullDevice
        guard (try? process.run()) != nil else { return nil }
        let out = String(decoding: pipe.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
            .trimmingCharacters(in: .whitespacesAndNewlines)
        process.waitUntilExit()
        return process.terminationStatus == 0 && !out.isEmpty ? out : nil
    }

    static func run(_ executable: String, _ arguments: [String], home: URL) async throws -> Result {
        try await withCheckedThrowingContinuation { continuation in
            let process = Process()
            process.executableURL = URL(fileURLWithPath: "/bin/zsh")
            // A login shell gives the CLI the user's PATH (node, etc.), plus its own folder for a
            // node that only .zshrc would find; args are passed verbatim.
            process.arguments = ["-lc", #"export PATH="${0:h}:$PATH"; exec "$0" "$@""#, executable] + arguments
            var env = ProcessInfo.processInfo.environment
            env["HOME"] = home.path
            process.environment = env
            let pipe = Pipe()
            process.standardOutput = pipe
            process.standardError = pipe
            process.terminationHandler = { finished in
                let output = String(decoding: pipe.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
                continuation.resume(returning: Result(exitCode: finished.terminationStatus, output: output.trimmingCharacters(in: .whitespacesAndNewlines)))
            }
            do {
                try process.run()
            } catch {
                continuation.resume(throwing: AgentError.commandFailed(error.localizedDescription))
            }
        }
    }
}
