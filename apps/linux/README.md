# Shedbell on Omarchy / Hyprland

Linux host for the Shedbell iPhone app. It runs inside the logged-in
Hyprland desktop as a systemd user service. It captures the session's window straight from Hyprland into
GPU memory (`ext-image-copy-capture-v1`), encodes it there as H.264 (VAAPI), and sends keyboard/pointer
events through Wayland virtual input protocols. No root daemon.

## Install

Prerequisites: Hyprland 0.56 with a Lua config, Rust stable, a C compiler, `libva` with its headers and a VAAPI driver, `wf-recorder` and FFmpeg with libx264 (the fallback), `libxkbcommon`, `wl-clipboard`, `at-spi2-core`, `hyprctl`, and an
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

The installer adds `--force-renderer-accessibility=form-controls` to Chrome's and Chromium's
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
It does so on a virtual screen of its own, `SHEDBELL`, with the phone's pixel density at 120 Hz: the picture is
as sharp as the phone's display, and other windows and monitors stay as they are. On a shed without a display
`SHEDBELL-DESK` stands in for Hyprland's `FALLBACK` screen meanwhile. `own_screen=0` keeps the window on its monitor.
Chrome is never narrower than 500 points, so it gets the phone's shape at that width.
A browser is also told it is fullscreen, so it hides its tabs and toolbar and the page gets that room
(`hide_browser_bars=0` turns this off).
If nothing has focus, a login page's first field gets it, so the phone offers the saved login at once.

Streams run at up to 120 fps and 2880 pixels on the longest side. Only changes are encoded. The first picture of a
change is as sharp as the connection's estimate carries in about 20 ms; while the page stands still, further frames
bring it to near lossless within a fraction of a second. Keyframes come only when a viewer needs one.

If that capture can't start or fails, wf-recorder takes over (`own_capture=0` starts with it): 60 fps at a fixed
bitrate, first with VAAPI. If hardware startup fails or recording stops producing frames for three
seconds, it falls back to software H.264 for the rest of that session. A new session tries hardware
again.
The journal's `[encode]` lines identify the active encoder. Hardware startup errors are preserved
in `~/.shedbell/capture-vaapi-failure.log` when software takes over.

## Sudo on the iPhone

This is optional. The regular Linux installer leaves sudo alone. You need a paired iPhone with Face ID
or Touch ID, a running Shedbell daemon and a sudoers account that can already run `/usr/bin/id -u` as root.
The setup script targets Arch Linux with sudo's approval plugin API, `visudo`, util-linux and an
`@includedir /etc/sudoers.d` in the active policy.

1. Stop agents running under your account. Use a checkout and build output you trust, including the
   installer itself. Keep an independent root shell open. Make sure you can still administer the machine
   without sudo, for example from a root console.
2. From the repository root, build as your regular user with `cargo build --locked --release -p shedbell-sudo`.
   Run `shedbell sudo setup` as the account that will use sudo. Save the key on your iPhone. Compare
   the full fingerprint on the phone with the one in the terminal. Stop if they differ.
3. Run the printed `enable` command yourself from the same directory in the root shell. The installer
   checks the proposed policy with `visudo` and the installed sudo in a private mount namespace.
   It requires a refusal without a key. Then approve **only** `/usr/bin/id -u` on the new iPhone.
   The command must return `0` before the installer writes the password exemption.
4. As your regular user, run `sudo id -u </dev/null` and approve it. Run it again and decline. Each
   invocation needs its own signature. Repeat setup for another iPhone on the same account. Existing
   keys keep working. Keys saved by earlier builds that allowed a passcode need fresh enrollment.

Standard input must be the null device, even for programs that usually ignore it. Pipes, files and
terminals are refused. The plugin checks the program and all directories and links in its path for
root control. For [common interpreters](../../docs/protocol.md#sudo-with-face-id-linux-sheds), use an
absolute path to a root-controlled script or a single inline command.

Review the arguments, accounts, folder and environment on the phone. A signature covers the invocation
only. An inline command, wrapper or package manager can run further code, including files that change
after approval. Decline commands whose inputs you cannot trust. Shedbell keeps the command out of its
inbox summaries, service logs and history. The system's sudo audit logs are separate.

### Recovery

The script installs `Defaults:<user> !authenticate` last. **Remove that exemption first** when
disabling the plugin. Removing the plugin line alone could leave passwordless sudo. If the phone is
lost, the enrolled biometrics change or the daemon stops working, run the following in the independent
root shell from a trusted checkout. Replace `alex` with the account name.

```sh
/usr/bin/bash scripts/sudo-setup.sh disable alex
visudo -c
```

This removes the managed rule, plugin entry, key list and library for that account. It does not need
a working phone or plugin. If the files have been customized, inspect them from the root shell. Remove
only the matching exemption from `/etc/sudoers.d/50-shedbell`, then the matching `Plugin shedbell_approval`
entry from `/etc/sudo.conf`. Check with `visudo -c`. Verify the original policy from a separate session
with `sudo -kn id -u </dev/null` before closing the root shell. On a password-protected account this
should fail with a password request. Deleting a key on the phone alone does not revoke it on the shed.

## Limitations

- With wf-recorder the stream holds a cap of 4.5 Mbps whatever the connection estimate says. It can't make a
  keyframe on demand either; a viewer that needs one gets the frames since the last keyframe replayed instead.
- If the service is killed in a session, the window stays floating in the phone's shape: tile it by hand.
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
