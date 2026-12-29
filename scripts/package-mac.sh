#!/usr/bin/env bash
# Builds dist/Shedbell.app: the SwiftUI menu-bar app (apps/mac) with the Rust core embedded as
# Contents/Helpers/shedbell, signed inside-out with Developer ID + hardened runtime.
# A stable bundle id (com.shedbell.mac) + team keeps macOS privacy grants across updates.
#
# Env: SHEDBELL_SIGNING_IDENTITY (required), SHEDBELL_BUILD (default: timestamp).
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:/opt/homebrew/bin:$PATH"
IDENTITY=${SHEDBELL_SIGNING_IDENTITY:?Set your Developer ID Application identity}
BUILD=${SHEDBELL_BUILD:-$(date +%Y%m%d%H%M)}
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
APP=dist/Shedbell.app

# Xcode builds the Rust core too (apps/mac/project.yml) and embeds it. Don't run cargo here as well: Xcode sets
# other variables (SDKROOT, MACOSX_DEPLOYMENT_TARGET), so each of the two rebuilds what the other just built.
# The Xcode build signs ad hoc; the real signature is applied below, deterministically.
LOG=apps/mac/build/package.log
rm -rf apps/mac/build/Build/Products/Release/Shedbell.app
mkdir -p apps/mac/build
(cd apps/mac && xcodegen generate -q &&
  xcodebuild -project Shedbell.xcodeproj -scheme Shedbell -configuration Release -derivedDataPath build \
    MARKETING_VERSION="$VERSION" CURRENT_PROJECT_VERSION="$BUILD" \
    CODE_SIGN_IDENTITY="-" CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM="" \
    build) > "$LOG" 2>&1 && built=1 || built=0
grep -E "^error|error:|warning: .*\.swift|BUILD (SUCCEEDED|FAILED)" "$LOG" || true
BUILT=apps/mac/build/Build/Products/Release/Shedbell.app
[ "$built" = 1 ] && [ -d "$BUILT" ] || { echo "Xcode build failed (see $LOG)" >&2; exit 1; }

rm -rf "$APP" && mkdir -p dist && ditto "$BUILT" "$APP"
# A second, ad-hoc signed copy with the same bundle id confuses macOS privacy grants on this Mac.
rm -rf "$BUILT"
cp target/release/shedbell "$APP/Contents/Helpers/shedbell"
xattr -cr "$APP"

# Inside-out: the helper first, then the bundle. Hardened runtime + secure timestamp on both
# (notarization requires it); the helper is a plain Rust binary and needs no entitlements.
codesign --force --options runtime --timestamp --sign "$IDENTITY" "$APP/Contents/Helpers/shedbell"
codesign --force --options runtime --timestamp --sign "$IDENTITY" \
  --entitlements apps/mac/Shedbell/Shedbell.entitlements "$APP"

codesign --verify --deep --strict --verbose=2 "$APP"

# The daemon must find this Mac's tailnet address in the environment Shedbell.app gives it, which
# has no TERM or SHLVL. From a terminal Tailscale's CLI behaves differently: 0.2.0 shipped a daemon
# that worked in every test and stayed localhost-only under the app (Tailscale 1.104.5 ran its GUI).
if [ "${SHEDBELL_SKIP_TAILSCALE_CHECK:-0}" != 1 ]; then
  if ! env -i HOME="$HOME" USER="$USER" PATH=/usr/bin:/bin:/usr/sbin:/sbin __CFBundleIdentifier=com.shedbell.mac \
      "$APP/Contents/Helpers/shedbell" tailscale </dev/null; then
    echo "The helper can't read Tailscale's status in the app's environment (output above)." >&2
    echo "Fix that before shipping, or set SHEDBELL_SKIP_TAILSCALE_CHECK=1 if Tailscale is off on this Mac." >&2
    exit 1
  fi
fi
echo "$APP ($VERSION build $BUILD)"
echo "MCP command for agents: /Applications/Shedbell.app/Contents/Helpers/shedbell mcp"
