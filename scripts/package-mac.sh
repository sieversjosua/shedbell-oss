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

PATH="$PWD/scripts/swiftpm:$PATH" cargo build --locked --release -p shedbell

# The Xcode build signs ad hoc; the real signature is applied below, deterministically.
(cd apps/mac && xcodegen generate -q && rm -rf build/Release &&
  xcodebuild -project Shedbell.xcodeproj -scheme Shedbell -configuration Release -derivedDataPath build \
    MARKETING_VERSION="$VERSION" CURRENT_PROJECT_VERSION="$BUILD" \
    CODE_SIGN_IDENTITY="-" CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM="" \
    build 2>&1 | grep -E "error:|warning: .*\.swift|BUILD (SUCCEEDED|FAILED)" || true)
BUILT=apps/mac/build/Build/Products/Release/Shedbell.app
[ -d "$BUILT" ] || { echo "Xcode build failed (see apps/mac/build)"; exit 1; }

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
echo "$APP ($VERSION build $BUILD)"
echo "MCP command for agents: /Applications/Shedbell.app/Contents/Helpers/shedbell mcp"
