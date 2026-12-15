# Shedbell for macOS

SwiftUI menu-bar app (macOS 15+) around the Rust core in `crates/shedbell`. Bundle id `com.shedbell.mac`.

- `Contents/MacOS/Shedbell`: the menu-bar app. Runs the daemon as a child process and keeps it alive
  (restart with backoff, stale-daemon takeover via `~/.shedbell/daemon.pid`). Because the daemon is a
  child, macOS attributes its Screen Recording and Accessibility use to Shedbell.app: one grant each.
- `Contents/Helpers/shedbell`: the Rust binary (daemon, MCP server, CLI). Agents run
  `/Applications/Shedbell.app/Contents/Helpers/shedbell mcp`.
- Daemon log: `~/.shedbell/daemon.log` (rotated at 5 MB).

Use the menu bar to open a session on another Mac or Linux host on your tailnet.
The Mac viewer uses the same Rust receive library as the iPhone app.

## Build

Install Xcode, XcodeGen and stable Rust with rustup. For a local build without an Apple
Development identity, pass `CODE_SIGN_IDENTITY="-"` to xcodebuild. For a signed build, set
your development team in the XcodeGen settings. The Rust build uses `scripts/swiftpm/swift`
to select the native SwiftPM layout expected by apple-cryptokit-rs 0.2.1.

```sh
cd apps/mac
xcodegen generate
xcodebuild -project Shedbell.xcodeproj -scheme Shedbell -configuration Debug -derivedDataPath build build
open build/Build/Products/Debug/Shedbell.app
xcodebuild -project Shedbell.xcodeproj -scheme Shedbell -derivedDataPath build test   # config writers against a temp HOME
```

Set `SHEDBELL_SIGNING_IDENTITY` to your Developer ID Application identity for distribution.
Run `scripts/package-mac.sh` (Developer ID, hardened runtime → `dist/Shedbell.app`), then
`scripts/release-mac.sh` (notarize, staple, DMG).

## Layout

- `Shedbell/App`: entry point, app delegate (single instance, first-run setup), `AppModel` (polls
  `GET /v1/status`, `/v1/requests`, `/v1/pairing` every 1–2 s), window management.
- `Shedbell/Daemon`: `DaemonSupervisor`, `LocalAPI` client.
- `Shedbell/Setup`: setup window (Tailscale, Screen Recording, Accessibility, pairing, agents),
  pairing QR, permission checks and System Settings deep links.
- `Shedbell/Agents`: Claude Code (`claude mcp add --scope user`), Codex (`~/.codex/config.toml`
  `[mcp_servers.shedbell]`, backup before editing), T3 Code (inherits both).
- `Shedbell/Menu`: menu contents and the template menu-bar icon (drawn from the mark).
