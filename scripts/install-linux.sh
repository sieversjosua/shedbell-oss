#!/usr/bin/env bash
# Development install for an existing, logged-in Omarchy/Hyprland desktop. Run as its user.
set -euo pipefail
cd "$(dirname "$0")/.."
# Arch's wtype 0.4 maps literal characters onto Backspace/Enter keycodes in Chromium. Use the
# upstream fix in a private prefix; leave the system's keyboard tools unchanged.
wtype_revision=4b9cc29664f178cf380ccfe7f98405d38dffda3c
deps="$HOME/.local/share/shedbell/deps"
if [ "$(cat "$deps/wtype-revision" 2>/dev/null || true)" != "$wtype_revision" ]; then
    mkdir -p "$deps/src/wtype" "$deps/usr/bin"
    curl --fail --silent --show-error --location "https://codeload.github.com/atx/wtype/tar.gz/$wtype_revision" |
        tar -xz -C "$deps/src/wtype" --strip-components=1
    (
        cd "$deps/src/wtype"
        wayland-scanner client-header protocol/virtual-keyboard-unstable-v1.xml virtual-keyboard-unstable-v1-client-protocol.h
        wayland-scanner private-code protocol/virtual-keyboard-unstable-v1.xml virtual-keyboard-unstable-v1-protocol.c
        cc -O2 -I. main.c virtual-keyboard-unstable-v1-protocol.c \
            $(pkg-config --cflags --libs wayland-client xkbcommon) -lrt -o "$deps/usr/bin/wtype.next"
    )
    mv "$deps/usr/bin/wtype.next" "$deps/usr/bin/wtype"
    printf '%s\n' "$wtype_revision" > "$deps/wtype-revision"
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
curl --fail --silent --retry 10 --retry-connrefused --retry-delay 1 http://127.0.0.1:8641/v1/status
printf '\nPair from iPhone Settings → Add by Address with the host in the status above.\n'
