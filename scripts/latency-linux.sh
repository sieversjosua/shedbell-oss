#!/usr/bin/env bash
# Measures input → visible change through a real session, against an isolated Chrome on this shed.
# Touch budget: ≤ 60 ms. Refuses while a phone session is live, since it would replace it.
set -u
cd "$(dirname "$0")/.."
export $(systemctl --user show-environment | grep -E '^(DBUS_SESSION_BUS_ADDRESS|HYPRLAND_INSTANCE_SIGNATURE|WAYLAND_DISPLAY|XDG_RUNTIME_DIR)=' | xargs)
if curl -s --max-time 3 http://127.0.0.1:8641/v1/status | grep -q '"session_active":true'; then
    echo "A phone session is live; try again when it ended." >&2
    exit 3
fi
"$HOME/.cargo/bin/cargo" build --example probe -p shedbell-rx -p shedbell --message-format=short 2>&1 | grep -E '^error|error:'
ip=$(tailscale ip -4 | head -1)
work=$(mktemp -d /tmp/sb-latency.XXXXXX)
cleanup() { systemctl --user stop sb-latency-chrome sb-latency-www 2>/dev/null; rm -rf "$work"; }
trap cleanup EXIT
mkdir "$work/www"
cat > "$work/www/flip.html" <<'HTML'
<!doctype html><title>Shedbell latency</title>
<style>html,body{margin:0;height:100%;overflow:hidden}canvas{position:fixed;inset:0;width:100%;height:100%}</style>
<canvas id=a width=48 height=48 style="image-rendering:pixelated"></canvas>
<script>
const g = a.getContext('2d');
let cells = Array.from({ length: 2304 }, () => Math.random() < 0.5);
const draw = () => cells.forEach((on, i) => { g.fillStyle = on ? '#fff' : '#000'; g.fillRect(i % 48, Math.floor(i / 48), 1, 1); });
draw();
const flip = () => { cells = cells.map(on => !on); draw(); };
addEventListener('keydown', flip);
addEventListener('pointerdown', flip);
</script>
HTML
systemd-run --user --quiet --unit=sb-latency-www --working-directory="$work/www" python3 -I -m http.server 8766 --bind 127.0.0.1
systemd-run --user --quiet --unit=sb-latency-chrome /opt/google/chrome/chrome --user-data-dir="$work/profile" --no-first-run --no-default-browser-check --ozone-platform=wayland --force-renderer-accessibility=form-controls http://127.0.0.1:8766/flip.html
sleep 5
run() {
    export PROBE_LATENCY_AFTER=${3:-}
    id=$(curl -s -X POST -H 'content-type: application/json' -d '{"reason":"latency probe","app":"Google Chrome","title":"Shedbell latency","agent":"probe","silent":true}' http://127.0.0.1:8641/v1/requests | python3 -I -c 'import json,sys; print(json.load(sys.stdin)["id"])')
    printf '%-8s ' "$1"
    PROBE_DELAY_MS=1200 PROBE_HOLD_MS=100 PROBE_LATENCY="$2" timeout 60 target/debug/examples/probe "$ip" "$id" 2>&1 | grep -E "${PROBE_FILTER:-^latency|panic}" | head -${PROBE_LINES:-1}
    curl -s -X POST "http://127.0.0.1:8641/v1/requests/$id/cancel" >/dev/null
    sleep 0.5
}
run click "${ROUNDS:-25}:"'{"t":"pointer","phase":"down","x":0.5,"y":0.5}' '{"t":"pointer","phase":"up","x":0.5,"y":0.5}'
run key "${ROUNDS:-25}:"'{"t":"key","k":"a"}'
