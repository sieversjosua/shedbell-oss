#!/usr/bin/env bash
# Linux counterpart of the Mac app's agent setup: the MCP server and a rule saying when to use it, for
# every Claude config dir (~/.claude and each ~/.claude-*, picked per repo through CLAUDE_CONFIG_DIR)
# and for Codex. Safe to re-run. No hooks: Linux can't tell whether someone is at the desktop, so
# `shedbell hook claude` stays silent here unless hook_when_active=1 is set.
set -euo pipefail
cd "$HOME"
unset CLAUDE_CONFIG_DIR

shedbell="$HOME/.local/bin/shedbell"
claude_bin=$(command -v claude || true)
[ -n "$claude_bin" ] || [ ! -x "$HOME/.local/bin/claude" ] || claude_bin="$HOME/.local/bin/claude"

rule=$(cat <<'RULE'
## Shedbell: when you need the human

The human is often away from this machine. Shedbell rings their iPhone and shows them the window live; they can click and type in it remotely.

- Whenever a step needs the human (a browser sign-in, 2FA, a passkey, a CAPTCHA, an OAuth consent or "Authorize" click, a permission dialog, a code only they can read): put that window in front and call `request_human` (MCP server `shedbell`) with a one-line `reason`, the `app` showing it (e.g. "Google Chrome", `foot`) and a `title` hint: the page's title as its tab shows it (e.g. "Amazon Sign-In"), so Shedbell brings that tab to the front even when other agents use tabs in the same window. Do this instead of writing "please log in" in the chat and waiting, and instead of letting a browser automation wait for a login.
- Starting a browser yourself (its own profile, a debugging port)? Add `--force-renderer-accessibility=form-controls`, or the human can't fill saved logins in it from the phone.
- No MCP tool in this session? Use the CLI: `~/.local/bin/shedbell request "<reason>" --app google-chrome --title "<part of the window title>" --wait 600`. It prints the result as JSON.
- Set `ask` only when the flow will visibly show a code that must come back to you. An answer can also be a note from the human, not a code.
- When it returns `resolved`, check that the step really finished before continuing. `declined` means stop that path and report. Never put secrets into the reason.
- Withdraw a request you no longer need (solved another way, the login timed out, your task is over) with `cancel_human_request`, or `~/.local/bin/shedbell cancel <id>`; otherwise it stays on the human's phone. For a code that is only valid for a while, set `expires_minutes` (`--expires`).
RULE
)

# Appends the rule, or replaces an older copy of it (up to the next `## ` heading) in place.
upsert_rule() {
    RULE=$rule python3 -I -c '
import os, sys, time
path, rule = sys.argv[1], os.environ["RULE"]
heading = rule.split("\n", 1)[0]
text = open(path).read() if os.path.exists(path) else ""
start = text.find(heading)
if start < 0:
    updated = (text.rstrip("\n") + "\n\n" if text else "") + rule + "\n"
else:
    end = text.find("\n## ", start + len(heading))
    updated = text[:start] + rule + ("\n" if end < 0 else text[end:])
if updated != text:
    if text:
        open(f"{path}.bak-shedbell-{int(time.time())}", "w").write(text)
    open(path, "w").write(updated)
' "$1"
}

# Honors the caller's CLAUDE_CONFIG_DIR. Remove first, so an older entry can't survive.
connect_claude() {
    "$claude_bin" mcp remove --scope user shedbell >/dev/null 2>&1 || true
    # Name first: `--env` is variadic and would swallow it.
    "$claude_bin" mcp add shedbell --scope user --env "SHEDBELL_AGENT=Claude Code" -- "$shedbell" mcp >/dev/null
    upsert_rule "${CLAUDE_CONFIG_DIR:-$HOME/.claude}/CLAUDE.md"
}

if [ -n "$claude_bin" ]; then
    connect_claude
    for dir in "$HOME"/.claude-*/; do
        if [ -f "$dir.claude.json" ]; then
            CLAUDE_CONFIG_DIR=${dir%/} connect_claude
        fi
    done
fi

if [ -d "$HOME/.codex" ]; then
    config="$HOME/.codex/config.toml"
    if ! grep -qs '^\[mcp_servers\.shedbell\]' "$config"; then
        printf '\n[mcp_servers.shedbell]\ncommand = "%s"\nargs = ["mcp"]\n\n[mcp_servers.shedbell.env]\nSHEDBELL_AGENT = "Codex"\n' "$shedbell" >> "$config"
    fi
    upsert_rule "$HOME/.codex/AGENTS.md"
fi
