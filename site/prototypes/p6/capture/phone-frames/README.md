Phone video: a throwaway xcodegen project (host app + one XCUITest) that launches the installed
Shedbell debug build by bundle id with `-demoMode YES -demoCapture YES` (capture mode: no DEMO
badges or hints, prefilled sign-in, one request, asks for notification permission) and walks the
demo at a calm pace: inbox, push banner (sent with `simctl push` by ../record-phone.sh when the test
writes /tmp/p6-cap/ready), tap, pointer to Sign in, click, Authorize, click, Done. Works while the
Mac screen is locked; `simctl io recordVideo` records the device meanwhile.

  mkdir -p /tmp/p6-uitest/Host /tmp/p6-uitest/P6UITests && cp project.yml /tmp/p6-uitest/ && cp P6CaptureTests.swift /tmp/p6-uitest/P6UITests/
  printf 'import SwiftUI\n@main struct HostApp: App { var body: some Scene { WindowGroup { Text("host") } } }\n' > /tmp/p6-uitest/Host/App.swift
  (cd /tmp/p6-uitest && xcodegen generate)
  xcodebuild -project apps/ios/Shedbell.xcodeproj -scheme Shedbell -configuration Debug -destination 'platform=iOS Simulator,id=<udid>' -derivedDataPath /tmp/p6-app CODE_SIGNING_ALLOWED=NO build
  xcrun simctl install <udid> /tmp/p6-app/Build/Products/Debug-iphonesimulator/Shedbell.app
  SIM=<udid> ../record-phone.sh            # -> /tmp/p6-cap/phone.mov
  # find the cut on a constant-frame-rate master (see ../README.md), then:
  ffmpeg -i full.mp4 -ss 49.6 -t 19.9 -c:v libx264 -preset slow -crf 21 -pix_fmt yuv420p -movflags +faststart -an phone.mp4
  ffmpeg -i phone.mp4 -c:v libvpx-vp9 -b:v 0 -crf 35 -row-mt 1 -an phone.webm
  ffmpeg -ss 1.5 -i phone.mp4 -frames:v 1 poster.png && cwebp -q 82 poster.png -o poster.webp
