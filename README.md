# Shedbell

When an AI agent needs a person to finish a step, Shedbell sends a request to your iPhone.
Open the request to see the live window, click or type on the host, then tap **Done** to let
the agent continue. The host can run on a Mac or a Hyprland desktop.

## Try it on an iPhone simulator

The built-in demo runs locally. It includes a simulated sign-in, a second request for a code,
and the same video display and input controls used in a real session.

On an Apple silicon Mac, install Xcode with an iOS simulator, XcodeGen, and stable Rust with
rustup. From the repository root, run

```sh
rustup target add aarch64-apple-ios-sim
cd apps/ios
xcodegen generate
open Shedbell.xcodeproj
```

Select an iPhone simulator, run the Shedbell scheme and tap **Try the Demo**.

## Connect a host

1. Build the [Mac menu-bar app](apps/mac/README.md) or follow the
   [Hyprland instructions](apps/linux/README.md). On macOS, grant Screen Recording and
   Accessibility to the app. Use a single running copy of Shedbell per host.
2. Sign in to Tailscale on the host and iPhone with the same account. In the
   [iPhone app](apps/ios/README.md), scan the Mac's pairing code or add the host by address.
3. Keep the inbox open for a first test. You can receive requests there without configuring push.
   With the Mac app installed in Applications, run

```sh
/Applications/Shedbell.app/Contents/Helpers/shedbell request "Check this window" --app Safari --wait 120
```

Open Safari before running the example. Choose Done or Can't Fix on the phone and check the
JSON result in the terminal. To connect an agent, use the Mac setup window or configure a
stdio MCP server with the same helper and the single argument `mcp`. The available tools are
`request_human`, `wait_for_human`, `cancel_human_request` and `list_human_requests`.

A request stays on the iPhone until you answer it or the agent withdraws it (`shedbell cancel ID`, see
`shedbell list`). It ends by itself 12 hours after the agent last waited for it, or after `--expires MINUTES`.

## Approve a browser login with 1Password

The optional [Agentic Autofill adapter](integrations/1password/README.md) opens a dedicated
approval on the iPhone without starting a screen share. Live use requires a 1Password
partner OAuth client, a backend and a browser controller that can pause agent access.
The adapter is disabled by default. You can try the approval screen with a local sample
account in a Debug build.

## Fill a login from your iPhone

