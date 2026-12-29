# Shedbell for iOS

Native SwiftUI app (iPhone, iOS 17+). Lists help requests from your paired sheds, opens a live stream
of the blocked window, sends touch and keyboard input, and resolves the request. Contract: `docs/protocol.md`.

The iPhone can pair with several hosts. The open inbox watches each host for changes and
merges their requests. It polls older hosts every three seconds. A push contains only the
request ID. If the inbox already knows which host sent it, the app opens that session directly.
Otherwise, `RequestLocator` asks the paired hosts in parallel, allowing three seconds each.
If none can be reached, it asks again up to three times (after 0.3, 1 and 2 seconds, and never later than
six seconds after the first try), because Tailscale on the iPhone may still be waking up.

The WebRTC receive path is the Rust static library `crates/shedbell-rx`; a prebuild script compiles it
(`cargo build --release --target aarch64-apple-ios -p shedbell-rx`, or `aarch64-apple-ios-sim` for the
simulator), so a Rust toolchain with those targets is required. The simulator has no camera and no
tailnet session video; for screenshots, Debug builds accept `-mockCamera YES [-mockScan <text>]`,
`-openScanner YES` and `-mockSession YES -openRequest r_mock -shedAddress 127.0.0.1` (`-shedAddress`
stands in for the paired sheds for that launch; empty means none). Several sheds: `-mockSheds YES`
(Mac mini + MacBook Pro, in memory), `-mockShedOffline YES` (adds an unreachable Mac Studio),
`-openSettings YES`, `-openRequest r_gone` (no shed knows it).
For sudo, enroll Face ID or Touch ID in the simulator, then launch with
`-demoMode YES -demoSudo YES -openRequest r_susetup`. Save the demo key and reopen with
`-demoMode YES -demoSudo YES -openRequest r_sudemo`. The demo uses that same key across launches.
Use `-demoScript <text>` for a long command, `-demoEnv '("HOME=/tmp/h")'` to display an environment
variable, or `-demoNoKey YES` to clear just the demo keys. See [Linux setup](../linux/README.md#sudo-on-the-iphone)
for a real shed.

## Demo mode

"Try the Demo" (setup screen, or Settings) runs the whole flow on the phone, in release builds too,
for App Review and a first look: `DemoShed` stands in for the shed (two requests, the second rings in
after 5 s, plus history; it replaces the paired sheds while it runs), and `DemoTransport` stands in for WebRTC. It draws a simulated browser
window (`DemoPage` + `DemoRenderer`) into BGRA pixel buffers that go through the real
`PlayoutBuffer` → `VideoLayerView` path, and applies `InputEvent`s to the page instead of sending
them. The seams are `ShedService` (implemented by `ShedClient` and `DemoShed`) and
`SessionTransport` (`WebRTCTransport`, `DemoTransport`), so the session UI runs unchanged.

## Tests

Unit tests (pairing link parser, paired-shed list and migration, multi-shed inbox and push routing,
demo page state machine, demo request flow):

```sh
scripts/test-ios.sh                                        # from the repository root
scripts/test-ios.sh ShedbellUITests/DemoFlowUITests        # any other test target, class or test
```

The script runs on one simulator of its own, waits while another worktree's run is going on, prints
the failures (full log in `apps/ios/build/test.log`) and shuts the simulator down. `SHEDBELL_SIM`
picks another one by name.

The UI test drives the demo like a reviewer (trackpad drags, keyboard, copy, Done/Undo). It also writes
`design/ios-screens/demo-*.png` (set `TEST_RUNNER_DEMO_SCREENSHOTS`). To show that the demo needs no
DEBUG code, run it on Release (testability only lets the unit-test target build):

```sh
TEST_RUNNER_DEMO_SCREENSHOTS=$PWD/../../design/ios-screens xcodebuild -project Shedbell.xcodeproj \
  -scheme Shedbell -configuration Release ENABLE_TESTABILITY=YES \
  -destination 'platform=iOS Simulator,name=iPhone 17 Pro' -only-testing:ShedbellUITests test
```

## Build

To run on a physical iPhone, set your own bundle identifiers and development team in
`project.yml` before generating the project. Enable Push Notifications and Time Sensitive
Notifications for your app ID if you use push. Configure your own [relay](../../services/relay/README.md)
for that bundle ID. The simulator demo needs no signing team.

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
cd apps/ios
xcodegen generate
xcodebuild -project Shedbell.xcodeproj -scheme Shedbell \
  -destination 'generic/platform=iOS' -configuration Debug \
  -derivedDataPath build -allowProvisioningUpdates build
```

## Install on a connected iPhone

```sh
xcrun devicectl list devices
xcrun devicectl device install app --device <device-id> build/Build/Products/Debug-iphoneos/Shedbell.app
```

Or open `Shedbell.xcodeproj` in Xcode and run on the device.

## Layout

- `Shedbell/App`: entry point, app delegate (push token, notification taps), app model, root view.
- `Shedbell/Shed`: `ShedClient` (tailnet HTTP API on port 8640), request model, address handling,
  `ShedStore` (paired sheds), `RequestLocator` (push tap → owning shed), `ShedReachability`,
  `ShedWatch` (notices within seconds that a connecting session's shed is gone, and when it is back).
- `Shedbell/Push`: notification permission and device registration (`POST /v1/devices`).
- `Shedbell/Inbox`, `Shedbell/Settings`: request list, first-run setup, settings sheet.
- `Shedbell/Demo`: demo mode (see above).
- `Shedbell/Session`: `SessionController` (connection lifecycle, resolve/decline), `SessionTransport`,
  `StreamConnection`
  (Rust core bridge), `H264Decoder` + `PlayoutBuffer` + `VideoLayerView` (decode, adaptive playout,
  display), `InputController` (gestures, zoom, normalized coordinates), `KeyInputView` and
  `KeyboardAccessoryBar` (keyboard), `SessionView`.

Notes: push uses the APNs development environment (matches `aps-environment` in the entitlements).
HTTP is plain over the tailnet in v1 (`NSAllowsArbitraryLoads`).
