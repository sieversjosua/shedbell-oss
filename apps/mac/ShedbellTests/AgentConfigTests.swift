import XCTest
@testable import Shedbell

/// Config writers run against a throwaway HOME; the real ~/.codex and ~/.claude.json are never touched.
final class AgentConfigTests: XCTestCase {
    let command = "/Applications/Shedbell.app/Contents/Helpers/shedbell"

    func testUpsertAppendsToExistingConfigAndKeepsEverythingElse() {
        let existing = """
        model = "gpt-6"

        [mcp_servers.other]
        command = "npx"
        args = ["-y", "other"]

        [projects."/Users/me/repo"]
        trust_level = "trusted"
        """
        let updated = CodexConfig.upsert(in: existing, command: command)
        XCTAssertTrue(updated.hasPrefix(existing))
        XCTAssertTrue(updated.contains("[mcp_servers.shedbell]\ncommand = \"\(command)\"\nargs = [\"mcp\"]\ntool_timeout_sec = 660\n\n[mcp_servers.shedbell.env]\nSHEDBELL_AGENT = \"Codex\"\n"))
        XCTAssertEqual(CodexConfig.command(in: updated), command)
    }

    func testUpsertIsIdempotentAndReplacesStaleBlocks() {
        let stale = """
        [mcp_servers.shedbell]
        command = "/Users/me/Applications/Shedbell.app/Contents/MacOS/shedbell"
        args = ["mcp"]

        [mcp_servers.shedbell.env]
        SHEDBELL_AGENT = "Codex"

        [mcp_servers.other]
        command = "npx"
        """
        XCTAssertEqual(CodexConfig.command(in: stale), "/Users/me/Applications/Shedbell.app/Contents/MacOS/shedbell")
        let once = CodexConfig.upsert(in: stale, command: command)
        XCTAssertEqual(once.components(separatedBy: "[mcp_servers.shedbell]").count, 2)
        XCTAssertTrue(once.contains("[mcp_servers.other]\ncommand = \"npx\""))
        XCTAssertFalse(once.contains("Contents/MacOS/shedbell"))
        XCTAssertEqual(CodexConfig.upsert(in: once, command: command), once)
    }

    func testEmptyConfigGetsJustTheBlock() {
        XCTAssertEqual(CodexConfig.upsert(in: "", command: command), CodexConfig.block(command: command) + "\n")
    }

