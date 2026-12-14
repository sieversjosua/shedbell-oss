#!/usr/bin/env bash
# Archives the iOS app and uploads it to App Store Connect (TestFlight).
# Build numbers are timestamps, so every upload is higher than the last.
# Auth: the Apple ID signed in to Xcode, which needs an unlocked screen (its token lives in the
# login keychain). The App-Manager API key (~/.appstoreconnect/shedbell.env) can't do this: cloud
# distribution signing needs an Admin key. It does notarization (release-mac.sh).
set -euo pipefail
cd "$(dirname "$0")/../apps/ios"
BUILD=$(date +%Y%m%d%H%M)
rm -rf build/archive build/export
xcodegen generate -q
xcodebuild -project Shedbell.xcodeproj -scheme Shedbell -configuration Release \
  -destination 'generic/platform=iOS' -archivePath build/archive/Shedbell.xcarchive \
  -derivedDataPath build -allowProvisioningUpdates CURRENT_PROJECT_VERSION="$BUILD" archive
xcodebuild -exportArchive -archivePath build/archive/Shedbell.xcarchive \
  -exportOptionsPlist ExportOptions.plist -exportPath build/export -allowProvisioningUpdates
echo "uploaded build $BUILD"
