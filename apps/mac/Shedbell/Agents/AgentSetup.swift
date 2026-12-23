import Foundation

/// The parts of an agent's setup beyond the MCP server: a rule in its global instructions that
/// tells it when to call `request_human`, and (Claude Code only) hooks that ring the phone when a
/// session waits on a permission prompt or a question. Pure text/JSON transforms; files are
/// written by `AgentConnector`.
enum AgentRule {
    static let heading = "## Shedbell: when you need the human"

    static let body = """
    \(heading)

    The human is often away from this Mac. Shedbell rings their iPhone and shows them the window live; they can click and type in it remotely.

    - Whenever a step needs the human (a browser sign-in, 2FA, a passkey, a CAPTCHA, an OAuth consent or "Authorize" click, a macOS permission dialog, a code only they can read): put that window in front and call `request_human` (MCP server `shedbell`) with a one-line `reason`, the `app` showing it (e.g. "Google Chrome") and a `title` hint: the page's title as its tab shows it (e.g. "Amazon Sign-In"), so Shedbell brings that tab to the front even when other agents use tabs in the same window. Do this instead of writing "please log in" in the chat and waiting, and instead of letting a browser automation wait for a login.
    - No MCP tool in this session? Use the CLI: `/Applications/Shedbell.app/Contents/Helpers/shedbell request "<reason>" --app "Google Chrome" --title "<part of the window title>" --wait 600`. It prints the result as JSON.
    - Set `ask` only when the flow will visibly show a code that must come back to you. An answer can also be a note from the human, not a code.
    - When it returns `resolved`, check that the step really finished before continuing. `declined` means stop that path and report. Never put secrets into the reason.
    - Withdraw a request you no longer need (solved another way, the login timed out, your task is over) with `cancel_human_request`, or `/Applications/Shedbell.app/Contents/Helpers/shedbell cancel <id>`; otherwise it stays on the human's phone. For a code that is only valid for a while, set `expires_minutes` (`--expires`).
    - Run sign-in CLIs in the GUI session (Terminal), not over SSH: over SSH the login keychain is locked and tokens don't persist.
    """

    static func isPresent(in text: String) -> Bool {
        text.contains(heading)
    }

    /// Appends the rule, or replaces an older copy of it (up to the next `## ` heading) in place.
    static func upsert(in text: String) -> String {
        guard let start = text.range(of: heading) else {
            let base = text.isEmpty || text.hasSuffix("\n\n") ? text : text + (text.hasSuffix("\n") ? "\n" : "\n\n")
            return base + body + "\n"
        }
        let rest = text[start.upperBound...]
        let end = rest.range(of: "\n## ")?.lowerBound ?? text.endIndex
        let tail = end == text.endIndex ? "\n" : ""
        return String(text[..<start.lowerBound]) + body + tail + String(text[end...])
    }
}

enum ClaudeHooks {
    /// Claude Code events: ring on these notifications, withdraw on the rest.
    static let ringOn = "permission_prompt|idle_prompt|elicitation_dialog|elicitation_url_dialog|agent_needs_input"
    static let withdrawOn = ["UserPromptSubmit", "PostToolUse", "Stop", "SessionEnd"]

    static func command(for executable: String) -> String { "\(executable) hook claude" }

    /// Whether `settings` (~/.claude/settings.json) already runs this executable's hook everywhere.
    static func isPresent(in settings: [String: Any], executable: String) -> Bool {
        guard let hooks = settings["hooks"] as? [String: Any] else { return false }
        let wanted = command(for: executable)
        return (["Notification"] + withdrawOn).allSatisfy { event in
            entries(hooks[event]).contains { commands(in: $0).contains(wanted) }
        }
    }

    /// Adds the hooks, replacing earlier Shedbell hooks (any path) and keeping everything else.
    static func upsert(in settings: [String: Any], executable: String) -> [String: Any] {
        var settings = settings
        var hooks = settings["hooks"] as? [String: Any] ?? [:]
        let hook: [String: Any] = ["type": "command", "command": command(for: executable), "timeout": 5]
        for event in ["Notification"] + withdrawOn {
            var list = entries(hooks[event]).filter { !commands(in: $0).contains { $0.hasSuffix(" hook claude") && $0.contains("shedbell") } }
            var entry: [String: Any] = ["hooks": [hook]]
            if event == "Notification" { entry["matcher"] = ringOn }
            list.append(entry)
            hooks[event] = list
        }
        settings["hooks"] = hooks
        return settings
    }

    private static func entries(_ value: Any?) -> [[String: Any]] {
        value as? [[String: Any]] ?? []
    }

    private static func commands(in entry: [String: Any]) -> [String] {
        (entry["hooks"] as? [[String: Any]] ?? []).compactMap { $0["command"] as? String }
    }
}
