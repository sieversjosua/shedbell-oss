#!/usr/bin/env bash
# Measures the real product end to end: Shedbell on the shed → Shedbell app on the iPhone.
# Usage: scripts/bench.sh LABEL SECONDS [motion|static] [flags] [app args]
#   e.g. flags "tick=0", app args "-playoutPercentile 0.99"
# Needs: the iPhone unlocked with the app installed; the daemon running on the shed.
set -euo pipefail
cd "$(dirname "$0")/.."
LABEL=$1 SECONDS_TO_RUN=$2 MODE=${3:-motion} FLAGS=${4:-} APP_ARGS=${5:-}
SHED=${SHEDBELL_SHED:?Set SHEDBELL_SHED}
SHED_IP=${SHEDBELL_SHED_IP:?Set SHEDBELL_SHED_IP}
PHONE=${SHEDBELL_PHONE:?Set SHEDBELL_PHONE}
QUERY=$([ "$MODE" = static ] && echo "?static" || echo "")

scp -q scripts/bench-source.html "$SHED":.shedbell/bench-source.html
ssh -o BatchMode=yes "$SHED" "printf '%s\n' $FLAGS > ~/.shedbell/flags; \
  pkill -f shedbell-chrome-bench; sleep 1; open -na 'Google Chrome' --args --user-data-dir=/tmp/shedbell-chrome-bench \
  --no-first-run --no-default-browser-check --disable-backgrounding-occluded-windows --disable-renderer-backgrounding \
  --app=\"file://\$HOME/.shedbell/bench-source.html$QUERY\" --window-position=40,60 --window-size=900,700"
sleep 4
ID=$(ssh -o BatchMode=yes "$SHED" "curl -s -X POST -H 'content-type: application/json' \
  -d '{\"reason\":\"Bench $LABEL\",\"app\":\"Google Chrome\",\"title\":\"Shedbell bench\",\"agent\":\"bench\",\"silent\":true}' \
  127.0.0.1:8641/v1/requests" | python3 -c "import sys,json; print(json.load(sys.stdin)['id'])")
START=$(ssh -o BatchMode=yes "$SHED" "wc -c < ~/.shedbell/daemon.log")
xcrun devicectl device process launch --device "$PHONE" --terminate-existing com.shedbell.app \
  -- -openRequest "$ID" -diagnostics YES $APP_ARGS >/dev/null
sleep "$SECONDS_TO_RUN"
ssh -o BatchMode=yes "$SHED" "tail -c +$((START + 1)) ~/.shedbell/daemon.log; curl -s -X POST 127.0.0.1:8641/v1/requests/$ID/cancel >/dev/null; : > ~/.shedbell/flags" \
  | sed -E "s/^\[view\] r_[0-9a-f]+ /[view] /" > "/tmp/shedbell-bench-$LABEL.log"
python3 -I spikes/summarize.py "/tmp/shedbell-bench-$LABEL.log" "$LABEL ($MODE${FLAGS:+, $FLAGS}${APP_ARGS:+, $APP_ARGS})"
