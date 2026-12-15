# Shedbell on Omarchy / Hyprland

Linux host for the Shedbell iPhone app. It runs inside the logged-in
Hyprland desktop as a systemd user service. It captures a desktop region through wf-recorder and
VAAPI H.264 with GPU scaling and color conversion, and sends keyboard/pointer events through Wayland virtual input protocols (`wtype` for Unicode
keyboard input). No root daemon.

## Install

Prerequisites: Hyprland 0.56 with a Lua config, Rust stable, `wf-recorder`, FFmpeg with VAAPI and libx264, `libxkbcommon`, `wl-clipboard`, `at-spi2-core`, `hyprctl`, and an
authenticated Tailscale node (`qrencode` for a pairing QR code). The installer lists what's missing. The desktop must already be running, with `WAYLAND_DISPLAY`,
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

The installer also adds `--force-renderer-accessibility=form-controls` to Chrome's and Chromium's
flag files: browsers show their form fields to AT-SPI only with it. **Restart the browser once
afterwards.** Flag files only reach the launchers: a browser started by its binary or a script (say
an agent with its own profile) needs the flag on its command line. `shedbell doctor` lists every
browser that still needs it, and anything else missing.

The installer ends with a pairing QR code for the iPhone camera. Or open Shedbell → Settings → Add by
Address, enter the shed's Tailscale name or IP, and tap Add Shed. The phone then registers for
notifications on this host. Existing paired Macs can stay paired.

```sh
~/.local/bin/shedbell doctor
~/.local/bin/shedbell request "Please test clicking and typing" --app "Google Chrome" --wait 600
journalctl --user -u shedbell.service -f
systemctl --user restart shedbell.service
systemctl --user disable --now shedbell.service  # stop and remove autostart
```

`--app` takes an app's name or Hyprland class (`Google Chrome`, `google-chrome`, `foot`,
`com.t3tools.T3Code`) and `--title` a window- or tab-title substring. `--app Screen` shows the
focused monitor. Choice falls back like on the Mac: app and title, the app's frontmost window, a
window that just changed, the frontmost window. A title only a background tab has selects that tab
(browsers with the flag above). Window selection focuses the selected window/workspace; capture
includes other desktop content within that window's rectangle, including popups. Content outside
that rectangle requires Screen mode.

Agent MCP commands use `/home/<user>/.local/bin/shedbell mcp`. The installer runs
`scripts/connect-agents-linux.sh`, which adds the MCP server and the rule for when to use it to every
Claude config dir (`~/.claude`, each `~/.claude-*`) and to Codex. Re-run it after adding a config dir.
The protocol and tailnet owner checks are the same as on the Mac. Logs go to the user journal; recorder
errors are in `~/.shedbell/capture.log`.

During a session the window floats in the phone's shape, so its page lays out for a phone and fills
the screen; it goes back when the session ends (`phone_shape=0` in `~/.shedbell/flags` turns this off).
A browser is also told it is fullscreen, so it hides its tabs and toolbar and the page gets that room
(`hide_browser_bars=0` turns this off).
If nothing has focus, a login page's first field gets it, so the phone offers the saved login at once.

Streams run at 60 fps, up to 1920 pixels on the longest side. Keyframes come every 2 s, at 3 Mbps on average and 4.5 Mbps at most. The host first tries the compositor's
VAAPI render device. If hardware startup fails or recording stops producing frames for three
seconds, it falls back to software H.264 for the rest of that session. A new session tries hardware
again. Both encoders emit an IDR with parameter sets at least every 2 s and use no B frames.
The journal's `[encode]` lines identify the active encoder. Hardware startup errors are preserved
in `~/.shedbell/capture-vaapi-failure.log` when software takes over.

## Limitations

- Live bitrate adjustments are not implemented: wf-recorder takes fixed settings, so the stream holds
  a cap of 4.5 Mbps whatever the connection estimate says. It can't make a keyframe on demand either; a viewer
  that needs one gets the frames since the last keyframe replayed instead.
- Saved-login filling works in apps on the accessibility bus: browsers with the flag above and native
  GTK/Qt fields. Electron apps (T3 Code's built-in browser) and terminals don't report their fields,
  so the phone asks to tap the field and nothing is typed. Ordinary typing works everywhere.
- The Chromium autofill dropdown isn't detected as a popup: a fill can be refused while it's open.
  Tap the field again.
- Permission status checks session/dependency availability. The first stream verifies actual
  recording access; any compositor refusal is returned as a session error.
- No menu bar setup, login-screen access, idle-triggered agent hooks (Linux can't yet tell whether
  someone is at the desktop), or support for other compositors. The service inhibits logind idle
  while help is pending; independent desktop locking rules still apply.

## Verification

```sh
cargo check -p shedbell
cargo test -p shedbell
```

The Linux tests cover Annex B access-unit reconstruction, fractional-scale coordinates, window
choice, field classification and clipboard privacy. End to end without a phone, from any device of
the shed's owner: create a request with `silent: true`, then
`PROBE_MESSAGES='{"t":"fill","s":"test","field":"password"}' cargo run -p shedbell-rx -p shedbell --example probe -- <shed-ip> <request-id>`.
A session replaces the running one, so check `session_active` in `/v1/status` first.

`bash scripts/latency-linux.sh` times input → visible change through a real session, on a page that
repaints fully (the worst case for pacing). Compare several runs: the shed's load moves it by 30 ms.

For development from another machine, `scripts/deploy-linux.sh` sends the checkout and installs it.
`bash scripts/e2e-linux.sh` on the shed runs the whole path against an isolated Chrome: tab selection,
fill refusal, login, paste, copy, clipboard privacy. It refuses while a phone session is live.
