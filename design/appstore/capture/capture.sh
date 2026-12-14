#!/bin/zsh
# App Store screenshots of the iOS demo (6.9", 1320 x 2868). Nothing here ships.
#
# Uses a dedicated en_US iPhone 17 Pro Max simulator (a German locale renders the status bar as
# "09:41", and a simulator shared with other apps shows a "◂ <app>" breadcrumb):
#   SIM=$(xcrun simctl create "Shedbell AppStore 6.9" com.apple.CoreSimulator.SimDeviceType.iPhone-17-Pro-Max)
#   xcrun simctl boot $SIM
#   xcrun simctl spawn $SIM defaults write -g AppleLocale en_US
#   xcrun simctl spawn $SIM defaults write -g AppleLanguages -array en-US
#   xcrun simctl shutdown $SIM && xcrun simctl boot $SIM
# Debug app build (the capture flags are DEBUG-only):
#   xcodebuild -project apps/ios/Shedbell.xcodeproj -scheme Shedbell -configuration Debug \
#     -destination "platform=iOS Simulator,id=$SIM" -derivedDataPath /tmp/sb-appstore-app CODE_SIGNING_ALLOWED=NO build
# Then: SIM=<udid> design/appstore/capture/capture.sh && python3 design/appstore/capture/compose.py /tmp/sb-appstore/dark
#
# ASCaptureTests launches the app with -demoMode YES -demoCapture YES (no DEMO pills or hint rows)
# and, for the code request, -demoCaptureAllRequests YES; it writes PNGs to /tmp/sb-appstore/out.
set -e
: ${SIM:?set SIM to the simulator udid}
HERE=${0:A:h}
MODE=${MODE:-dark}
WORK=/tmp/sb-appstore-uitest
mkdir -p $WORK/Host $WORK/ASUITests
cp $HERE/project.yml $WORK/ && cp $HERE/ASUITests/ASCaptureTests.swift $WORK/ASUITests/
printf 'import SwiftUI\n@main struct HostApp: App { var body: some Scene { WindowGroup { Text("host") } } }\n' > $WORK/Host/App.swift
(cd $WORK && xcodegen generate >/dev/null)
xcrun simctl ui $SIM appearance $MODE
# No `status_bar clear` first: clear + override in quick succession can race and leave the real status bar.
xcrun simctl status_bar $SIM override --time 9:41 --dataNetwork wifi --wifiMode active --wifiBars 3 \
  --cellularMode active --cellularBars 4 --operatorName '' --batteryState discharging --batteryLevel 100
sleep 3
xcrun simctl terminate $SIM com.shedbell.app 2>/dev/null || true
xcrun simctl install $SIM /tmp/sb-appstore-app/Build/Products/Debug-iphonesimulator/Shedbell.app
rm -rf /tmp/sb-appstore/out /tmp/sb-appstore/result.xcresult; mkdir -p /tmp/sb-appstore/out
# No UI-test screen recordings (they are large).
(cd $WORK && xcodebuild test -project ASCapture.xcodeproj -scheme ASUITests -destination "platform=iOS Simulator,id=$SIM" \
  -derivedDataPath $WORK/dd -collect-test-diagnostics never -resultBundlePath /tmp/sb-appstore/result.xcresult \
  > /tmp/sb-appstore/test.log 2>&1) || { tail -20 /tmp/sb-appstore/test.log; exit 1; }
rm -rf /tmp/sb-appstore/result.xcresult /tmp/sb-appstore/$MODE; mv /tmp/sb-appstore/out /tmp/sb-appstore/$MODE
ls /tmp/sb-appstore/$MODE
