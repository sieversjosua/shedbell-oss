#!/usr/bin/env bash
# Runs the iOS tests on one simulator, one run at a time on this Mac.
# Usage: scripts/test-ios.sh [test identifier …]     (default: ShedbellTests)
#   e.g. scripts/test-ios.sh ShedbellTests ShedbellUITests/DemoFlowUITests
#
# A booted simulator holds about 2 GB and over 200 processes, and two runs side by side make UI
# tests time out. So runs from all worktrees queue up behind one lock, and a simulator this script
# started is shut down again. One that was already running is left alone.
#
# Env: SHEDBELL_SIM, the name of a simulator to use instead of the script's own "Shedbell tests",
# which it creates on the newest iOS. SHEDBELL_KEEP_SIM=1 leaves it running for the next run. TEST_RUNNER_* variables reach the tests as usual.
set -euo pipefail
cd "$(dirname "$0")/../apps/ios"
export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH"
SIM=${SHEDBELL_SIM:-Shedbell tests}
[ $# -gt 0 ] || set -- ShedbellTests

# The kernel drops the lock when this script ends, however it ends. Children get no copy of the
# descriptor (9>&-), so nothing that outlives us can keep the lock.
LOCK="$HOME/Library/Caches/com.shedbell.ios-tests.lock"
exec 9>>"$LOCK"
if ! lockf -s -t 0 9; then
  echo "Waiting for another iOS test run on this Mac…"
  lockf 9
fi

# "UDID state" of the newest runtime's simulator with that name.
find_sim() { xcrun simctl list devices available --json | SIM=$SIM python3 -I -c '
import json, os, re, sys
devices = json.load(sys.stdin)["devices"]
version = lambda runtime: [int(n) for n in re.findall(r"\d+", runtime.rsplit(".", 1)[-1])]
for runtime in sorted((r for r in devices if ".iOS-" in r), key=version, reverse=True):
    for device in devices[runtime]:
        if device["name"] == os.environ["SIM"]:
            sys.exit(print(device["udid"], device["state"]))
'; }
if [ -z "${SHEDBELL_SIM:-}" ] && [ -z "$(find_sim)" ]; then
  # Not every iOS runs on every model, so take the first iPhone the newest one supports.
  read -r TYPE RUNTIME < <(xcrun simctl list runtimes available --json | python3 -I -c '
import json, sys
runtimes = [r for r in json.load(sys.stdin)["runtimes"] if r["platform"] == "iOS"]
newest = max(runtimes, key=lambda r: [int(n) for n in r["version"].split(".")])
print(next(t["identifier"] for t in newest["supportedDeviceTypes"] if t["productFamily"] == "iPhone"), newest["identifier"])
')
  xcrun simctl create "$SIM" "$TYPE" "$RUNTIME" >/dev/null 9>&-
fi
read -r UDID STATE < <(find_sim) || { echo "No simulator named \"$SIM\". Pick one from: xcrun simctl list devices available" >&2; exit 2; }

cleanup() {
  [ "$STATE" != Shutdown ] || [ "${SHEDBELL_KEEP_SIM:-0}" = 1 ] || xcrun simctl shutdown "$UDID" 2>/dev/null 9>&- || true
}
trap cleanup EXIT
trap 'exit 130' INT TERM

xcodegen generate -q 9>&-
mkdir -p build
status=0
nice -n 5 xcodebuild -project Shedbell.xcodeproj -scheme Shedbell -destination "id=$UDID" \
  -derivedDataPath build -parallel-testing-enabled NO -collect-test-diagnostics never \
  "${@/#/-only-testing:}" test >build/test.log 2>&1 9>&- || status=$?
grep -E "error:|Executed [0-9]+ tests?|\*\* TEST" build/test.log | sort -u | tail -30 || true
echo "Log: apps/ios/build/test.log"
exit $status
