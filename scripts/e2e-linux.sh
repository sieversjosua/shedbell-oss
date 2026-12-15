#!/usr/bin/env bash
# End-to-end test of the Linux host through the real session path, in an isolated Chrome: tab
# selection, login field focus, fill refusal, login, paste, copy, clipboard privacy, window restore.
set -u
cd "$(dirname "$0")/.."
export $(systemctl --user show-environment | grep -E '^(DBUS_SESSION_BUS_ADDRESS|HYPRLAND_INSTANCE_SIGNATURE|WAYLAND_DISPLAY|XDG_RUNTIME_DIR)=' | xargs)
status() { curl -s --max-time 3 http://127.0.0.1:8641/v1/status; }
if status | grep -q '"session_active":true'; then echo "ABORT: a phone session is live"; exit 3; fi
~/.cargo/bin/cargo build --example probe -p shedbell-rx -p shedbell --message-format=short 2>&1 | grep -E '^error|Finished'
ip=$(tailscale ip -4 | head -1)
work=$(mktemp -d /tmp/sb-e2e.XXXXXX); chmod 700 "$work"; mkdir "$work/www"
cat > "$work/www/login.html" <<'HTML'
<!doctype html><meta charset=utf-8><title>Shedbell probe</title>
<style>input{display:block;font-size:40px;margin:30px;width:80%}</style>
<input id=u autocomplete=off placeholder=email>
<input id=p type=password autocomplete=off placeholder=password>
<input id=c autocomplete=off placeholder=code>
<script>
let pasted=0;
const show=()=>document.title=`Shedbell probe u=${u.value} p=${p.value} c=${c.value} pasted=${pasted}`;
addEventListener('input',show);
c.addEventListener('paste',()=>{pasted++;setTimeout(show,50)});
</script>
HTML
echo '<!doctype html><title>Background Tab Target</title><h1>background tab</h1>' > "$work/www/other.html"
saved=$(wl-paste --list-types 2>/dev/null | grep -q 'text/plain' && echo text || echo none)
[ "$saved" = text ] && wl-paste --no-newline > "$work/clip" 2>/dev/null
before=$(wl-paste --no-newline 2>/dev/null | sha256sum | cut -c1-12)
systemd-run --user --quiet --unit=sb-e2e-www --working-directory="$work/www" python3 -I -m http.server 8765 --bind 127.0.0.1
systemd-run --user --quiet --unit=sb-e2e-chrome /opt/google/chrome/chrome --user-data-dir="$work/profile" --no-first-run --no-default-browser-check --ozone-platform=wayland --force-renderer-accessibility=form-controls http://127.0.0.1:8765/other.html http://127.0.0.1:8765/login.html
sleep 6
title() { hyprctl -j clients | python3 -I -c 'import json,sys; print([c["title"] for c in json.load(sys.stdin) if c["class"]=="google-chrome" and ("probe" in c["title"] or "Background" in c["title"])])'; }
newreq() { curl -s -X POST -H 'content-type: application/json' -d "{\"reason\":\"e2e probe\",\"app\":\"Google Chrome\",\"title\":\"$1\",\"agent\":\"probe\",\"silent\":true}" http://127.0.0.1:8641/v1/requests | python3 -I -c 'import json,sys; print(json.load(sys.stdin)["id"])'; }
echo "--- start: $(title)"
echo "=== TAB: background tab by title"
r0=$(newreq "Background Tab Target"); RUST_LOG= PROBE_INPUT=0 PROBE_HOLD_MS=800 timeout 25 target/debug/examples/probe "$ip" "$r0" 2>&1 | grep -E 'frames|^state|answer: [^{]|panic' | cut -c1-120 ; echo "after: $(title)"
curl -s -X POST http://127.0.0.1:8641/v1/requests/$r0/cancel >/dev/null
sleep 1
echo "=== FILL/LOGIN/PASTE/COPY"
r1=$(newreq "Shedbell probe")
export PROBE_GAP_MS=1500 PROBE_HOLD_MS=1500 PROBE_MESSAGES='{"t":"fill","s":"MUST-NOT-APPEAR","field":"password"}
{"t":"login","user":"probe@example.com","s":"S3cret-probe!"}
{"t":"key","k":"tab"}
{"t":"paste","s":"3DBC-83A8"}
{"t":"key","k":"a","mods":["cmd"]}
{"t":"key","k":"c","mods":["cmd"]}'
timeout 40 target/debug/examples/probe "$ip" "$r1" 2>&1 | grep -E '^state|frames total|panic' | cut -c1-140 | grep -v 'state 2 *$'
echo "after: $(title)"
sleep 1
shape() { hyprctl -j clients | python3 -I -c 'import json,sys; print([(c["floating"],c["size"]) for c in json.load(sys.stdin) if "probe" in c["title"]])'; }
echo "--- window in session: $(shape)"
echo "--- clipboard endpoint: $(curl -s --max-time 3 -w ' [%{http_code}]' http://$ip:8640/v1/requests/$r1/clipboard)"
printf 'SECRET-VALUE' | wl-copy --sensitive >/dev/null 2>&1; sleep 0.5
echo "--- secret entry: $(curl -s --max-time 3 -o /dev/null -w '[%{http_code}]' http://$ip:8640/v1/requests/$r1/clipboard)"
curl -s -X POST http://127.0.0.1:8641/v1/requests/$r1/cancel >/dev/null
sleep 1
echo "--- window after session: $(shape)"
systemctl --user stop sb-e2e-chrome sb-e2e-www
if [ "$saved" = text ]; then wl-copy < "$work/clip" >/dev/null 2>&1; else wl-copy --clear; fi
sleep 0.3
echo "--- clipboard restored: $([ "$before" = "$(wl-paste --no-newline 2>/dev/null | sha256sum | cut -c1-12)" ] && echo same || echo DIFFERENT)"
rm -rf "$work"
journalctl --user -u shedbell.service --since '-90 sec' --no-pager | grep -E '\[(focus|input|window|clipboard|atspi)\]|panic' | sed 's/.*shedbell\[[0-9]*\]: //' | cut -c1-110 | tail -22