    func testCodexConnectWritesFileAndBackup() throws {
        let home = FileManager.default.temporaryDirectory.appending(path: "shedbell-test-\(UUID().uuidString)")
        let codex = home.appending(path: ".codex")
        try FileManager.default.createDirectory(at: codex, withIntermediateDirectories: true)
        let file = codex.appending(path: "config.toml")
        try "model = \"x\"\n".write(to: file, atomically: true, encoding: .utf8)
        let connector = AgentConnector(home: home, mcpExecutable: command)

        XCTAssertEqual(connector.status(of: .codex), .notConnected)
        try connector.connectCodex()
        XCTAssertEqual(connector.status(of: .codex), .connected)
        let written = try String(contentsOf: file, encoding: .utf8)
        XCTAssertTrue(written.hasPrefix("model = \"x\"\n"))
        let backups = try FileManager.default.contentsOfDirectory(atPath: codex.path).filter { $0.hasPrefix("config.toml.bak-shedbell-") }
        XCTAssertEqual(backups.count, 1)

        try connector.connectCodex() // no change → no second backup
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: codex.path).filter { $0.hasPrefix("config.toml.bak-") }.count, 1)
        try? FileManager.default.removeItem(at: home)
    }

    func testClaudeConfigIsParsedAgainOnlyOnceItChanged() throws {
        let home = FileManager.default.temporaryDirectory.appending(path: "shedbell-test-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: home) }
        let claude = home.appending(path: ".claude/local/claude")
        try FileManager.default.createDirectory(at: claude.deletingLastPathComponent(), withIntermediateDirectories: true)
        FileManager.default.createFile(atPath: claude.path, contents: nil, attributes: [.posixPermissions: 0o755])
        let file = home.appending(path: ".claude.json")
        func write(_ command: String, modified: Date) throws {
            try #"{"mcpServers": {"shedbell": {"command": "\#(command)"}}}"#.write(to: file, atomically: true, encoding: .utf8)
            try FileManager.default.setAttributes([.modificationDate: modified], ofItemAtPath: file.path)
        }
        let connector = AgentConnector(home: home, mcpExecutable: command)
        let start = Date(timeIntervalSinceReferenceDate: 0)

        XCTAssertEqual(connector.status(of: .claudeCode), .notConnected, "no file yet")
        try write("/old/a", modified: start)
        XCTAssertEqual(connector.status(of: .claudeCode), .outdated("/old/a"))
        try write("/old/b", modified: start)
        XCTAssertEqual(connector.status(of: .claudeCode), .outdated("/old/a"), "same date and size: not read again")
        try write("/old/b", modified: start.addingTimeInterval(1))
        XCTAssertEqual(connector.status(of: .claudeCode), .outdated("/old/b"))
        try write("/older/c", modified: start.addingTimeInterval(1))
        XCTAssertEqual(connector.status(of: .claudeCode), .outdated("/older/c"))
        try FileManager.default.removeItem(at: file)
        XCTAssertEqual(connector.status(of: .claudeCode), .notConnected)
    }

    func testClaudeStatusReadsUserScopeConfig() throws {
        let home = FileManager.default.temporaryDirectory.appending(path: "shedbell-test-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
        let json = #"{"mcpServers": {"shedbell": {"type": "stdio", "command": "\#(command)", "args": ["mcp"]}}}"#
        try json.write(to: home.appending(path: ".claude.json"), atomically: true, encoding: .utf8)
        let connector = AgentConnector(home: home, mcpExecutable: command)
        if connector.claudeExecutable() != nil {
            XCTAssertEqual(connector.status(of: .claudeCode), .incomplete("hooks and the rule in CLAUDE.md"))
            try connector.installClaudeExtras()
            XCTAssertEqual(connector.status(of: .claudeCode), .connected)
            XCTAssertEqual(connector.status(of: .t3), .inherited(from: ["Claude Code"]))
        } else {
            XCTAssertEqual(connector.status(of: .claudeCode), .notInstalled)
        }
        try? FileManager.default.removeItem(at: home)
    }

    func testRuleIsAppendedOnceAndRefreshedInPlace() {
        let mine = "# My rules\n\n- Be nice.\n"
        let once = AgentRule.upsert(in: mine)
        XCTAssertTrue(once.hasPrefix(mine))
        XCTAssertTrue(AgentRule.isPresent(in: once))
        XCTAssertEqual(AgentRule.upsert(in: once), once)

        let stale = mine + "\n\(AgentRule.heading)\n\nOld text.\n\n## Later section\n\nKeep me.\n"
        let refreshed = AgentRule.upsert(in: stale)
        XCTAssertFalse(refreshed.contains("Old text."))
        XCTAssertTrue(refreshed.contains("## Later section\n\nKeep me.\n"))
        XCTAssertEqual(refreshed.components(separatedBy: AgentRule.heading).count, 2)
    }

    func testHooksKeepOtherHooksAndReplaceOldShedbellPaths() {
        let settings: [String: Any] = [
            "model": "opus",
            "hooks": [
                "PostToolUse": [["matcher": "Edit", "hooks": [["type": "command", "command": "lint.sh"]]]],
                "Stop": [["hooks": [["type": "command", "command": "/Users/me/Applications/Shedbell.app/Contents/Helpers/shedbell hook claude"]]]],
            ],
        ]
        XCTAssertFalse(ClaudeHooks.isPresent(in: settings, executable: command))
        let updated = ClaudeHooks.upsert(in: settings, executable: command)
        XCTAssertTrue(ClaudeHooks.isPresent(in: updated, executable: command))
        XCTAssertEqual(updated["model"] as? String, "opus")
        let hooks = updated["hooks"] as? [String: Any] ?? [:]
        let post = hooks["PostToolUse"] as? [[String: Any]] ?? []
        XCTAssertEqual(post.count, 2) // lint.sh kept, ours added
        let stop = hooks["Stop"] as? [[String: Any]] ?? []
        XCTAssertEqual(stop.count, 1) // the stale path was replaced, not duplicated
        let notification = hooks["Notification"] as? [[String: Any]] ?? []
        XCTAssertEqual(notification.first?["matcher"] as? String, ClaudeHooks.ringOn)
    }

    func testClaudeExtrasWriteSettingsAndRuleWithBackups() throws {
        let home = FileManager.default.temporaryDirectory.appending(path: "shedbell-test-\(UUID().uuidString)")
        let claude = home.appending(path: ".claude")
        try FileManager.default.createDirectory(at: claude, withIntermediateDirectories: true)
        try #"{"model": "opus"}"#.write(to: claude.appending(path: "settings.json"), atomically: true, encoding: .utf8)
        try "# Mine\n".write(to: claude.appending(path: "CLAUDE.md"), atomically: true, encoding: .utf8)
        let connector = AgentConnector(home: home, mcpExecutable: command)

        try connector.installClaudeExtras()
        let settings = try JSONSerialization.jsonObject(with: Data(contentsOf: claude.appending(path: "settings.json"))) as? [String: Any] ?? [:]
        XCTAssertTrue(ClaudeHooks.isPresent(in: settings, executable: command))
        XCTAssertEqual(settings["model"] as? String, "opus")
        XCTAssertTrue(AgentRule.isPresent(in: try String(contentsOf: claude.appending(path: "CLAUDE.md"), encoding: .utf8)))

        try connector.installClaudeExtras() // nothing changes → no extra backups
        let backups = try FileManager.default.contentsOfDirectory(atPath: claude.path).filter { $0.contains(".bak-shedbell-") }
        XCTAssertEqual(backups.count, 2)
        try? FileManager.default.removeItem(at: home)
    }

    private func throwawayHome() throws -> URL {
        let home = FileManager.default.temporaryDirectory.appending(path: "shedbell-test-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: home) }
        return home
    }

    func testConnectRefusesACopyOutsideApplications() async throws {
        let home = try throwawayHome()
        try FileManager.default.createDirectory(at: home.appending(path: ".codex"), withIntermediateDirectories: true)
        let connector = AgentConnector(home: home, mcpExecutable: "/Volumes/Shedbell/Shedbell.app/Contents/Helpers/shedbell")
        do {
            try await connector.connect(.codex)
            XCTFail("connected from a disk image")
        } catch AgentError.notInApplications {}
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: home.appending(path: ".codex").path), [])
    }

    func testConnectWritesTheInstalledPathVerbatim() throws {
        let home = try throwawayHome()
        let connector = AgentConnector(home: home, mcpExecutable: command)
        try connector.installClaudeExtras()
        try connector.connectCodex()
        XCTAssertEqual(command, AgentConnector.installedPath)
        let settings = try String(contentsOf: home.appending(path: ".claude/settings.json"), encoding: .utf8)
        XCTAssertTrue(settings.contains("\"\(command) hook claude\""))
        XCTAssertTrue(try String(contentsOf: home.appending(path: ".codex/config.toml"), encoding: .utf8).contains("command = \"\(command)\""))
    }

    func testSettingsThatAreNotJSONAreLeftAlone() throws {
        let home = try throwawayHome()
        let settings = home.appending(path: ".claude/settings.json")
        try FileManager.default.createDirectory(at: settings.deletingLastPathComponent(), withIntermediateDirectories: true)
        for mine in ["{ \"model\": \"opus\"\n", "[\"not an object\"]\n", "// mine\n{ \"model\": \"opus\" }\n"] {
            try mine.write(to: settings, atomically: true, encoding: .utf8)
            XCTAssertThrowsError(try AgentConnector(home: home, mcpExecutable: command).installClaudeExtras(), mine)
            XCTAssertEqual(try String(contentsOf: settings, encoding: .utf8), mine)
        }
    }

    func testRulesThatAreNotUTF8AreLeftAlone() throws {
        let home = try throwawayHome()
        let rules = home.appending(path: ".claude/CLAUDE.md")
        try FileManager.default.createDirectory(at: rules.deletingLastPathComponent(), withIntermediateDirectories: true)
        let latin1 = Data([0x23, 0x20, 0xFC, 0x62, 0x65, 0x72, 0x0A]) // "# über" in Latin-1
        try latin1.write(to: rules)
        XCTAssertThrowsError(try AgentConnector(home: home, mcpExecutable: command).installClaudeExtras())
        XCTAssertEqual(try Data(contentsOf: rules), latin1)
    }

    func testWritesGoThroughSymlinksAndBackupsKeepPermissions() throws {
        let home = try throwawayHome()
        let codex = home.appending(path: ".codex")
        let dotfiles = home.appending(path: "dotfiles")
        for dir in [codex, dotfiles] { try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true) }
        let real = dotfiles.appending(path: "config.toml")
        try "model = \"x\"\n".write(to: real, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: real.path)
        let link = codex.appending(path: "config.toml")
        try FileManager.default.createSymbolicLink(at: link, withDestinationURL: real)

        try AgentConnector(home: home, mcpExecutable: command).connectCodex()

        XCTAssertNotNil(try? FileManager.default.destinationOfSymbolicLink(atPath: link.path))
        XCTAssertEqual(CodexConfig.command(in: try String(contentsOf: real, encoding: .utf8)), command)
        let backups = try FileManager.default.contentsOfDirectory(atPath: codex.path).filter { $0.hasPrefix("config.toml.bak-shedbell-") }
        XCTAssertEqual(backups.count, 1)
        let backup = codex.appending(path: backups[0])
        XCTAssertEqual(try String(contentsOf: backup, encoding: .utf8), "model = \"x\"\n")
        let mode = try FileManager.default.attributesOfItem(atPath: backup.path)[.posixPermissions] as? NSNumber
        XCTAssertEqual(mode?.intValue, 0o600)
    }

    func testFindsAndRunsCLIsFromNodeVersionManagers() async throws {
        let home = try throwawayHome()
        for version in ["v9.0.0", "v22.1.0"] {
            let bin = home.appending(path: ".nvm/versions/node/\(version)/bin")
            try FileManager.default.createDirectory(at: bin, withIntermediateDirectories: true)
            // Like the npm package: a script that needs the `node` next to it, and only that one.
            for (name, body) in [("shedbell-fake-cli", "#!/usr/bin/env shedbell-fake-node\n"), ("shedbell-fake-node", "#!/bin/sh\necho \(version)\n")] {
                let file = bin.appending(path: name)
                try body.write(to: file, atomically: true, encoding: .utf8)
                try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: file.path)
            }
        }
        let cli = try XCTUnwrap(Shell.find("shedbell-fake-cli", home: home))
        XCTAssertTrue(cli.hasSuffix(".nvm/versions/node/v22.1.0/bin/shedbell-fake-cli"), cli)
        let result = try await Shell.run(cli, ["mcp", "list"], home: home)
        XCTAssertEqual(result.exitCode, 0, result.output)
        XCTAssertEqual(result.output, "v22.1.0")
    }
}
