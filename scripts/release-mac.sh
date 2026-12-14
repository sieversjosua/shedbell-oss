#!/usr/bin/env bash
# Notarizes dist/Shedbell.app (built by package-mac.sh), staples it, and wraps it in a signed,
# notarized DMG: dist/Shedbell-<version>.dmg. Nothing is uploaded anywhere except to Apple's
# notary service.
#
# Auth: the App Store Connect API key in ~/.appstoreconnect/shedbell.env (ASC_KEY_ID, ASC_ISSUER_ID,
# ASC_KEY_PATH; no keychain needed, works over SSH), else a notarytool keychain profile:
#   xcrun notarytool store-credentials shedbell --key <AuthKey.p8> --key-id <id> --issuer <issuer>
#
# Env: SHEDBELL_NOTARY_PROFILE (default: shedbell), SHEDBELL_SKIP_BUILD=1 to reuse dist/Shedbell.app.
set -euo pipefail
cd "$(dirname "$0")/.."
IDENTITY=${SHEDBELL_SIGNING_IDENTITY:?Set your Developer ID Application identity}
APP=dist/Shedbell.app

if [ -f ~/.appstoreconnect/shedbell.env ]; then
  source ~/.appstoreconnect/shedbell.env
  NOTARY=(--key "$ASC_KEY_PATH" --key-id "$ASC_KEY_ID" --issuer "$ASC_ISSUER_ID")
else
  NOTARY=(--keychain-profile "${SHEDBELL_NOTARY_PROFILE:-shedbell}")
fi
if ! xcrun notarytool history "${NOTARY[@]}" >/dev/null 2>&1; then
  echo "No working notarization credentials (see the header of $0)." >&2
  exit 2
fi

[ "${SHEDBELL_SKIP_BUILD:-0}" = 1 ] || scripts/package-mac.sh
VERSION=$(defaults read "$PWD/$APP/Contents/Info.plist" CFBundleShortVersionString)
BUILD=$(defaults read "$PWD/$APP/Contents/Info.plist" CFBundleVersion)
DMG="dist/Shedbell-$VERSION.dmg"

notarize() {
  local file=$1
  echo "notarizing $file …"
  local out
  out=$(xcrun notarytool submit "$file" "${NOTARY[@]}" --wait 2>&1) || true
  echo "$out" | grep -E "id:|status:" | head -3
  if ! echo "$out" | grep -q "status: Accepted"; then
    local id
    id=$(echo "$out" | sed -n 's/.*id: \([0-9a-f-]*\).*/\1/p' | head -1)
    [ -n "$id" ] && xcrun notarytool log "$id" "${NOTARY[@]}" || true
    echo "notarization failed for $file" >&2
    exit 1
  fi
}

# 1. The app itself (as a zip), then staple the ticket into the bundle.
ZIP=dist/Shedbell-$VERSION-$BUILD.zip
rm -f "$ZIP"
ditto -c -k --keepParent "$APP" "$ZIP"
notarize "$ZIP"
xcrun stapler staple "$APP"
rm -f "$ZIP"

# 2. The DMG: app + Applications shortcut, signed and notarized so the disk image opens cleanly.
STAGE=$(mktemp -d)
ditto "$APP" "$STAGE/Shedbell.app"
ln -s /Applications "$STAGE/Applications"
rm -f "$DMG"
hdiutil create -quiet -volname "Shedbell" -srcfolder "$STAGE" -ov -format UDZO "$DMG"
rm -rf "$STAGE"
codesign --force --timestamp --sign "$IDENTITY" "$DMG"
notarize "$DMG"
xcrun stapler staple "$DMG"

echo "--- verification"
codesign --verify --deep --strict --verbose=2 "$APP"
spctl --assess --type exec --verbose=2 "$APP"
spctl --assess --type open --context context:primary-signature --verbose=2 "$DMG"
echo "$DMG ($VERSION build $BUILD)"
