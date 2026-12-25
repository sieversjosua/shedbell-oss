#!/usr/bin/env bash
# Development install for an existing, logged-in Omarchy/Hyprland desktop. Run as its user.
set -euo pipefail
cd "$(dirname "$0")/.."
deps="$HOME/.local/share/shedbell/deps"
missing=()
for tool in hyprctl tailscale wl-copy wl-paste cc curl; do
    command -v "$tool" >/dev/null || missing+=("$tool")
done
[ -x /usr/bin/wf-recorder ] || [ -x "$deps/usr/bin/wf-recorder" ] || missing+=(wf-recorder)
[ -f /usr/include/va/va.h ] || missing+=("libva headers")
if [ ${#missing[@]} -gt 0 ]; then
    printf 'Missing: %s\nOn Arch: sudo pacman -S --needed hyprland tailscale wl-clipboard wf-recorder libva base-devel curl\n' "${missing[*]}" >&2
    exit 1
fi
cargo_bin=${CARGO:-"$HOME/.cargo/bin/cargo"}
"$cargo_bin" build --release -p shedbell
install -Dm755 target/release/shedbell "$HOME/.local/bin/shedbell.next"
mv "$HOME/.local/bin/shedbell.next" "$HOME/.local/bin/shedbell"
mkdir -p "$HOME/.shedbell" "$HOME/.config/systemd/user"
cat > "$HOME/.config/systemd/user/shedbell.service" <<'UNIT'
[Unit]
Description=Shedbell human help for AI agents
After=graphical-session.target
PartOf=graphical-session.target

[Service]
ExecStart=%h/.local/bin/shedbell daemon
Environment=PATH=%h/.local/bin:/usr/local/bin:/usr/bin
Restart=on-failure
RestartSec=3
UMask=0077

[Install]
WantedBy=graphical-session.target
UNIT
systemctl --user daemon-reload
systemctl --user enable shedbell.service
systemctl --user restart shedbell.service
bash scripts/connect-agents-linux.sh
# Filling a saved login must tell a password field from a visible one, and Chromium shows its form
# fields to AT-SPI only with this flag. form-controls: not the far costlier whole-page tree.
for browser in google-chrome-stable:chrome chromium:chromium; do
    conf="$HOME/.config/${browser#*:}-flags.conf"
    if command -v "${browser%:*}" >/dev/null || [ -f "$conf" ]; then
        grep -qs -- --force-renderer-accessibility "$conf" ||
            printf -- '--force-renderer-accessibility=form-controls\n' >> "$conf"
    fi
done
curl --fail --silent --retry 10 --retry-connrefused --retry-delay 1 --output /dev/null http://127.0.0.1:8641/v1/status
"$HOME/.local/bin/shedbell" doctor || true
pairing=$(curl --fail --silent http://127.0.0.1:8641/v1/pairing | python3 -I -c 'import json, sys; print(json.load(sys.stdin)["url"])' || true)
if [ -n "$pairing" ] && command -v qrencode >/dev/null; then
    qrencode -t ansiutf8 "$pairing"
    printf 'Scan this with the iPhone camera, or use Settings → Add by Address in the app.\n'
else
    printf 'Pair from iPhone Settings → Add by Address with this shed'"'"'s Tailscale name.\n'
fi
# The local network path (TLS on 8642, session video on UDP 8643-8652). Firewall rules need root:
# print them instead of running sudo here.
if command -v ufw >/dev/null 2>&1 && grep -qs '^ENABLED=yes' /etc/ufw/ufw.conf; then
    printf '\nufw is active. To allow enrolled LAN clients, run:\n'
    printf '  sudo ufw allow proto tcp from 192.168.0.0/16 to any port 8642\n'
    printf '  sudo ufw allow proto udp from 192.168.0.0/16 to any port 8643:8652\n'
    printf '  sudo ufw allow proto udp from 192.168.0.0/16 to any port 5353\n'
fi
# The iPhone answers passkey prompts as a virtual security key, which takes /dev/uhid.
if [ ! -w /dev/uhid ]; then
    printf '\nTo use passkeys from the iPhone, run:\n'
    printf "  echo 'KERNEL==\"uhid\", SUBSYSTEM==\"misc\", TAG+=\"uaccess\", OPTIONS+=\"static_node=uhid\"' | sudo tee /etc/udev/rules.d/70-shedbell-passkey.rules\n"
    printf '  sudo udevadm control --reload && sudo modprobe uhid && sudo udevadm trigger /dev/uhid\n'
fi
if ! command -v avahi-publish-service >/dev/null 2>&1; then
    printf '\nOptional: install avahi-utils for LAN discovery.\n'
fi
