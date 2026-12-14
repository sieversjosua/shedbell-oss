#!/bin/zsh
# Captures the Quarry demo page in a real Google Chrome window (shadowless, 2x) in several states.
# Needs Screen Recording permission for the terminal that runs it, and the display awake.
# Usage: capture.sh launch   (fresh Chrome instance with its own profile; the user's Chrome is untouched)
#        capture.sh shoot    (writes $OUT/mac-<state>.png for each state)
# SITE=nimbus captures the device-login page (nimbus.html) instead of the Quarry sign-in.
set -e
HERE=${0:a:h}
OUT=${OUT:-/tmp/p6-mac}
# Window size in points; the hero uses a landscape window (WIN_W=1120 WIN_H=700).
WIN_W=${WIN_W:-560}
WIN_H=${WIN_H:-760}
PORT=8443
SITE=${SITE:-quarry}
if [ "$SITE" = nimbus ]; then
  URL="https://nimbus.cloud/device?user_code=pending"; TITLE="Device login"; STATES=(confirm confirm-pressed code code-pressed copied)
else
  URL="https://quarry.dev/login/oauth/authorize?client=claude-code"; TITLE="Sign in to Quarry"; STATES=(empty filled pressed authorize authorize-pressed done)
fi
PROFILE=/tmp/p6-chrome
mkdir -p "$OUT" /tmp/p6-cert
if [ "$1" = "launch" ]; then
  cd /tmp/p6-cert
  if ! openssl x509 -in cert.pem -noout -ext subjectAltName 2>/dev/null | grep -q nimbus.cloud; then
    openssl req -x509 -newkey rsa:2048 -nodes -keyout key.pem -out cert.pem -days 30 -subj "/CN=quarry.dev" \
      -addext "subjectAltName=DNS:quarry.dev,DNS:nimbus.cloud" >/dev/null 2>&1
  fi
  SPKI=$(openssl x509 -in cert.pem -pubkey -noout | openssl pkey -pubin -outform der | openssl dgst -sha256 -binary | openssl enc -base64)
  pkill -f "serve.py $PORT" 2>/dev/null || true
  (python3 "$HERE/serve.py" $PORT /tmp/p6-cert/cert.pem /tmp/p6-cert/key.pem > /tmp/p6-serve.log 2>&1 &)
  pkill -f "user-data-dir=$PROFILE" 2>/dev/null || true
  sleep 1
  rm -rf "$PROFILE"; mkdir -p "$PROFILE/Default"
  # No translate bubble, English UI strings where prefs allow.
  cat > "$PROFILE/Default/Preferences" <<JSON
{"translate":{"enabled":false},"translate_blocked_languages":["en"],"intl":{"accept_languages":"en-US,en"},
 "browser":{"has_seen_welcome_page":true,"window_placement":{"left":120,"top":80,"right":$((120+WIN_W)),"bottom":$((80+WIN_H))}},
 "signin":{"allowed":false,"allowed_on_next_startup":false}}
JSON
  FLAGS=(--user-data-dir=$PROFILE --no-first-run --no-default-browser-check --disable-sync --disable-features=Translate,TranslateUI,AvatarButtonSigninPromo
         --host-resolver-rules="MAP quarry.dev 127.0.0.1:$PORT, MAP nimbus.cloud 127.0.0.1:$PORT" --ignore-certificate-errors-spki-list="$SPKI"
         --window-size=$WIN_W,$WIN_H --window-position=120,80)
  # First window takes the "unsupported flag" infobar; the page lives in a second, clean window.
  open -na "Google Chrome" --args "${FLAGS[@]}" "about:blank"
  sleep 3
  open -na "Google Chrome" --args "${FLAGS[@]}" --new-window "$URL"
  sleep 3
  swift "$HERE/find-window.swift" "Google Chrome"
  exit 0
fi
caffeinate -u -t 2
PID=$(pgrep -f "user-data-dir=$PROFILE" | sort -n | head -1)
/tmp/sim-input front "$PID"; sleep 0.8
WIN=$(swift "$HERE/find-window.swift" "Google Chrome" | grep "$TITLE" | awk '{print $1; exit}')
if [ -z "$WIN" ]; then echo "no $TITLE Chrome window found"; swift "$HERE/find-window.swift"; exit 1; fi
echo "window $WIN"
for s in $STATES; do
  curl -sk "https://127.0.0.1:$PORT/__set/$s" >/dev/null; sleep 0.8
  screencapture -l "$WIN" -o -x -t png "$OUT/mac-$s.png"
  echo "$OUT/mac-$s.png $(sips -g pixelWidth -g pixelHeight "$OUT/mac-$s.png" | tail -2 | awk '{print $2}' | tr '\n' 'x')"
done