Enable [1Password](https://support.1password.com/ios-autofill/) or Apple Passwords in
**Settings → General → AutoFill & Passwords** on your iPhone. Pause any agent controlling
the browser. Open the HTTPS sign-in page in Chrome or Safari on the Mac. Select that
window in Shedbell. With MCP, pass `login: true` to `request_human`. From the CLI, run

```sh
/Applications/Shedbell.app/Contents/Helpers/shedbell request "Sign in to the dashboard" --app "Google Chrome" --login --wait 120
```

1. In the live view, click the username field for a full login or the password field for
   just the password. Check the full host and tap **AutoFill Login** or **AutoFill Password**.
2. Choose a suggestion above the keyboard or use the system password picker to search.
   Confirm on your iPhone. If the fields stay visible after selection, tap **Fill**.
   You can also enter the values manually. Use only dummy data in the demo.
3. Check the result in the live view. A two-page login may need **Type password** on the
   next page. Complete sign-in before tapping **Done**.

Shedbell receives the selected values on the iPhone and sends them to the Mac over the
session data channel. It types them without using the clipboard. The Mac vault can stay
locked. Use updated builds at both ends for the browser window and HTTPS host checks.
These checks do not protect the page from another actor controlling the browser.

If you prefer the Mac vault, open **… → 1Password on Mac**. This optional action requires
[Universal Autofill](https://support.1password.com/mac-universal-autofill/) with the default
Command–Backslash shortcut and a running Mac app. The iPhone confirms the request locally
and sends only the window and host. You may still need to unlock 1Password on the Mac.
The shortcut may submit the form automatically and returns no sign-in result.

## Sign in with a passkey

A browser's passkey QR code needs the iPhone within Bluetooth range. On a Linux shed Shedbell
works from anywhere: the browser sees your iPhone as a USB security key.

1. Once per site, open its security settings in the session and choose to add a passkey.
   Shedbell asks **Save a passkey for …?** Confirm with Face ID.
2. From then on, choose passkey sign-in on that site and confirm on the iPhone.

The private key is made in the iPhone's Secure Enclave and can't leave it: not to the shed, iCloud
or a backup. Keep another way to sign in. **Settings → Passkeys** in the app lists and deletes them.
Passkeys already in Apple Passwords or 1Password can't be used this way. The 1Password extension in
the shed's browser can answer with its own.

The shed needs write access to `/dev/uhid`. `scripts/install-linux.sh` prints the command, and
`shedbell doctor` checks it. Macs don't support this yet.

## Approve sudo commands on your iPhone

On a Linux shed, you can review each command, its arguments and the accounts involved before
approving it with Face ID or Touch ID. Each approval works once. The agent never needs your
sudo password.

The regular installer leaves sudo alone. Read the [setup and recovery instructions](apps/linux/README.md#sudo-on-the-iphone)
before enabling the plugin. Keep another way to administer the shed if the phone is unavailable.

## What leaves the host

The Rust daemon checks the Tailscale login of incoming devices. A paired phone can view and
control the desktop, including switching to other windows or the screen. The local agent API
listens on loopback. The daemon also advertises its [LAN API](docs/protocol.md)
on port 8642 by default. Keep pairing codes private. Set `lan=0` in `~/.shedbell/flags` to disable
the LAN listener and discovery. Request history in `~/.shedbell/history.jsonl` can include notes and answers.
Keep secrets out of reasons and titles, which can also appear in logs.

The optional [push relay](services/relay/README.md) takes a device token at registration.
Notifications contain a request ID and a fixed alert. The phone fetches the request from the
host and uses WebRTC for video and input. For your own iOS bundle ID, configure your own relay
and APNs credentials before enabling notifications. See the [protocol](docs/protocol.md) for
the HTTP endpoints, message formats and pairing flow.

## Development

On macOS, run the host and receive-core tests from the repository root. The command scopes a
SwiftPM compatibility workaround to this build. The Mac app build applies it automatically.

```sh
PATH="$PWD/scripts/swiftpm:$PATH" cargo test --locked --workspace
```

Pull requests run these tests, the app unit tests and the relay tests on GitHub
(`.github/workflows/checks.yml`), so there is no need to repeat the full set locally. A pull request
runs the Mac and iPhone jobs only if it changes what they build; `main` always runs them. One exception:
GitHub's virtual Macs skip a video encoder test, so run the command above on a real Mac when you
change `crates/shedbell/src/capture.rs`.

The [iOS](apps/ios/README.md), [macOS](apps/mac/README.md), [Linux](apps/linux/README.md)
and [relay](services/relay/README.md) guides cover their own builds and tests. The host lives
in `crates/shedbell`. The iOS app links `crates/shedbell-rx` as a static library.

Every git worktree keeps its own build output, up to 10 GB each. `scripts/clean-builds.sh` lists it
for all worktrees, and `--delete` removes what was not built or run in the last 24 hours.

The [website](site/README.md) includes the source and demo recordings for its
[landing page videos](site/hero-video/README.md). The app artwork lives in `design/logo`.
The experiments in `spikes/` are separate from the shipping apps. Use test data and
an isolated network when running them.

To run the device benchmarks, set `SHEDBELL_SHED` to an SSH host, `SHEDBELL_SHED_IP` to
its Tailscale IP and `SHEDBELL_PHONE` to the device identifier from `xcrun devicectl list devices`.
Review the scripts before running them. The deployment script replaces the app on the target Mac.

## License

Shedbell is available under either the [MIT License](LICENSE-MIT) or the
[Apache License, Version 2.0](LICENSE-APACHE), at your option.
