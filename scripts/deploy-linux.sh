#!/usr/bin/env bash
# Sends this checkout to the Linux shed and installs it there. A restart ends the running stream, so
# this refuses while the human is in a session (SHEDBELL_FORCE=1 overrides).
set -euo pipefail
cd "$(dirname "$0")/.."
SHED=${SHEDBELL_LINUX_SHED:?Set SHEDBELL_LINUX_SHED to the SSH host}
active=$(ssh -o BatchMode=yes "$SHED" 'curl --silent --max-time 3 http://127.0.0.1:8641/v1/status' | grep -c '"session_active":true' || true)
if [ "$active" != 0 ] && [ "${SHEDBELL_FORCE:-0}" != 1 ]; then
    echo "A phone session is live on $SHED; try again when it ended." >&2
    exit 1
fi
# Cargo rebuilds what is newer than its last build. With this checkout's file times, a file last changed before that
# build would arrive without being built, and a fresh checkout would rebuild everything. So compare contents and let
# a changed file get the time of the sync.
COPYFILE_DISABLE=1 rsync -a --no-times --checksum --delete --exclude target --exclude '._*' Cargo.toml Cargo.lock crates scripts "$SHED":.local/src/shedbell/
ssh -o BatchMode=yes -n "$SHED" 'bash -lc "cd ~/.local/src/shedbell && bash scripts/install-linux.sh"'
