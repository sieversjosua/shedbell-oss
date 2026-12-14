#!/bin/zsh
# Records the simulator while the P6 XCUITest (capture/phone-frames) drives the demo in capture mode,
# and sends the push once the test says it is ready. Output: /tmp/p6-cap/phone.mov + step timestamps.
# TEST=testCodeFlow REQUEST=r_demo_code records the second video (the one-time code coming back).
set -e
: "${SIM:?Set SIM to the simulator UDID}"
PROJ=${PROJ:-/tmp/p6-uitest}
TEST=${TEST:-testVideoFlow}
REQUEST=${REQUEST:-r_demo_signin}
rm -rf /tmp/p6-cap; mkdir -p /tmp/p6-cap
# The relay's exact payload (services/relay/src/apns.ts).
cat > /tmp/p6-cap/push.json <<JSON
{"aps":{"alert":{"title":"Shedbell","body":"An agent needs you"},"sound":"default","thread-id":"shedbell"},"request_id":"$REQUEST"}
JSON
xcrun simctl status_bar $SIM override --time 9:41 --batteryState charged --batteryLevel 100 --wifiBars 3 --cellularBars 4
xcrun simctl terminate $SIM com.shedbell.app 2>/dev/null || true
xcrun simctl io $SIM recordVideo --codec h264 --force /tmp/p6-cap/phone.mov > /tmp/p6-cap/record.log 2>&1 &
REC=$!
date +%s.%N > /tmp/p6-cap/record-start
( cd $PROJ && xcodebuild test -project P6Capture.xcodeproj -scheme P6UITests -only-testing:P6UITests/P6CaptureTests/$TEST \
    -destination "platform=iOS Simulator,id=$SIM" -derivedDataPath $PROJ/dd > /tmp/p6-cap/test.log 2>&1; echo "EXIT $?" >> /tmp/p6-cap/test.log ) &
TESTPID=$!
until [ -f /tmp/p6-cap/ready ] || ! kill -0 $TESTPID 2>/dev/null; do sleep 0.2; done
if [ -f /tmp/p6-cap/ready ]; then
  sleep 0.8
  date +%s.%N > /tmp/p6-cap/push-sent
  xcrun simctl push $SIM com.shedbell.app /tmp/p6-cap/push.json
fi
wait $TESTPID || true
sleep 1
kill -INT $REC; wait $REC 2>/dev/null || true
tail -1 /tmp/p6-cap/test.log
ls -la /tmp/p6-cap
