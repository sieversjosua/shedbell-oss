#!/usr/bin/env bash
# Runs one phone measurement against the sender on the Mac mini.
# Usage: bench-ios.sh LABEL SECONDS "APP ARGS" "SENDER ARGS"
set -euo pipefail
LABEL=$1 SECONDS_TO_RUN=$2 APP_ARGS=${3:-} SENDER_ARGS=${4:-}
SHED=${SHEDBELL_SHED:?Set SHEDBELL_SHED}
SHED_IP=${SHEDBELL_SHED_IP:?Set SHEDBELL_SHED_IP}
PHONE=${SHEDBELL_PHONE:?Set SHEDBELL_PHONE}
HERE=$(cd "$(dirname "$0")" && pwd)
LOG=/tmp/shedbell-$LABEL.log

ssh -o BatchMode=yes $SHED "cd ~/shedbell-spike && pkill -f capture-spike; sleep 1; : > spike.log; \
  open --stdout \$PWD/spike.log --stderr \$PWD/spike.log ShedbellSpike.app --args --host $SHED_IP --scale 1 $SENDER_ARGS"
sleep 2
# The source page is static, so one window survives sender restarts; open it only when missing.
ssh -o BatchMode=yes $SHED "pgrep -f shedbell-chrome-src >/dev/null || open -na 'Google Chrome' --args \
  --user-data-dir=/tmp/shedbell-chrome-src --no-first-run --no-default-browser-check \
  --disable-backgrounding-occluded-windows --disable-renderer-backgrounding \
  --app=http://$SHED_IP:8640/source --window-position=40,60 --window-size=900,700"
sleep 4
# shellcheck disable=SC2086
xcrun devicectl device process launch --device $PHONE --terminate-existing com.shedbell.rxspike \
  -- -autoconnect -server $SHED_IP $APP_ARGS >/dev/null
sleep "$SECONDS_TO_RUN"
ssh -o BatchMode=yes $SHED "cat ~/shedbell-spike/spike.log" > "$LOG"
python3 -I "$HERE/summarize.py" "$LOG" "$LABEL"
