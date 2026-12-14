# Shedbell on Omarchy / Hyprland

Initial Linux host for testing with the existing Shedbell iPhone app. It runs inside the logged-in
Hyprland desktop as a systemd user service. It captures a desktop region through wf-recorder and
VAAPI H.264 with GPU scaling and color conversion, and sends keyboard/pointer events through Wayland virtual input protocols (`wtype` for Unicode
keyboard input). No root daemon.

## Install

Prerequisites: Hyprland 0.56 with a Lua config, Rust stable, `wf-recorder`, FFmpeg with VAAPI and libx264, `libxkbcommon`, `wtype`, `hyprctl`, and an
authenticated Tailscale node. The desktop must already be running, with `WAYLAND_DISPLAY`,
`HYPRLAND_INSTANCE_SIGNATURE` and `XDG_RUNTIME_DIR` in `systemctl --user show-environment`.
Omarchy normally imports these at login. If installing from a terminal in the desktop session,
missing variables can be imported with:

```sh
systemctl --user import-environment WAYLAND_DISPLAY HYPRLAND_INSTANCE_SIGNATURE XDG_RUNTIME_DIR
bash scripts/install-linux.sh
```

The host also accepts a user-local wf-recorder at
`~/.local/share/shedbell/deps/usr/bin/wf-recorder` when system packages cannot be installed.
Its shared-library dependencies must still be installed.

The installer builds a private copy of upstream wtype at commit
`4b9cc29664f178cf380ccfe7f98405d38dffda3c` (requires `cc`, `pkg-config` and `wayland-scanner`).
This fixes literal text accidentally behaving like Backspace or Enter in Chromium with Arch's
wtype 0.4. It leaves `/usr/bin/wtype` unchanged.

On the iPhone, open Shedbell → Settings → Add by Address, enter the shed's Tailscale name or IP,
and tap Add Shed. The phone then registers for notifications on this host. Existing paired Macs
can stay paired.

```sh
~/.local/bin/shedbell request "Please test clicking and typing" --app google-chrome --wait 600
journalctl --user -u shedbell.service -f
systemctl --user restart shedbell.service
systemctl --user disable --now shedbell.service  # stop and remove autostart
```

Use Hyprland app classes (e.g. `google-chrome`, `foot`, `com.t3tools.T3Code`) in `--app` and an
optional window-title substring in `--title`. `--app Screen` shows the focused monitor. Window
selection focuses the selected window/workspace; capture includes other desktop content within
that window's rectangle, including popups. Content outside that rectangle requires Screen mode.
Browser tab selection by title is not implemented; open the requested tab before requesting help.

Agent MCP commands use `/home/<user>/.local/bin/shedbell mcp`. The installer runs
`scripts/connect-agents-linux.sh`, which adds the MCP server and the rule for when to use it to every
Claude config dir (`~/.claude`, each `~/.claude-*`) and to Codex. Re-run it after adding a config dir.
The protocol and tailnet owner checks are the same as on the Mac. Logs go to the user journal; recorder
errors are in `~/.shedbell/capture.log`.

Streams run at 60 fps, up to 1920 pixels on the longest side. The host first tries the compositor's
VAAPI render device. If hardware startup fails or recording stops producing frames for three
seconds, it falls back to software H.264 for the rest of that session. A new session tries hardware
again. Both encoders emit an IDR with parameter sets at least once a second and use no B frames.
The journal's `[encode]` lines identify the active encoder. Hardware startup errors are preserved
in `~/.shedbell/capture-vaapi-failure.log` when software takes over.

## Initial limitations

- Live bitrate adjustments and immediate keyframe requests are not implemented yet.
- Saved-login autofill is unavailable. Linux does not yet verify secure text fields, so `fill`
  and `login` requests are refused. Ordinary typing works.
- Exporting the Linux clipboard to the phone is disabled until password-manager secrecy hints
  are handled. Text sent from the phone is typed without replacing the Linux clipboard.
- Permission status checks session/dependency availability. The first stream verifies actual
  recording access; any compositor refusal is returned as a session error.
- No macOS-style menu bar setup, login-screen access, automatic idle-triggered agent hooks, or
  support for other compositors in this version. The service inhibits logind idle while help is
  pending; independent desktop locking rules still apply.

## Verification

```sh
cargo check -p shedbell
cargo test -p shedbell
```

The Linux tests cover Annex B access-unit reconstruction across partial reads and logical
coordinates on a fractional-scale display. A real phone session is required to verify the full
capture, WebRTC, touch and keyboard path.
